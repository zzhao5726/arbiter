use std::path::PathBuf;

use arbiter_git::{MergeDirection, resolve_workspace_repo_targets};
use arbiter_plugin::{
    ModelSourceMode, detect_native_default_model,
    dir_has_openspec, is_builtin_provider_id, resolve_effective_install_cmd,
    resolve_effective_uninstall_cmd,
    resolve_effective_upgrade_cmd, resolve_openspec_install_cmd, resolve_openspec_uninstall_cmd,
    resolve_openspec_upgrade_cmd,
};
use arbiter_swarm::{
    AgentState, FlowMode, StageSessionPolicy, StageSlot, SwarmTaskStatus,
    format_amend_explore_source_label, same_amend_explore_context,
};
use arbiter_workspace::{
    BranchNamingConfig, SpecHubMode, app_display_name, is_test_flavor, normalize_user_path,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState, Textarea};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::text::{FrontmatterPlugin, TextView, TextViewStyle};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::render_board_session_selector;
use crate::state::{
    ArbiterApp, BatchMergeOutcomeStatus, BoardSessionChoice, CliFilterTab, CommitTemplateContext,
    DiscoveryEditorViewMode, ExitTerminalPolicy, ExternalDriftPrimaryAction,
    ForceDeleteWorkspacePrompt, GitOpsBatchMode, NewRequirementMode, OPENSPEC_CLI_TASK_ID,
    PendingDeleteBranchTarget,
    PendingExitIntent, PendingRepoRemoveConfirm, ProviderModelsEditorState, RailCloseSessionsScope,
    RenameTarget, RichBriefTarget, StageDispatchOverride, compose_brief_with_attachments,
    is_image_preview_file, is_valid_cli_model_id_input, provider_supports_effort_flag,
    provider_supports_model_flag, render_commit_template, resolve_external_drift_primary_action,
    resolve_markdown_image_source,
};
use crate::ui_tokens;
use crate::updater::{
    CURRENT_VERSION, DEFAULT_GITHUB_REPO, InstallOutcome, ReleaseChannel, current_actual_channel,
    current_test_slug, format_bytes_human, format_speed_human,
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

const SHARED_PHYSICAL_REPO_NOTICE_FULL: &str = "测试版共享物理代码仓提示：本地业务代码仓与 Worktree 与正式版共享物理目录，Git 提交、切分支或修改需求文档均直接作用于磁盘仓，建议新建独立 Worktree 或切换测试分支。";

/// 测试版共享物理代码仓完整版提示条（仅 `is_test_flavor()` 时渲染，不阻断操作）
fn render_shared_physical_repo_full_banner(
    id: impl Into<SharedString>,
    tokens: &ui_tokens::UiTokens,
) -> Option<AnyElement> {
    if !is_test_flavor() {
        return None;
    }
    Some(
        h_flex()
            .id(id.into())
            .w_full()
            .min_w(px(0.))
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
                    .flex_shrink_0()
                    .text_color(tokens.warning.fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(tokens.warning.fg)
                    .child(SHARED_PHYSICAL_REPO_NOTICE_FULL),
            )
            .into_any_element(),
    )
}

/// 渲染居中全局模态浮层（新建工作区 / CLI 配置管理 / CLI 编辑小窗 / 协同开发配置 / Git 分支与日志 / 更新升级）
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
        app.amend_draft_context = None;
    }
    app.sync_new_req_draft_editor(window, cx);

    if !app.show_new_workspace
        && app.pending_specs_modal_project_id.is_none()
        && !app.show_new_req_modal
        && !app.show_amend_modal
        && !app.show_create_task_modal
        && !app.show_external_drift_diff_modal
        && !app.show_full_regenerate_confirm_modal
        && !app.show_baseline_restore_confirm
        && app.force_delete_ws_confirm.is_none()
        && app.pending_repo_remove_confirm.is_none()
        && !app.show_project_spec_settings
        && app.pending_delete_fs_target.is_none()
        && app.rename_target.is_none()
        && app.pending_rail_delete_sessions.is_empty()
        && app.pending_rail_close_sessions.is_none()
        && !app.show_cli_edit_modal
        && app.provider_models_editor.is_none()
        && !app.show_sessions_modal
        && !app.show_git_ops_modal
        && app.batch_merge_summary.is_none()
        && !app.show_import_standard_modal
        && !app.show_unsaved_exit_modal
        && !app.show_busy_exit_modal
        && app.attachment_image_preview.is_none()
        && app.usage_modal_agent.is_none()
    {
        return None;
    }

    let card: Option<AnyElement> = if app.usage_modal_agent.is_some() {
        Some(crate::usage_view::render_agent_usage_modal(app, window, cx))
    } else if app.show_unsaved_exit_modal {
        Some(render_unsaved_exit_modal(app, cx))
    } else if app.show_busy_exit_modal {
        Some(render_busy_exit_modal(app, cx))
    } else if let Some(prompt) = app.force_delete_ws_confirm.clone() {
        Some(render_force_delete_ws_modal(app, &prompt, cx))
    } else if let Some(confirm) = app.pending_repo_remove_confirm.clone() {
        Some(render_pending_repo_remove_modal(app, &confirm, cx))
    } else if app.pending_delete_fs_target.is_some() {
        Some(render_delete_fs_target_modal(app, cx))
    } else if app.show_cli_edit_modal {
        Some(render_cli_edit_submodal(app, cx))
    } else if let Some(ed) = app.provider_models_editor.clone() {
        Some(render_provider_models_editor_modal(app, &ed, cx))
    } else if !app.pending_rail_delete_sessions.is_empty() {
        Some(render_rail_delete_session_modal(app, cx))
    } else if app.pending_rail_close_sessions.is_some() {
        Some(render_rail_close_sessions_modal(app, cx))
    } else if app.rename_target.is_some() {
        Some(render_rename_modal(app, cx))
    } else if app.pending_specs_modal_project_id.is_some() {
        Some(render_pending_specs_modal(app, cx))
    } else if app.show_amend_modal && app.bug_modal_open {
        Some(render_bug_modal(app, cx))
    } else if app.show_amend_modal {
        Some(render_amend_requirement_modal(app, cx))
    } else if app.show_create_task_modal {
        Some(render_create_task_modal(app, cx))
    } else if app.show_full_regenerate_confirm_modal {
        Some(render_full_regenerate_confirm_modal(app, cx))
    } else if app.show_baseline_restore_confirm {
        Some(render_baseline_restore_confirm_modal(app, cx))
    } else if app.show_external_drift_diff_modal {
        Some(render_external_drift_diff_modal(app, cx))
    } else if app.show_new_req_modal {
        Some(render_new_req_modal(app, cx))
    } else if app.show_project_spec_settings {
        Some(render_project_spec_settings_modal(app, cx))
    } else if app.show_sessions_modal {
        Some(render_sessions_modal(app, cx))
    } else if app.show_new_workspace {
        Some(render_new_workspace_modal(app, cx))
    } else if app.show_git_ops_modal {
        Some(render_git_ops_modal(app, cx))
    } else if app.show_import_standard_modal && is_test_flavor() {
        Some(render_import_standard_modal(app, cx))
    } else if let Some(results) = app.batch_merge_summary.clone() {
        Some(render_batch_merge_summary_modal(&results, cx))
    } else {
        None
    };

    let attachment_preview = app
        .attachment_image_preview
        .clone()
        .map(|p| render_attachment_image_lightbox(&p, cx));
    if card.is_none() && attachment_preview.is_none() {
        return None;
    }
    let modal_backdrop = ui_tokens::UiTokens::from_theme(cx.theme()).modal_backdrop;
    Some(
        deferred(
            div()
                .image_cache(app.image_cache.clone())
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
                        if this.show_new_workspace && this.new_ws_creating {
                            cx.notify();
                            return;
                        }
                        if this.usage_modal_agent.is_some() {
                            this.usage_modal_agent = None;
                        } else if this.attachment_image_preview.is_some() {
                            this.clear_attachment_image_preview();
                        } else if this.show_cli_edit_modal {
                            this.show_cli_edit_modal = false;
                        } else if this.provider_models_editor.is_some() {
                            this.close_provider_models_editor(cx);
                        } else if this.pending_repo_remove_confirm.is_some() {
                            this.cancel_pending_repo_remove(cx);
                        } else {
                            this.close_all_modals();
                            this.cancel_pending_exit();
                            this.batch_merge_summary = None;
                        }
                        cx.notify();
                    }),
                )
                .when_some(card, |el, c| el.child(c))
                .when_some(attachment_preview, |el, ov| el.child(ov)),
        )
        .with_priority(10)
        .into_any_element(),
    )
}

fn render_pending_repo_remove_modal(
    app: &mut ArbiterApp,
    confirm: &PendingRepoRemoveConfirm,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let warning = tokens.warning.fg;
    let is_busy = app
        .busy_repo_ops
        .contains(&(confirm.ws_id, confirm.repo_name.clone()));

    let title_text = "清理 OpenSpec 文档并移除子仓库";
    let cta_label = "确认清理并移除";

    let mut files_box = v_flex()
        .id("modal-repo-remove-files-scroll")
        .max_h(px(220.))
        .overflow_y_scroll()
        .p_2p5()
        .gap_1()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(format!("目录：{}", confirm.change_rel_dir)),
        );

    if confirm.files.is_empty() {
        files_box = files_box.child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.foreground)
                .child(confirm.change_rel_dir.clone()),
        );
    } else {
        for file in &confirm.files {
            files_box = files_box.child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(div().w(px(5.)).h(px(5.)).rounded_full().bg(warning))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(file.clone()),
                    ),
            );
        }
    }

    v_flex()
        .id("modal-repo-remove-confirm-card")
        .occlude()
        .w(px(480.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(warning.opacity(0.55))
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
                                .text_color(warning),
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
                    Button::new("modal-repo-remove-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_pending_repo_remove(cx);
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.foreground)
                .child(format!(
                    "子仓库 {} 存在已生成的 OpenSpec 规划文档，继续前将先清理以下文件：",
                    confirm.repo_name
                )),
        )
        .child(files_box)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("仅清理上述自动生成的 OpenSpec 文档；若存在未提交源码改动或未推送提交仍会被安全拦截。"),
        )
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-repo-remove-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_pending_repo_remove(cx);
                        })),
                )
                .child(
                    Button::new("modal-repo-remove-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .disabled(is_busy)
                        .label(cta_label)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_pending_repo_remove(window, cx);
                        })),
                ),
        )
        .into_any_element()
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
                this.clear_attachment_image_preview();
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
                                    this.clear_attachment_image_preview();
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

fn render_new_workspace_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("new-workspace", 680.0, 640.0);
    let projects = app.projects();
    let active_proj = app.active_project();
    let active_proj_id = active_proj.as_ref().map(|p| p.id);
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
                .gap_2()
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
                        .when_some(active_proj_id, |el, pid| {
                            el.child(
                                Button::new("modal-new-ws-pending-specs")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(app.new_ws_creating)
                                    .icon(LucideIcon::BookOpen)
                                    .label("从需求库领单创建 →")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_pending_specs_modal(pid, window, cx);
                                    })),
                            )
                        })
                        .child({
                            let app_weak_proj = app_weak.clone();
                            Button::new("modal-ws-pick-proj")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(app.new_ws_creating)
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
                                                            this.new_ws_repo_base_overrides.clear();
                                                            this.new_ws_repo_branches_cache.clear();
                                                            this.new_ws_repo_branches_loading.clear();
                                                            this.new_ws_spec_hub_branch_preset = None;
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
                                .disabled(app.new_ws_creating)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.new_ws_creating {
                                        return;
                                    }
                                    this.show_new_workspace = false;
                                    this.new_ws_spec_hub_branch_preset = None;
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
                            .child("需求单号"),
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
                            .child("需求描述"),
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
                        .child("分支覆盖"),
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
                let inc_hub = app.new_ws_include_spec_hub;
                let hub_repo_path = proj
                    .find_repo(&hub_label)
                    .map(|r| r.abs_path.clone())
                    .unwrap_or_else(|| hub_cfg.path.clone());
                let cached_remote_names: Vec<String> = app
                    .new_ws_repo_branches_cache
                    .get(&hub_repo_path)
                    .map(|(_, remotes)| {
                        remotes
                            .iter()
                            .filter_map(|r| r.split_once('/').map(|(rem, _)| rem.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let remote_refs: Vec<&str> =
                    cached_remote_names.iter().map(String::as_str).collect();
                let hub_branch = if !branch_override_val.is_empty() {
                    branch_override_val.clone()
                } else if let Some(preset) = app
                    .new_ws_spec_hub_branch_preset
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    crate::state::strip_remote_branch_prefix(preset, &remote_refs)
                } else {
                    proj.branch_naming.resolve_branch_name(
                        &preview_slug,
                        preview_cid.as_deref(),
                        &hub_label,
                        true,
                    )
                };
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
                    let rname_click = rname.clone();
                    let rname_prim = rname.clone();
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
            v_flex()
                .mt_auto()
                .flex_shrink_0()
                .gap_2()
                .when_some(
                    render_shared_physical_repo_full_banner("new-ws-shared-repo-notice", &tokens),
                    |el, banner| el.child(banner),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("modal-new-ws-cancel")
                                .ghost()
                                .with_size(Size::Small)
                                .disabled(app.new_ws_creating)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.new_ws_creating {
                                        return;
                                    }
                                    this.show_new_workspace = false;
                                    this.new_ws_spec_hub_branch_preset = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("modal-new-ws-confirm")
                                .primary()
                                .with_size(Size::Small)
                                .disabled(app.new_ws_creating)
                                .label(if app.new_ws_creating {
                                    "创建中..."
                                } else {
                                    "创建工作区"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.create_workspace_from_modal(window, cx);
                                })),
                        ),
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
                                            if is_spec_hub {
                                                this.new_ws_spec_hub_branch_preset = None;
                                            }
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
                                                                this.new_ws_spec_hub_branch_preset = None;
                                                            } else {
                                                                this.new_ws_selected_repos
                                                                    .insert(key_pick.clone());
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

type ModelSelectCallback = std::rc::Rc<
    dyn Fn(&mut ArbiterApp, Option<String>, Option<String>, &mut Context<ArbiterApp>),
>;

struct SearchableModelPickerEntry {
    search_input: Entity<InputState>,
    provider_id: std::rc::Rc<std::cell::RefCell<String>>,
    highlighted_idx: std::rc::Rc<std::cell::RefCell<usize>>,
    on_select: std::rc::Rc<std::cell::RefCell<Option<ModelSelectCallback>>>,
    active_popover: std::rc::Rc<std::cell::RefCell<Option<gpui::WeakEntity<PopoverState>>>>,
}

thread_local! {
    static SEARCHABLE_MODEL_PICKERS: std::cell::RefCell<
        std::collections::HashMap<(WindowId, String), SearchableModelPickerEntry>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// 可搜索模型选择 Popover（Paseo 风格展示名 + 等宽真实 ID；回车仅选中当前匹配项）
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_searchable_model_picker(
    id_prefix: impl Into<String>,
    provider_id: &str,
    current_model: Option<&str>,
    model_flag_supported: bool,
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
    on_select: impl Fn(&mut ArbiterApp, Option<String>, &mut Context<ArbiterApp>) + Clone + 'static,
) -> AnyElement {
    render_searchable_model_picker_inner(
        id_prefix,
        provider_id,
        current_model,
        None,
        model_flag_supported,
        false,
        app,
        window,
        cx,
        move |this, model, _effort, cx| on_select(this, model, cx),
    )
}

/// 支持可选推理强度 `effort` 选择的 Paseo 风格模型选择器
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_searchable_model_and_effort_picker(
    id_prefix: impl Into<String>,
    provider_id: &str,
    current_model: Option<&str>,
    current_effort: Option<&str>,
    model_flag_supported: bool,
    effort_flag_supported: bool,
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
    on_select: impl Fn(&mut ArbiterApp, Option<String>, Option<String>, &mut Context<ArbiterApp>)
    + Clone
    + 'static,
) -> AnyElement {
    render_searchable_model_picker_inner(
        id_prefix,
        provider_id,
        current_model,
        current_effort,
        model_flag_supported,
        effort_flag_supported,
        app,
        window,
        cx,
        on_select,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_searchable_model_picker_inner(
    id_prefix: impl Into<String>,
    provider_id: &str,
    current_model: Option<&str>,
    current_effort: Option<&str>,
    model_flag_supported: bool,
    effort_flag_supported: bool,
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
                    .label("跟随 CLI 默认配置"),
            )
            .into_any_element();
    }

    let native_hint = detect_native_default_model(&pid);
    let cur_display = cur_clean.as_deref().and_then(|id| {
        app.cached_models_for_provider(&pid)
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| {
                m.name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != m.id.as_str())
                    .map(str::to_string)
            })
    });
    let trigger_label = match (&cur_clean, &cur_display, &cur_effort_clean, &native_hint) {
        (Some(_), Some(lbl), Some(eff), _) => format!("{lbl} · {eff} ▾"),
        (Some(_), Some(lbl), None, _) => format!("{lbl} ▾"),
        (Some(m), None, Some(eff), _) => format!("{m} · {eff} ▾"),
        (Some(m), None, None, _) => format!("{m} ▾"),
        (None, _, Some(eff), Some(hint)) => format!("默认 ({hint} · {eff}) ▾"),
        (None, _, None, Some(hint)) => format!("默认 ({hint}) ▾"),
        (None, _, Some(eff), None) => format!("跟随 CLI 默认 · {eff} ▾"),
        (None, _, None, None) => "跟随 CLI 默认 ▾".to_string(),
    };
    let trigger_tip = match (&cur_clean, &cur_display, &cur_effort_clean, &native_hint) {
        (Some(m), Some(lbl), Some(eff), _) => format!("当前模型：{lbl} ({m}) · 推理强度：{eff}，点击切换"),
        (Some(m), Some(lbl), None, _) => format!("当前模型：{lbl} ({m})，点击切换"),
        (Some(m), None, Some(eff), _) => format!("当前模型：{m} · 推理强度：{eff}，点击切换"),
        (Some(m), None, None, Some(hint)) => format!("当前模型：{m}（本机默认：{hint}），点击切换"),
        (Some(m), None, None, None) => format!("当前模型：{m}，点击切换"),
        (None, _, _, Some(hint)) => format!("跟随 CLI 默认（本机默认：{hint}），点击选择模型"),
        (None, _, _, None) => "跟随 CLI 默认，点击选择模型".to_string(),
    };

    let win_id = window.window_handle().window_id();
    let key = (win_id, id_str.clone());
    let cb_rc: ModelSelectCallback = std::rc::Rc::new(on_select.clone());
    let (search_input, popover_slot, hi_slot) = SEARCHABLE_MODEL_PICKERS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(existing) = map.get(&key) {
            *existing.provider_id.borrow_mut() = pid.clone();
            *existing.on_select.borrow_mut() = Some(cb_rc.clone());
            return (
                existing.search_input.clone(),
                existing.active_popover.clone(),
                existing.highlighted_idx.clone(),
            );
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索模型展示名或 ID，回车选中匹配项...")
        });
        let provider_id_slot = std::rc::Rc::new(std::cell::RefCell::new(pid.clone()));
        let highlighted_idx = std::rc::Rc::new(std::cell::RefCell::new(0usize));
        let on_select_slot = std::rc::Rc::new(std::cell::RefCell::new(Some(cb_rc)));
        let popover_slot: std::rc::Rc<
            std::cell::RefCell<Option<gpui::WeakEntity<PopoverState>>>,
        > = std::rc::Rc::new(std::cell::RefCell::new(None));
        let pid_cb = provider_id_slot.clone();
        let hi_cb = highlighted_idx.clone();
        let on_select_cb = on_select_slot.clone();
        let popover_cb = popover_slot.clone();
        cx.subscribe_in(
            &input,
            window,
            move |this, input_ent, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    *hi_cb.borrow_mut() = 0;
                    if let Some(pop_weak) =
                        popover_cb.borrow().as_ref().and_then(|w| w.upgrade())
                    {
                        pop_weak.update(cx, |_, cx| cx.notify());
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let raw = input_ent.read(cx).value().to_string();
                    let terms: Vec<String> = raw
                        .trim()
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let pid_now = pid_cb.borrow().clone();
                    let filtered: Vec<_> = this
                        .cached_models_for_provider(&pid_now)
                        .into_iter()
                        .filter(|m| {
                            if terms.is_empty() {
                                return true;
                            }
                            let id_lower = m.id.to_ascii_lowercase();
                            let name_lower =
                                m.name.as_deref().unwrap_or("").to_ascii_lowercase();
                            let provider_lower = m
                                .inference_provider
                                .as_deref()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            terms.iter().all(|term| {
                                id_lower.contains(term.as_str())
                                    || name_lower.contains(term.as_str())
                                    || provider_lower.contains(term.as_str())
                            })
                        })
                        .collect();
                    let hi = (*hi_cb.borrow()).min(filtered.len().saturating_sub(1));
                    if let Some(matched) = filtered.get(hi).or_else(|| filtered.first()) {
                        if let Some(pop_weak) =
                            popover_cb.borrow().as_ref().and_then(|w| w.upgrade())
                        {
                            pop_weak.update(cx, |pop_state, cx| {
                                pop_state.dismiss(window, cx);
                            });
                        }
                        if let Some(cb) = on_select_cb.borrow().as_ref().cloned() {
                            cb(
                                this,
                                Some(matched.id.clone()),
                                matched.default_effort.clone(),
                                cx,
                            );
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
            SearchableModelPickerEntry {
                search_input: input.clone(),
                provider_id: provider_id_slot,
                highlighted_idx: highlighted_idx.clone(),
                on_select: on_select_slot,
                active_popover: popover_slot.clone(),
            },
        );
        (input, popover_slot, highlighted_idx)
    });

    let search_focus_handle = search_input.read(cx).focus_handle(cx);
    let input_for_open = search_input.clone();
    let app_weak = cx.weak_entity();
    let weak_for_open = app_weak.clone();
    let pid_for_open = pid.clone();
    let popover_for_open = popover_slot.clone();
    let hi_for_open = hi_slot.clone();

    let input_for_content = search_input.clone();
    let weak_for_content = app_weak.clone();
    let pid_for_content = pid.clone();
    let id_for_content = id_str.clone();
    let cur_for_content = cur_clean.clone();
    let cur_effort_for_content = cur_effort_clean.clone();
    let native_for_content = native_hint.clone();
    let on_select_for_content = on_select.clone();
    let popover_for_content = popover_slot;
    let hi_for_content = hi_slot;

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
                .w(px(380.))
                .track_focus(&search_focus_handle)
                .trigger(trigger_btn)
                .on_open_change(move |open, window, cx| {
                    if *open {
                        *hi_for_open.borrow_mut() = 0;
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

                    let (models, is_inflight, is_user_only, model_discovery_error) = weak_for_content
                        .upgrade()
                        .map(|ent| {
                            let app_ref = ent.read(cx);
                            let user_only = app_ref
                                .plugin_host
                                .find_provider(&pid_for_content)
                                .is_some_and(|p| p.model_source_mode == ModelSourceMode::UserOnly);
                            (
                                app_ref.cached_models_for_provider(&pid_for_content),
                                app_ref.is_model_discovery_inflight(&pid_for_content),
                                user_only,
                                app_ref
                                    .model_discovery_error(&pid_for_content)
                                    .map(str::to_string),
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
                            let provider_lower = m
                                .inference_provider
                                .as_deref()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            query_terms.iter().all(|term| {
                                id_lower.contains(term.as_str())
                                    || name_lower.contains(term.as_str())
                                    || provider_lower.contains(term.as_str())
                            })
                        })
                        .collect();

                    let has_exact_match = !trimmed_query.is_empty()
                        && filtered_models.iter().any(|m| m.id == trimmed_query);
                    let custom_id_valid = is_valid_cli_model_id_input(&trimmed_query);

                    let input_clear = input_for_content.clone();
                    let weak_refresh = weak_for_content.clone();
                    let pid_refresh = pid_for_content.clone();
                    let weak_edit = weak_for_content.clone();
                    let pid_edit = pid_for_content.clone();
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
                                .disabled(is_inflight || is_user_only)
                                .label(if is_inflight { "刷新中" } else { "刷新" })
                                .tooltip(if is_user_only {
                                    "当前已设为仅使用用户配置模型（已禁用自动探测）"
                                } else {
                                    "重新探测可用模型列表"
                                })
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = weak_refresh.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.trigger_model_discovery(&pid_refresh, true, cx);
                                        });
                                    }
                                }),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id_for_content}-edit-models")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Pencil)
                                .label("编辑模型")
                                .tooltip("编辑当前 CLI 的模型清单与探测策略")
                                .on_click(cx.listener(move |pop_state, _, window, cx| {
                                    pop_state.dismiss(window, cx);
                                    if let Some(ent) = weak_edit.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.open_provider_models_editor(
                                                pid_edit.clone(),
                                                window,
                                                cx,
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
                        .max_h(px(280.))
                        .overflow_y_scroll()
                        .gap(px(2.));

                    if !trimmed_query.is_empty() && !has_exact_match {
                        if custom_id_valid {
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
                                                cb_custom(
                                                    this,
                                                    Some(custom_id.clone()),
                                                    None,
                                                    cx,
                                                );
                                            });
                                        }
                                    })),
                            );
                        } else {
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("自定义模型 ID 不可含空白、括号或告警前缀"),
                            );
                        }
                    }

                    if filtered_models.is_empty() {
                        let empty_msg = if is_inflight && trimmed_query.is_empty() {
                            "正在探测可用模型..."
                        } else if trimmed_query.is_empty() {
                            if is_user_only {
                                "暂无自定义模型，可点击右上角「编辑模型」添加"
                            } else {
                                "暂无缓存模型，可点击「刷新」探测或「编辑模型」添加"
                            }
                        } else if custom_id_valid {
                            "未匹配到预设模型，可点击上方「使用自定义模型 ID」"
                        } else {
                            "未匹配到可用模型"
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
                        let hi_idx = (*hi_for_content.borrow())
                            .min(filtered_models.len().saturating_sub(1));
                        for (idx, m) in filtered_models.into_iter().enumerate() {
                            let is_cur = cur_for_content.as_deref() == Some(m.id.as_str());
                            let is_match_hi = !trimmed_query.is_empty() && idx == hi_idx;
                            let model_id = m.id.clone();
                            let display_name = m
                                .name
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty() && *s != m.id.as_str())
                                .map(str::to_string);
                            let primary_title = display_name
                                .clone()
                                .unwrap_or_else(|| model_id.clone());
                            let has_separate_id = display_name.is_some();
                            let inference_provider_row = m
                                .inference_provider
                                .as_deref()
                                .map(str::trim)
                                .filter(|p| !p.is_empty())
                                .map(str::to_string);
                            let mut tip_text = match (&display_name, m.description.as_deref()) {
                                (Some(name), Some(desc)) if !desc.trim().is_empty() => {
                                    format!("{name}\n{model_id}\n{desc}")
                                }
                                (Some(name), _) => format!("{name}\n{model_id}"),
                                (None, Some(desc)) if !desc.trim().is_empty() => {
                                    format!("{model_id}\n{desc}")
                                }
                                _ => model_id.clone(),
                            };
                            if let Some(ref provider) = inference_provider_row {
                                tip_text.push_str(&format!("\n推理提供方：{provider}"));
                            }
                            let weak_item = weak_for_content.clone();
                            let cb_item = on_select_for_content.clone();
                            let pick_id = model_id.clone();
                            let pick_effort = if is_cur {
                                cur_effort_for_content.clone().or_else(|| m.default_effort.clone())
                            } else {
                                m.default_effort.clone()
                            };
                            let efforts = m.efforts.clone();
                            let default_eff = m.default_effort.clone();

                            let mut info_col = v_flex().flex_1().min_w(px(0.)).gap(px(1.)).child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .when(!has_separate_id, |el| el.font_family("Menlo"))
                                            .text_color(if is_cur {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            })
                                            .child(primary_title),
                                    )
                                    .when_some(inference_provider_row, |el, ip| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(px(110.))
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(ip),
                                        )
                                    })
                                    .when(is_match_hi, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .px_1()
                                                .rounded(px(3.))
                                                .bg(theme.primary.opacity(0.12))
                                                .text_xs()
                                                .text_color(theme.primary)
                                                .child("↵"),
                                        )
                                    }),
                            );

                            if has_separate_id {
                                info_col = info_col.child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(model_id.clone()),
                                );
                            }

                            if effort_flag_supported && !efforts.is_empty() {
                                let mut eff_row = h_flex().gap_1().flex_wrap().pt(px(2.));
                                for (eidx, eff) in efforts.iter().enumerate() {
                                    let is_eff_active = is_cur
                                        && cur_effort_for_content.as_deref()
                                            == Some(eff.as_str());
                                    let is_eff_default = default_eff.as_deref() == Some(eff.as_str());
                                    let weak_eff = weak_for_content.clone();
                                    let cb_eff = on_select_for_content.clone();
                                    let pid_eff = model_id.clone();
                                    let eff_val = eff.clone();
                                    let eff_lbl = if is_eff_default {
                                        format!("{eff}*")
                                    } else {
                                        eff.clone()
                                    };
                                    eff_row = eff_row.child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "{id_for_content}-item-{idx}-eff-{eidx}"
                                            )))
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(if is_eff_active {
                                                theme.primary
                                            } else {
                                                theme.border
                                            })
                                            .bg(if is_eff_active {
                                                theme.primary.opacity(0.15)
                                            } else {
                                                theme.secondary.opacity(0.6)
                                            })
                                            .text_xs()
                                            .text_color(if is_eff_active {
                                                theme.primary
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .hover(|s| s.border_color(theme.primary))
                                            .child(eff_lbl)
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |state, _, window, cx| {
                                                cx.stop_propagation();
                                                state.dismiss(window, cx);
                                                if let Some(ent) = weak_eff.upgrade() {
                                                    let next_eff = if is_eff_active {
                                                        None
                                                    } else {
                                                        Some(eff_val.clone())
                                                    };
                                                    ent.update(cx, |this, cx| {
                                                        cb_eff(
                                                            this,
                                                            Some(pid_eff.clone()),
                                                            next_eff,
                                                            cx,
                                                        );
                                                    });
                                                }
                                            })),
                                    );
                                }
                                info_col = info_col.child(eff_row);
                            }

                            list_col = list_col.child(
                                h_flex()
                                    .id(SharedString::from(format!(
                                        "{id_for_content}-item-{idx}"
                                    )))
                                    .flex_shrink_0()
                                    .px_2()
                                    .py_1()
                                    .gap_1p5()
                                    .items_start()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .bg(if is_cur || is_match_hi {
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
                                    .child(
                                        div()
                                            .w(px(12.))
                                            .pt(px(2.))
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
                                    .child(info_col)
                                    .on_click(cx.listener(move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = weak_item.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                cb_item(
                                                    this,
                                                    Some(pick_id.clone()),
                                                    pick_effort.clone(),
                                                    cx,
                                                );
                                            });
                                        }
                                    })),
                            );
                        }
                    }

                    v_flex()
                        .w_full()
                        .gap_1()
                        .child(search_bar)
                        .when_some(model_discovery_error, |el, error| {
                            el.child(
                                div()
                                    .px_2()
                                    .text_xs()
                                    .text_color(tokens.danger.fg)
                                    .child(format!("模型探测失败：{error}")),
                            )
                        })
                        .child(pinned_default_row)
                        .child(div().w_full().h(px(1.)).bg(theme.border.opacity(0.6)))
                        .child(list_col)
                }),
        )
        .into_any_element()
}

/// Paseo 风格 CLI 模型清单编辑器弹窗（直接写回 `~/.arbiter/providers/<id>.toml`）
fn render_provider_models_editor_modal(
    app: &mut ArbiterApp,
    ed: &ProviderModelsEditorState,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let danger = ui_tokens::semantic_danger(&theme);
    let entry_count = ed.entries.len();

    let mut entries_list = v_flex()
        .id("modal-provider-models-list")
        .flex_1()
        .min_h(px(140.))
        .max_h(px(260.))
        .overflow_y_scroll()
        .p_2()
        .gap_1()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    if ed.entries.is_empty() {
        entries_list = entries_list.child(
            div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂未配置自定义模型，可在下方添加"),
        );
    } else {
        for (idx, entry) in ed.entries.iter().enumerate() {
            let is_editing = ed.editing_index == Some(idx);
            let primary_lbl = entry.display_label().to_string();
            let has_distinct_label = entry
                .label
                .as_deref()
                .map(str::trim)
                .is_some_and(|l| !l.is_empty() && l != entry.id);
            let effort_summary = if entry.efforts.is_empty() {
                None
            } else {
                let def = entry
                    .default_effort
                    .as_deref()
                    .map(|d| format!(" · 默认 {d}"))
                    .unwrap_or_default();
                Some(format!("推理: {}{def}", entry.efforts.join("/")))
            };

            entries_list = entries_list.child(
                h_flex()
                    .flex_shrink_0()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .bg(if is_editing {
                        tokens.row_active
                    } else {
                        ui_tokens::card_surface_bg(&theme)
                    })
                    .border_1()
                    .border_color(if is_editing {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap(px(2.))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .when(!has_distinct_label, |el| el.font_family("Menlo"))
                                            .text_color(theme.foreground)
                                            .child(primary_lbl),
                                    )
                                    .when_some(effort_summary, |el, summary| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .px_1p5()
                                                .rounded(px(4.))
                                                .bg(theme.secondary)
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(summary),
                                        )
                                    }),
                            )
                            .when(has_distinct_label, |el| {
                                el.child(
                                    div()
                                        .truncate()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(entry.id.clone()),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!("model-ed-up-{idx}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(idx == 0)
                                    .icon(LucideIcon::ChevronUp)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_provider_model_entry(idx, -1, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("model-ed-down-{idx}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(idx + 1 >= entry_count)
                                    .icon(LucideIcon::ChevronDown)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_provider_model_entry(idx, 1, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("model-ed-edit-{idx}")))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Pencil)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.begin_edit_provider_model_entry(
                                            Some(idx),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("model-ed-del-{idx}")))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Trash)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_provider_model_entry(idx, cx);
                                    })),
                            ),
                    ),
            );
        }
    }

    let is_user_only = ed.model_source_mode == ModelSourceMode::UserOnly;
    let is_editing = ed.editing_index.is_some();

    v_flex()
        .id("modal-provider-models-editor")
        .relative()
        .occlude()
        .w(px(620.))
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
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("编辑模型清单 · {}", ed.provider_name)),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(ed.provider_id.clone()),
                        ),
                )
                .child(
                    Button::new("modal-provider-models-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_provider_models_editor(cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("模型来源策略"),
                )
                .child(
                    ui_tokens::segmented_bar(&theme)
                        .child(
                            ui_tokens::segmented_item(
                                "provider-model-src-probe",
                                "用户优先 + 自动探测",
                                !is_user_only,
                                &theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_provider_models_editor_source_mode(
                                    ModelSourceMode::UserFirstWithProbe,
                                    cx,
                                );
                            })),
                        )
                        .child(
                            ui_tokens::segmented_item(
                                "provider-model-src-user-only",
                                "仅使用用户配置",
                                is_user_only,
                                &theme,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_provider_models_editor_source_mode(
                                    ModelSourceMode::UserOnly,
                                    cx,
                                );
                            })),
                        ),
                ),
        )
        .when_some(ed.error.clone(), |el, err| {
            el.child(
                div()
                    .px_2p5()
                    .py_1p5()
                    .rounded_md()
                    .bg(ui_tokens::banner_danger_bg(&theme))
                    .border_1()
                    .border_color(danger.opacity(0.4))
                    .text_xs()
                    .text_color(danger)
                    .child(err),
            )
        })
        .child(entries_list)
        .child(
            v_flex()
                .p_2p5()
                .gap_2()
                .rounded_md()
                .bg(ui_tokens::card_surface_bg(&theme))
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("真实模型 ID"),
                                )
                                .child(Input::new(&app.model_edit_id_input).small()),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("展示名"),
                                )
                                .child(Input::new(&app.model_edit_label_input).small()),
                        ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_end()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("可选推理档位"),
                                )
                                .child(Input::new(&app.model_edit_efforts_input).small()),
                        )
                        .child(
                            v_flex()
                                .w(px(140.))
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("默认强度"),
                                )
                                .child(Input::new(&app.model_edit_default_effort_input).small()),
                        )
                        .when(is_editing, |el| {
                            el.child(
                                Button::new("model-ed-entry-cancel")
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label("取消编辑")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.begin_edit_provider_model_entry(None, window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("model-ed-entry-upsert")
                                .secondary()
                                .with_size(Size::Small)
                                .label(if is_editing { "更新条目" } else { "添加条目" })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.upsert_provider_model_entry_from_inputs(window, cx);
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-provider-models-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_provider_models_editor(cx);
                        })),
                )
                .child(
                    Button::new("modal-provider-models-save")
                        .primary()
                        .with_size(Size::Small)
                        .label("保存配置")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_provider_models_editor(cx);
                        })),
                ),
        )
        .into_any_element()
}

/// Agent 与 CLI 工具管理弹窗（内置 16 种工具 + 自定义扩展 + 新版本识别 + 原生安装/升级/卸载）

fn render_native_title_ai_card(
    app: &mut ArbiterApp,
    window: &mut Window,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    use arbiter_plugin::session_title_ai::eligible_title_ai_providers;

    let eligible_providers = eligible_title_ai_providers();
    let enabled = app.app_prefs.native_title_ai_enabled;
    let current = app
        .app_prefs
        .native_title_ai_provider
        .trim()
        .to_ascii_lowercase();
    let is_auto = current.is_empty();
    let mut choices: Vec<(String, String, bool)> = Vec::new();
    for (provider, detected) in app.plugin_host.all_providers_status() {
        if provider.id == "shell" || detected.is_none() {
            continue;
        }
        let eligible = eligible_providers.iter().any(|id| id == &provider.id);
        choices.push((provider.id, provider.name, eligible));
    }
    choices.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()));
    let current_label = if is_auto {
        "自动选择首个合格可用".to_string()
    } else {
        choices
            .iter()
            .find(|(id, _, _)| id == &current)
            .map(|(_, name, _)| name.clone())
            .unwrap_or_else(|| {
                app.plugin_host
                    .find_provider(&current)
                    .map(|p| p.name)
                    .unwrap_or_else(|| current.clone())
            })
    };
    let effective_pid = if is_auto {
        eligible_providers.first().cloned()
    } else {
        eligible_providers.iter().find(|id| *id == &current).cloned()
    };
    let current_model_trimmed = app.app_prefs.native_title_ai_model.trim().to_string();
    let model_picker_el = if !enabled {
        let disabled_label = if current_model_trimmed.is_empty() {
            "跟随 CLI 默认".to_string()
        } else {
            current_model_trimmed.clone()
        };
        div()
            .id("native-title-ai-model-disabled-wrap")
            .flex_shrink_0()
            .tooltip(|window, cx| {
                Tooltip::new("请先启用「原生会话标题提炼」后再选择模型").build(window, cx)
            })
            .child(
                Button::new("native-title-ai-model-btn")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label(disabled_label),
            )
            .into_any_element()
    } else if let Some(effective_pid) = effective_pid {
        let supports_model_flag = app
            .plugin_host
            .find_provider(&effective_pid)
            .as_ref()
            .is_some_and(provider_supports_model_flag);
        let lock_provider = is_auto.then(|| effective_pid.clone());
        let current_model_opt =
            (!current_model_trimmed.is_empty()).then_some(current_model_trimmed.as_str());
        render_searchable_model_picker(
            "native-title-ai-model",
            &effective_pid,
            current_model_opt,
            supports_model_flag,
            app,
            window,
            cx,
            move |this, picked_model, cx| {
                this.set_native_title_ai_model(picked_model, lock_provider.clone(), cx);
            },
        )
    } else if is_auto {
        div()
            .id("native-title-ai-model-disabled-wrap")
            .flex_shrink_0()
            .tooltip(|window, cx| {
                Tooltip::new(
                    "当前本机无已安装且通过无头只读隔离准入的提供方（仅支持 Claude、Codex、Grok）",
                )
                .build(window, cx)
            })
            .child(
                Button::new("native-title-ai-model-btn")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label("暂无可用提供方"),
            )
            .into_any_element()
    } else {
        let tip = format!(
            "当前配置的提供方「{current_label}」未安装或未通过无头只读隔离准入，请先改选提供方"
        );
        div()
            .id("native-title-ai-model-disabled-wrap")
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                Button::new("native-title-ai-model-btn")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label("当前提供方不可用"),
            )
            .into_any_element()
    };

    let weak = cx.entity().downgrade();
    let current_for_menu = current.clone();
    let choices_for_menu = choices.clone();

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
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("原生会话标题提炼"),
                )
                .child(
                    Switch::new("native-title-ai-enabled")
                        .with_size(Size::XSmall)
                        .checked(enabled)
                        .label("启用")
                        .on_change(cx.listener(|this, next: &bool, _, cx| {
                            this.set_native_title_ai_enabled(*next, cx);
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("默认关闭。开启后由合格的 CLI 在无头只读隔离进程中提炼 10 字以内（2~10 字且至少 2 个汉字，超限不截断）的中文短标题，覆盖英文会话与超 10 字原生中文标题（含中文首句）；用户手动改名、原生自定义标题（custom-title）、≤10 字原生中文摘要与系统自动标题保持不被覆写。未启用或提炼失败时保持本地 64 字提取。不合格的 Agent 不能启动无头只读且不写原生库的隔离进程。"),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("提供方"),
                )
                .child(
                    Button::new("native-title-ai-provider")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(!enabled)
                        .label(format!("{current_label} ▾"))
                        .dropdown_menu(move |mut menu, _, _| {
                            let weak_auto = weak.clone();
                            let selected_auto = current_for_menu.is_empty();
                            menu = menu.item(
                                PopupMenuItem::new("自动选择首个合格可用")
                                    .checked(selected_auto)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak_auto.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_native_title_ai_provider(String::new(), cx);
                                            });
                                        }
                                    }),
                            );
                            for (id, name, eligible) in &choices_for_menu {
                                let label = if *eligible {
                                    name.clone()
                                } else {
                                    format!("{name}（缺乏无头只读不写库隔离能力）")
                                };
                                let pid = id.clone();
                                let checked = current_for_menu == *id;
                                let weak_item = weak.clone();
                                let mut item = PopupMenuItem::new(label).checked(checked);
                                if *eligible {
                                    item = item.on_click(move |_, _, cx| {
                                        if let Some(ent) = weak_item.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_native_title_ai_provider(pid.clone(), cx);
                                            });
                                        }
                                    });
                                } else {
                                    item = item.disabled(true);
                                }
                                menu = menu.item(item);
                            }
                            menu
                        }),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("模型"),
                )
                .child(model_picker_el),
        )
        .into_any_element()
}

/// 提交说明 AI 生成卡片（与原生会话标题提炼卡片对称；关闭自动生成仍可预选 provider/model 供手工 ✨ 使用）
fn render_commit_ai_card(
    app: &mut ArbiterApp,
    window: &mut Window,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    const COMMIT_AI_PROVIDER_ORDER: [&str; 3] = ["claude", "codex", "grok"];

    let enabled = app.commit_ai_enabled;
    let current = app.commit_ai_provider.trim().to_ascii_lowercase();
    let is_auto = current.is_empty();
    let mut choices: Vec<(String, String, bool)> = Vec::new();
    for (provider, detected) in app.plugin_host.all_providers_status() {
        if provider.id == "shell" || detected.is_none() {
            continue;
        }
        let eligible = COMMIT_AI_PROVIDER_ORDER
            .iter()
            .any(|id| *id == provider.id.as_str());
        choices.push((provider.id, provider.name, eligible));
    }
    choices.sort_by(|a, b| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()));
    let auto_pid = COMMIT_AI_PROVIDER_ORDER.iter().find_map(|pid| {
        choices
            .iter()
            .find(|(id, _, eligible)| *eligible && id == pid)
            .map(|(id, _, _)| id.clone())
    });
    let current_label = if is_auto {
        "自动选择可用提供方".to_string()
    } else {
        choices
            .iter()
            .find(|(id, _, _)| id == &current)
            .map(|(_, name, _)| name.clone())
            .unwrap_or_else(|| {
                app.plugin_host
                    .find_provider(&current)
                    .map(|p| p.name)
                    .unwrap_or_else(|| current.clone())
            })
    };
    let effective_pid = if is_auto {
        auto_pid
    } else {
        choices
            .iter()
            .find(|(id, _, eligible)| *eligible && id == &current)
            .map(|(id, _, _)| id.clone())
    };
    let current_model_trimmed = app.commit_ai_model.trim().to_string();
    let model_picker_el = if let Some(effective_pid) = effective_pid {
        let supports_model_flag = app
            .plugin_host
            .find_provider(&effective_pid)
            .as_ref()
            .is_some_and(provider_supports_model_flag);
        let current_model_opt =
            (!current_model_trimmed.is_empty()).then_some(current_model_trimmed.as_str());
        let auto_lock_pid = is_auto.then(|| effective_pid.clone());
        render_searchable_model_picker(
            "commit-ai-model",
            &effective_pid,
            current_model_opt,
            supports_model_flag,
            app,
            window,
            cx,
            move |this, picked_model, cx| {
                this.set_commit_ai_model(
                    picked_model.unwrap_or_default(),
                    auto_lock_pid.clone(),
                    cx,
                );
            },
        )
    } else if is_auto {
        div()
            .id("commit-ai-model-disabled-wrap")
            .flex_shrink_0()
            .tooltip(|window, cx| {
                Tooltip::new(
                    "当前本机无已安装的提交说明 AI 提供方（支持 Claude、Codex、Grok）；仍可保留配置，生成时自动降级为中文兜底",
                )
                .build(window, cx)
            })
            .child(
                Button::new("commit-ai-model-btn")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label("暂无可用提供方"),
            )
            .into_any_element()
    } else {
        let tip = format!(
            "当前配置的提供方「{current_label}」未安装或不受支持，请先改选提供方；保留配置时生成将降级为中文兜底"
        );
        div()
            .id("commit-ai-model-disabled-wrap")
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                Button::new("commit-ai-model-btn")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(true)
                    .label("当前提供方不可用"),
            )
            .into_any_element()
    };

    let weak = cx.entity().downgrade();
    let current_for_menu = current.clone();
    let choices_for_menu = choices.clone();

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
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("提交说明 AI 生成"),
                )
                .child(
                    Switch::new("commit-ai-enabled")
                        .with_size(Size::XSmall)
                        .checked(enabled)
                        .label("启用")
                        .on_change(cx.listener(|this, next: &bool, _, cx| {
                            this.set_commit_ai_enabled(*next, cx);
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("开启后在交付抽屉首次就绪时自动生成提交说明；关闭后仍可预选提供方与模型，供交付/Diff 手工点击 ✨ 使用（无可用 CLI 时降级本地中文兜底）。"),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("提供方"),
                )
                .child(
                    Button::new("commit-ai-provider")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(format!("{current_label} ▾"))
                        .tooltip("即使未启用自动生成，也可预选提交说明 AI 提供方")
                        .dropdown_menu(move |mut menu, _, _| {
                            let weak_auto = weak.clone();
                            let selected_auto = current_for_menu.is_empty();
                            menu = menu.item(
                                PopupMenuItem::new("自动选择可用提供方")
                                    .checked(selected_auto)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = weak_auto.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_commit_ai_provider(String::new(), cx);
                                            });
                                        }
                                    }),
                            );
                            for (id, name, eligible) in &choices_for_menu {
                                let label = if *eligible {
                                    name.clone()
                                } else {
                                    format!("{name}（不支持提交说明隔离生成）")
                                };
                                let pid = id.clone();
                                let checked = current_for_menu == *id;
                                let weak_item = weak.clone();
                                let mut item = PopupMenuItem::new(label).checked(checked);
                                if *eligible {
                                    item = item.on_click(move |_, _, cx| {
                                        if let Some(ent) = weak_item.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_commit_ai_provider(pid.clone(), cx);
                                            });
                                        }
                                    });
                                } else {
                                    item = item.disabled(true);
                                }
                                menu = menu.item(item);
                            }
                            menu
                        }),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.foreground)
                        .child("模型"),
                )
                .child(model_picker_el),
        )
        .into_any_element()
}

pub(crate) fn render_cli_settings_content(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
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
    let updatable_ids: Vec<String> = app
        .plugin_host
        .all_providers_status()
        .into_iter()
        .filter(|(p, path)| {
            p.enabled
                && p.id != "shell"
                && path.is_some()
                && app
                    .cli_version_statuses
                    .get(&p.id)
                    .is_some_and(|s| s.update_available)
                && resolve_effective_upgrade_cmd(p).is_some()
        })
        .map(|(p, _)| p.id.clone())
        .collect();
    let updatable_cnt = updatable_ids.len();
    let idle_updatable_cnt = updatable_ids
        .iter()
        .filter(|id| !app.is_cli_task_busy(id.as_str()))
        .count();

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
        let install_cmd_term = resolve_effective_install_cmd(&provider);
        let effective_upgrade_cmd = resolve_effective_upgrade_cmd(&provider);
        let effective_uninstall_cmd = resolve_effective_uninstall_cmd(&provider);
        let has_install = install_cmd_term.is_some();
        let has_upgrade = effective_upgrade_cmd.is_some();
        let has_uninstall = effective_uninstall_cmd.is_some();
        let is_builtin = is_builtin_provider_id(&provider.id);
        let can_open_usage = installed && provider.id != "shell";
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

        let busy_this = app.is_cli_task_busy(&provider.id);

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
                    .child({
                        let usage_id = provider.id.clone();
                        let usage_name = provider.name.clone();
                        let info = h_flex()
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
                            );
                        if can_open_usage {
                            info.id((ElementId::from("cli-usage-row"), usage_id.clone()))
                                .cursor_pointer()
                                .hover(|el| el.bg(theme.accent))
                                .tooltip(|window, cx| {
                                    Tooltip::new("查看账号与套餐余量").build(window, cx)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_agent_usage_modal(
                                        usage_id.clone(),
                                        usage_name.clone(),
                                        cx,
                                    );
                                }))
                                .into_any_element()
                        } else {
                            info.into_any_element()
                        }
                    })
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
                                    .disabled(busy_this)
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
                                    .disabled(busy_this)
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
                                    .disabled(busy_this)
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
                            .when(provider.id != "shell", |el| {
                                let pid_models = provider.id.clone();
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "cli-edit-models-{}",
                                        provider.id
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Pencil)
                                    .label("模型")
                                    .tooltip("编辑该 CLI 的模型清单与探测策略")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_provider_models_editor(
                                            pid_models.clone(),
                                            window,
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
                                    .disabled(busy_this)
                                    .icon(LucideIcon::Trash)
                                    .tooltip("卸载该 CLI 工具")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_cli_uninstall(pid_uninstall.clone(), cx);
                                    })),
                                )
                            })
                            .when(can_open_usage, |el| {
                                let pid_usage = provider.id.clone();
                                let pname_usage = provider.name.clone();
                                el.child(
                                    Button::new((ElementId::from("cli-usage"), pid_usage.clone()))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ChartColumn)
                                        .tooltip("查看用量与套餐余量")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_agent_usage_modal(
                                                pid_usage.clone(),
                                                pname_usage.clone(),
                                                cx,
                                            );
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
        .size_full()
        .min_h(px(0.))
        .p_5()
        .gap_2p5()
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_start()
                .gap_3()
                .child(
                    div()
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
                                .child("支持新版本自动识别、按需升级与一键卸载"),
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
                        .when(updatable_cnt > 0, |el| {
                            el.child(
                                Button::new("modal-cli-upgrade-all")
                                    .with_size(Size::XSmall)
                                    .disabled(idle_updatable_cnt == 0)
                                    .icon(LucideIcon::CircleArrowUp)
                                    .primary()
                                    .label(if idle_updatable_cnt == 0 {
                                        "升级中...".to_string()
                                    } else {
                                        format!("一键升级 ({idle_updatable_cnt})")
                                    })
                                    .tooltip("仅升级检测到新版本的已安装 CLI 工具，绝不重复全量重装")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_cli_upgrade_all(cx);
                                    })),
                            )
                        })
                        .child({
                            let remote_checking = (app.cli_checking_updates && app.cli_checking_remote)
                                || app.cli_pending_remote_check
                                || (app.openspec_cli_checking && app.openspec_cli_checking_remote)
                                || app.openspec_pending_remote_check;
                            Button::new("modal-cli-recheck")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(remote_checking)
                                .icon(LucideIcon::RefreshCw)
                                .label(if remote_checking { "检测中..." } else { "检测更新" })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_cli_detection(cx);
                                }))
                        }),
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

    let mut body_extras: Vec<AnyElement> = Vec::new();
    if !app.cli_running_tasks.is_empty() {
        let running_tasks: Vec<(String, String)> = app
            .cli_running_tasks
            .iter()
            .map(|(target_id, busy_msg)| (target_id.clone(), busy_msg.clone()))
            .collect();
        if running_tasks.len() == 1 {
            let (_, busy_msg) = &running_tasks[0];
            body_extras.push(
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
                    )
                    .into_any_element(),
            );
        } else {
            let mut running_box = v_flex()
                .px_3()
                .py_2()
                .gap_1p5()
                .rounded_md()
                .bg(theme.primary.opacity(0.1))
                .border_1()
                .border_color(theme.primary.opacity(0.25))
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::RefreshCw)
                                .size(px(13.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!(
                                    "正在执行 {} 项 CLI 任务",
                                    running_tasks.len()
                                )),
                        ),
                );
            for (target_id, busy_msg) in &running_tasks {
                running_box = running_box.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1()
                                .rounded(px(3.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(target_id.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(busy_msg.clone()),
                        ),
                );
            }
            body_extras.push(running_box.into_any_element());
        }
    }

    if !app.cli_task_results.is_empty() {
        let result_rows: Vec<(String, String, bool, String, String, Option<String>)> = app
            .cli_task_results
            .iter()
            .map(|r| {
                (
                    r.target_id.clone(),
                    r.display_name.clone(),
                    r.is_err,
                    r.title.clone(),
                    r.log.clone(),
                    r.retry_cmd.clone(),
                )
            })
            .collect();
        if result_rows.len() > 1 {
            body_extras.push(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("最近 CLI 任务结果 ({})", result_rows.len())),
                    )
                    .child(
                        Button::new("modal-cli-results-clear-all")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Trash)
                            .label("清空全部")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_cli_task_results(cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        for (target_id, display_name, is_err, title, log, retry_cmd) in result_rows {
            let color = if is_err {
                ui_tokens::semantic_danger(&theme)
            } else {
                ui_tokens::semantic_success(&theme)
            };
            let failed_cmd_opt = if is_err {
                retry_cmd.map(|cmd| (display_name.clone(), cmd))
            } else {
                None
            };
            let run_tid = target_id.clone();
            body_extras.push(
                v_flex()
                    .p_2()
                    .gap_1()
                    .rounded_md()
                    .border_1()
                    .border_color(color.opacity(0.3))
                    .bg(if is_err {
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
                                    .child(title),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .flex_shrink_0()
                                    .when_some(failed_cmd_opt, |el, (pname_f, cmd_f)| {
                                        el.child(
                                            Button::new(SharedString::from(format!(
                                                "modal-cli-log-run-term-{run_tid}"
                                            )))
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
                                    .child({
                                        let close_tid = target_id.clone();
                                        Button::new(SharedString::from(format!(
                                            "modal-cli-log-close-{target_id}"
                                        )))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::X)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.dismiss_cli_task_result(close_tid.as_str(), cx);
                                            cx.notify();
                                        }))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "modal-cli-task-log-scroll-{target_id}"
                            )))
                            .max_h(px(140.))
                            .overflow_y_scroll()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(log),
                    )
                    .into_any_element(),
            );
        }
    }

    let body_scroll = v_flex()
        .id("modal-cli-body-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_2p5()
        .child(
            v_flex()
                .id("settings-interactive-collab-section")
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .child(Icon::new(LucideIcon::Layers).size_3p5())
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("阶段协同路由（交互会话）"),
                        ),
                )
                .child(render_global_stage_routes_card(app, window, &theme, cx))
                .child(render_openspec_engine_card(app, &theme, cx))
                .children(body_extras)
                .child(list_box),
        )
        .child(
            v_flex()
                .id("settings-lightweight-ai-section")
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .child(Icon::new(LucideIcon::Sparkles).size_3p5())
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("轻量 AI 辅助（无头只读）"),
                        ),
                )
                .child(render_native_title_ai_card(app, window, &theme, cx))
                .child(render_commit_ai_card(app, window, &theme, cx)),
        );

    card.child(body_scroll).into_any_element()
}

/// 核心协同引擎 OpenSpec CLI 一键安装 / 升级 / 卸载卡片
fn render_global_stage_routes_card(
    app: &mut ArbiterApp,
    window: &mut Window,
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
    for slot in StageSlot::ALL {
        let slot_cfg = app.global_stage_routes.slot(slot).clone();
        let slot_label = match slot {
            StageSlot::Planning => "规划 (planning)",
            StageSlot::Review => "审查 (review)",
            StageSlot::Implement => "开发 (implement)",
            StageSlot::Merge => "冲突合并 (merge)",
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
        let supports_effort = effective_provider
            .as_ref()
            .is_some_and(provider_supports_effort_flag);
        let effective_pid = effective_provider
            .as_ref()
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let policy_label = match slot_cfg.session_policy {
            StageSessionPolicy::NewSession => "新建干净会话",
            StageSessionPolicy::ReusePhase => "按槽位复用",
        };
        let policy_tooltip = match slot_cfg.session_policy {
            StageSessionPolicy::NewSession => "每次派发新建独立会话，点击切换为按槽位复用",
            StageSessionPolicy::ReusePhase => "复用同槽位最近活跃的在线会话（无标签终端首次派发自动绑定当前槽位）",
        };

        let weak_prov = cx.entity().downgrade();
        let providers_for_menu = ai_providers.clone();
        let preferred_for_menu = preferred_name.clone();
        let cur_pid = slot_cfg.provider_id.clone();

        let model_cell = h_flex()
            .flex_1()
            .min_w(px(150.))
            .gap_1()
            .items_center()
            .child(render_searchable_model_and_effort_picker(
                format!("global-stage-model-{}", slot.as_tag()),
                &effective_pid,
                slot_cfg.model.as_deref(),
                slot_cfg.effort.as_deref(),
                supports_model,
                supports_effort,
                app,
                window,
                cx,
                move |this, next_model, next_effort, cx| {
                    this.update_global_stage_slot_model_and_effort(
                        slot,
                        next_model,
                        next_effort,
                        cx,
                    );
                },
            ));
        let model_cell = model_cell.into_any_element();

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

    let global_replan_max = app.global_auto_critic_replan_max_rounds();
    let global_review_max = app.global_max_auto_review_rounds().clamp(1, 10);

    let review_max_bar = h_flex()
        .w_full()
        .pt_2()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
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
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("自动审阅返工轮次上限（全局默认）"),
                )
                .child(
                    Button::new("global-review-max-dec")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(global_review_max <= 1)
                        .icon(LucideIcon::Minus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_global_max_auto_review_rounds(
                                global_review_max.saturating_sub(1).max(1),
                                cx,
                            );
                        })),
                )
                .child(
                    div()
                        .id("global-review-max-value")
                        .min_w(px(36.))
                        .text_center()
                        .font_family("Menlo")
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("{global_review_max} 轮")),
                )
                .child(
                    Button::new("global-review-max-inc")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(global_review_max >= 10)
                        .icon(LucideIcon::Plus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_global_max_auto_review_rounds(
                                (global_review_max + 1).min(10),
                                cx,
                            );
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("1~10 轮，保存仅更新全局默认，不覆盖各工作区已有设置"),
        );

    let replan_bar = h_flex()
        .w_full()
        .pt_2()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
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
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("挑刺自动回流上限（全局默认）"),
                )
                .child(
                    Button::new("global-replan-max-dec")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(global_replan_max <= 1)
                        .icon(LucideIcon::Minus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_global_auto_critic_replan_max_rounds(
                                global_replan_max.saturating_sub(1).max(1),
                                cx,
                            );
                        })),
                )
                .child(
                    div()
                        .min_w(px(36.))
                        .text_center()
                        .font_family("Menlo")
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("{global_replan_max} 次")),
                )
                .child(
                    Button::new("global-replan-max-inc")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(global_replan_max >= 10)
                        .icon(LucideIcon::Plus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_global_auto_critic_replan_max_rounds(
                                (global_replan_max + 1).min(10),
                                cx,
                            );
                        })),
                ),
        );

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
                .items_center()
                .gap_1p5()
                .child(Icon::new(LucideIcon::Layers).size_3p5())
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("阶段协同设置"),
                ),
        )
        .child(rows_col)
        .child(replan_bar)
        .child(review_max_bar)
        .into_any_element()
}

fn render_openspec_engine_card(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let status = app.openspec_cli_status.clone().unwrap_or_default();
    let cfg = &app.openspec_cli_config;
    let busy = app.is_cli_task_busy(OPENSPEC_CLI_TASK_ID);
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
                        .when(!installed, |el| {
                            el.child(
                                Button::new("openspec-cli-install")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::Download)
                                    .label(if busy { "安装中..." } else { "一键安装" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("install", cx);
                                    })),
                            )
                        })
                        .when(installed, |el| {
                            el.child(if status.update_available {
                                Button::new("openspec-cli-upgrade")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::CircleArrowUp)
                                    .label(if busy { "升级中..." } else { "立即升级" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("upgrade", cx);
                                    }))
                            } else {
                                Button::new("openspec-cli-upgrade")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::RotateCw)
                                    .when(busy, |b| b.label("升级中..."))
                                    .tooltip("已是最新版本（点击可强制重新执行升级）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.run_openspec_cli_action("upgrade", cx);
                                    }))
                            })
                            .child(
                                Button::new("openspec-cli-uninstall")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(busy || resolve_openspec_uninstall_cmd(cfg, &status).is_err())
                                    .icon(LucideIcon::Trash)
                                    .label(if busy { "卸载中..." } else { "卸载" })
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
        "默认预览: feat(auth-v2): 阶段同步交付（支持 {slug} / {change_id} / {repo} / {title}）"
            .to_string()
    } else {
        let rendered = render_commit_template(
            Some(&commit_tpl_val),
            &CommitTemplateContext {
                slug: "auth-v2",
                change_id: Some("1024"),
                repo: "service-a",
                title: "用户认证改版",
            },
        )
        .unwrap_or_default();
        format!("预览: {rendered}")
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
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("协同与规范设置 · {proj_name}")),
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
                                .child("需求总仓"),
                        )
                        .child({
                            let repos_for_menu = repos_list.clone();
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
                                    if !repos_for_menu.is_empty() {
                                        menu = menu.separator();
                                    }
                                    for r in &repos_for_menu {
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
                                })
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("跨仓集中存放 proposal.md，单仓建议选“无”"),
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
                                "预览 (slug=auth-v2, 单号=1024, repo=service-a): 总仓={preview_hub_branch} | 业务仓={preview_code_branch}"
                            )
                        } else {
                            format!(
                                "预览 (slug=auth-v2, 单号=1024, repo=service-a): 业务仓分支={preview_code_branch}"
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
                .p_2p5()
                .gap_2()
                .rounded_md()
                .bg(ui_tokens::card_surface_bg(&theme))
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
                                .child("各仓默认基准分支（可选）"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("共 {} 个子仓", repos_list.len())),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("留空自动探测（如 preview / main / upstream/release/v2）；建树与归档均按此默认基准解析。"),
                )
                .child(if repos_list.is_empty() {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("当前项目未发现 Git 子仓库")
                        .into_any_element()
                } else {
                    let mut repo_rows = v_flex()
                        .id("modal-spec-repo-base-scroll")
                        .gap_1p5()
                        .max_h(px(150.))
                        .overflow_y_scroll();
                    for r in &repos_list {
                        let input_opt = app.spec_settings_repo_base_inputs.get(&r.name).cloned();
                        let fallback_val = app
                            .spec_settings_repo_base_branches
                            .get(&r.name)
                            .cloned()
                            .unwrap_or_default();
                        repo_rows = repo_rows.child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(160.))
                                        .flex_shrink_0()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(r.name.clone()),
                                )
                                .child(if let Some(input_ent) = input_opt {
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .child(Input::new(&input_ent).small())
                                        .into_any_element()
                                } else {
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_xs()
                                        .text_color(if fallback_val.is_empty() {
                                            theme.muted_foreground
                                        } else {
                                            theme.foreground
                                        })
                                        .child(if fallback_val.is_empty() {
                                            "自动探测".to_string()
                                        } else {
                                            fallback_val
                                        })
                                        .into_any_element()
                                }),
                        );
                    }
                    repo_rows.into_any_element()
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
                        .child("交付提交首行模板"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("交付页与 Diff 页自动生成 Git 提交的首行模板（支持 {slug} / {change_id} / {repo} / {title}），留空使用默认中文格式。"),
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
                    "默认启动参数",
                    Input::new(&app.cli_args_input).small().into_any_element(),
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div().flex_1().child(labeled_field(
                                "必需环境变量",
                                Input::new(&app.cli_req_env_input)
                                    .small()
                                    .into_any_element(),
                            )),
                        )
                        .child(
                            div().flex_1().child(labeled_field(
                                "注入环境变量",
                                Input::new(&app.cli_env_pairs_input)
                                    .small()
                                    .into_any_element(),
                            )),
                        ),
                )
                .child(labeled_field(
                    "原生安装命令",
                    Input::new(&app.cli_install_cmd_input)
                        .small()
                        .into_any_element(),
                ))
                .child(labeled_field(
                    "原生升级命令",
                    Input::new(&app.cli_upgrade_cmd_input)
                        .small()
                        .into_any_element(),
                ))
                .child(labeled_field(
                    "原生卸载命令",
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
                                .child("基于隔离的临时 Worktree 执行，不污染当前分支与主仓目录"),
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

    if let Some(message) = &app.git_ops_delete_result {
        right_panel = right_panel.child(
            div()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(tokens.success.bg)
                .text_xs()
                .text_color(tokens.success.fg)
                .child(message.clone()),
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

fn render_import_standard_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("import-standard", 560.0, 440.0);

    let total_projects = app
        .import_standard_preview
        .as_ref()
        .map(|p| p.projects.len())
        .unwrap_or(0);
    let selected_count = app
        .import_standard_preview
        .as_ref()
        .map(|p| {
            p.projects
                .iter()
                .filter(|item| app.import_standard_selected.contains(&item.project_id))
                .count()
        })
        .unwrap_or(0);
    let all_selected = total_projects > 0 && selected_count == total_projects;
    let select_all_label = if all_selected { "取消全选" } else { "全选" };

    let body: AnyElement = if let Some(err) = app.import_standard_error.as_deref() {
        v_flex()
            .flex_1()
            .min_h(px(120.))
            .child(
                h_flex()
                    .p_3()
                    .gap_2()
                    .items_start()
                    .rounded_md()
                    .border_1()
                    .border_color(tokens.danger.border)
                    .bg(tokens.danger.bg)
                    .child(
                        Icon::new(LucideIcon::CircleAlert)
                            .size(px(14.))
                            .text_color(tokens.danger.fg),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(tokens.danger.fg)
                            .child(err.to_string()),
                    ),
            )
            .into_any_element()
    } else if let Some(preview) = app.import_standard_preview.as_ref() {
        if preview.projects.is_empty() {
            v_flex()
                .flex_1()
                .min_h(px(120.))
                .items_center()
                .justify_center()
                .p_4()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .text_center()
                        .child(format!(
                            "正式版目录（{}）下暂无可导入项目",
                            preview.source_home.display()
                        )),
                )
                .into_any_element()
        } else {
            let mut list = v_flex()
                .id("import-standard-project-list")
                .flex_1()
                .min_h(px(120.))
                .overflow_y_scroll()
                .p_1p5()
                .gap_1()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border);

            for p in &preview.projects {
                let pid = p.project_id;
                let selected = app.import_standard_selected.contains(&pid);
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("import-standard-row-{pid}")))
                        .flex_shrink_0()
                        .w_full()
                        .px_2p5()
                        .py_1p5()
                        .gap_2p5()
                        .items_center()
                        .justify_between()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(if selected {
                            theme.primary.opacity(0.14)
                        } else {
                            ui_tokens::card_surface_bg(&theme)
                        })
                        .border_1()
                        .border_color(if selected {
                            theme.primary.opacity(0.45)
                        } else {
                            theme.border
                        })
                        .hover(|s| s.bg(theme.accent.opacity(0.5)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_import_standard_project(pid, cx);
                        }))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_2()
                                .items_center()
                                .child(render_modern_checkbox(selected, &theme))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .gap(px(2.))
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(p.name.clone()),
                                                )
                                                .when(p.already_imported, |el| {
                                                    el.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1p5()
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .bg(tokens.warning.bg)
                                                            .border_1()
                                                            .border_color(tokens.warning.border)
                                                            .text_xs()
                                                            .text_color(tokens.warning.fg)
                                                            .child("已存在 · 将合并"),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(p.root_path.display().to_string()),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("工作区 {}", p.workspace_count)),
                        ),
                );
            }

            v_flex()
                .flex_1()
                .min_h(px(120.))
                .gap_1p5()
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("来源目录：{}", preview.source_home.display())),
                )
                .when_some(
                    render_shared_physical_repo_full_banner(
                        "import-standard-shared-repo-notice",
                        &tokens,
                    ),
                    |el, banner| el.child(banner),
                )
                .child(list)
                .into_any_element()
        }
    } else {
        v_flex()
            .flex_1()
            .min_h(px(120.))
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("正在扫描正式版目录..."),
            )
            .into_any_element()
    };

    v_flex()
        .id("modal-import-standard-card")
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
                .gap_2()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("从正式版导入项目与工作空间"),
                )
                .child(
                    Button::new("modal-import-standard-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_import_standard_modal = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("仅导入项目与工作空间，不导入会话及历史运行数据"),
        )
        .child(body)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    Button::new("import-standard-select-all")
                        .secondary()
                        .with_size(Size::Small)
                        .disabled(total_projects == 0 || app.import_standard_busy)
                        .label(select_all_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_import_standard_select_all(cx);
                        })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Button::new("import-standard-cancel")
                                .secondary()
                                .with_size(Size::Small)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_import_standard_modal = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("import-standard-confirm")
                                .primary()
                                .with_size(Size::Small)
                                .disabled(selected_count == 0 || app.import_standard_busy)
                                .label(format!("导入所选（{} 个项目）", selected_count))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_import_standard_modal(cx);
                                })),
                        ),
                ),
        )
        .child(render_box_resize_grip(
            "import-standard",
            (560.0, 440.0),
            (420.0, 320.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

#[derive(Clone, Copy)]
enum ProbeContinueTarget {
    ReleaseUpdate,
    TestReleaseList,
}

/// 公共探测截断提示横幅（展示截断原因、已跳过候选数量与续探测按钮）
fn render_continue_probe_button(
    id: &'static str,
    skipped_incomplete_count: usize,
    busy: bool,
    target: ProbeContinueTarget,
    cx: &mut Context<ArbiterApp>,
) -> Button {
    Button::new(id)
                .secondary()
                .with_size(Size::XSmall)
                .flex_shrink_0()
                .disabled(busy)
                .icon(LucideIcon::RefreshCw)
                .label("继续探测更早版本")
        .tooltip(if skipped_incomplete_count > 0 {
            format!("已跳过 {skipped_incomplete_count} 个不完整或缺少本平台安装包的版本")
        } else {
            "继续查询更早的发布版本".to_string()
        })
        .on_click(cx.listener(move |this, _, _, cx| match target {
            ProbeContinueTarget::ReleaseUpdate => this.continue_probe_update_async(cx),
            ProbeContinueTarget::TestReleaseList => this.continue_probe_test_releases_async(cx),
        }))
}

fn render_manual_package_card(
    id_prefix: &'static str,
    title: &str,
    pkg_path: PathBuf,
    install_cmd: String,
    hint: String,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    let success_color = ui_tokens::semantic_success(theme);
    let open_dir = pkg_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| pkg_path.clone());
    let has_cmd = !install_cmd.trim().is_empty();
    let cmd_for_copy = install_cmd.clone();

    v_flex()
        .w_full()
        .min_w(px(0.))
        .p_2p5()
        .gap_1p5()
        .rounded_md()
        .bg(theme.primary.opacity(0.08))
        .border_1()
        .border_color(theme.primary.opacity(0.28))
        .child(
            h_flex()
                .w_full()
                .min_w(px(0.))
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
                                .flex_shrink_0()
                                .text_color(success_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .truncate()
                                .child(title.to_string()),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
                        .when(has_cmd, |el| {
                            el.child(
                                Button::new(SharedString::from(format!("{id_prefix}-copy-cmd")))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Copy)
                                    .label("复制安装命令")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_text_to_clipboard(
                                            cmd_for_copy.clone(),
                                            "安装命令",
                                            cx,
                                        );
                                    })),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("{id_prefix}-open-dir")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::FolderOpen)
                                .label("打开所在目录")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_path_in_os(&open_dir, cx);
                                })),
                        ),
                ),
        )
        .when(!hint.trim().is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
        .child(
            div()
                .w_full()
                .min_w(px(0.))
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(format!("安装包路径: {}", pkg_path.display())),
        )
        .when(has_cmd, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-cmd-scroll")))
                    .w_full()
                    .min_w(px(0.))
                    .overflow_x_scroll()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.foreground)
                    .whitespace_nowrap()
                    .child(install_cmd),
            )
        })
}

/// 将 ISO-8601 发布时间（`YYYY-MM-DDTHH:MM:SS[(.subsec)](Z|+HH:MM|-HH:MM)`）转换为紧凑北京时间（UTC+8）`YYYY-MM-DD HH:MM`，解析失败时原样回退
fn format_updater_published_at(raw: &str) -> String {
    fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
        let s = std::str::from_utf8(bytes).ok()?;
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u32>().ok()
    }

    let s = raw.trim();
    let b = s.as_bytes();
    if !s.is_ascii() || b.len() < 20 {
        return s.to_string();
    }
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return s.to_string();
    }

    let (Some(year_u), Some(month), Some(day), Some(hour), Some(min), Some(sec)) = (
        parse_ascii_u32(&b[0..4]),
        parse_ascii_u32(&b[5..7]),
        parse_ascii_u32(&b[8..10]),
        parse_ascii_u32(&b[11..13]),
        parse_ascii_u32(&b[14..16]),
        parse_ascii_u32(&b[17..19]),
    ) else {
        return s.to_string();
    };

    let year = year_u as i64;
    if !(1..=12).contains(&month) || hour > 23 || min > 59 || sec > 60 {
        return s.to_string();
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return s.to_string(),
    };
    if !(1..=max_day).contains(&day) {
        return s.to_string();
    }

    let mut idx = 19usize;
    if b.get(idx) == Some(&b'.') {
        idx += 1;
        let sub_start = idx;
        while idx < b.len() && b[idx].is_ascii_digit() {
            idx += 1;
        }
        if idx == sub_start {
            return s.to_string();
        }
    }

    let tz = &b[idx..];
    let offset_secs: i64 = if tz == b"Z" {
        0
    } else if tz.len() == 6 && (tz[0] == b'+' || tz[0] == b'-') && tz[3] == b':' {
        let (Some(tz_hh), Some(tz_mm)) =
            (parse_ascii_u32(&tz[1..3]), parse_ascii_u32(&tz[4..6]))
        else {
            return s.to_string();
        };
        if tz_hh > 23 || tz_mm > 59 {
            return s.to_string();
        }
        let sign = if tz[0] == b'+' { 1 } else { -1 };
        sign * ((tz_hh as i64) * 3600 + (tz_mm as i64) * 60)
    } else {
        return s.to_string();
    };

    let y_adj = if month <= 2 { year - 1 } else { year };
    let era_in = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe_in = (y_adj - era_in * 400) as u64;
    let m_u = month as u64;
    let d_u = day as u64;
    let doy_in = (153 * (if m_u > 2 { m_u - 3 } else { m_u + 9 }) + 2) / 5 + d_u - 1;
    let doe_in = yoe_in * 365 + yoe_in / 4 - yoe_in / 100 + doy_in;
    let days = era_in * 146_097 + (doe_in as i64) - 719_468;

    let utc_secs =
        days * 86_400 + (hour as i64) * 3600 + (min as i64) * 60 + (sec as i64) - offset_secs;
    let local = utc_secs + 8 * 3600;
    let local_days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let hh = secs / 3600;
    let mm = (secs % 3600) / 60;

    let z = local_days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm_cal = if mp < 10 { mp + 3 } else { mp - 9 };
    let out_year = if mm_cal <= 2 { y + 1 } else { y };
    format!("{out_year:04}-{mm_cal:02}-{dd:02} {hh:02}:{mm:02}")
}

/// 剥离工作流自动生成的首行重复大标题（1–3 级 ATX 标题且同时含 "Arbiter" 与 "发布说明"）及紧随空行
fn strip_redundant_release_notes_heading(body: &str) -> String {
    let mut offset = 0usize;
    let mut found_first_non_empty = false;
    let mut after_heading_offset = 0usize;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        if !found_first_non_empty {
            if trimmed.is_empty() {
                offset += line.len();
                continue;
            }
            found_first_non_empty = true;
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            let rest = &trimmed[hashes..];
            let is_heading =
                (1..=3).contains(&hashes) && rest.starts_with(|c: char| c.is_whitespace());
            if is_heading && rest.contains("Arbiter") && rest.contains("发布说明") {
                after_heading_offset = offset + line.len();
                continue;
            }
            return body.to_string();
        }
        if trimmed.is_empty() {
            after_heading_offset += line.len();
        } else {
            break;
        }
    }
    if !found_first_non_empty || after_heading_offset == 0 {
        return body.to_string();
    }
    let remainder = &body[after_heading_offset..];
    if remainder.trim().is_empty() {
        return body.to_string();
    }
    remainder.to_string()
}

/// 更新弹窗发布说明专用紧凑 Markdown 样式（仅作局部字段叠加，保持主题颜色与代码高亮跟随系统主题）
fn updater_release_notes_text_style() -> TextViewStyle {
    TextViewStyle::default()
        .paragraph_gap(rems(0.45))
        .heading_font_size(|level, _base| match level {
            1 => px(15.),
            2 => px(14.),
            3 => px(13.),
            _ => px(12.5),
        })
        .table({
            let mut s = StyleRefinement::default();
            s.overflow.x = Some(Overflow::Scroll);
            s
        })
        .table_head({
            let mut s = StyleRefinement::default();
            s.text.font_size = Some(px(11.5).into());
            s.text.white_space = Some(WhiteSpace::Nowrap);
            s
        })
        .table_cell({
            let mut s = StyleRefinement::default();
            s.text.font_size = Some(px(11.5).into());
            s.text.white_space = Some(WhiteSpace::Nowrap);
            s
        })
}

/// GitHub Release 更新检查与覆盖升级弹窗
pub(crate) fn render_updater_settings_content(
    app: &ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();

    let busy = app.updater_busy.is_some();
    let test_flavor = is_test_flavor();
    let active_channel = app.updater_config.channel;
    let mut summary_box = v_flex().w_full().min_w(px(0.)).flex_shrink_0().gap_1p5();

    if test_flavor {
        let tracked_slug = app
            .updater_config
            .tracked_test_slug
            .clone()
            .or_else(current_test_slug);
        let tracked_label = tracked_slug
            .as_deref()
            .unwrap_or("未指定")
            .to_string();
        let test_items = app
            .updater_test_releases
            .as_ref()
            .map(|r| r.items.clone())
            .unwrap_or_default();
        let test_loading = app.updater_test_releases_loading;
        let app_weak = cx.weak_entity();
        let tracked_for_menu = tracked_slug.clone();

        summary_box = summary_box.child(
            v_flex()
                .w_full()
                .min_w(px(0.))
                .gap_1p5()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_start()
                        .child(
                            Icon::new(LucideIcon::Info)
                                .size(px(13.))
                                .mt_0p5()
                                .flex_shrink_0()
                                .text_color(ui_tokens::semantic_info(&theme)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("当前为独立测试版，使用隔离数据目录 ~/.arbiter-test/，不覆盖正式版"),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.))
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("当前跟踪需求线"),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .justify_end()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("modal-updater-test-slug-picker")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .max_w(px(320.))
                                        .min_w(px(0.))
                                        .flex_shrink(1.0)
                                        .label(tracked_label.clone())
                                        .dropdown_caret(true)
                                        .tooltip(tracked_label.clone())
                                        .dropdown_menu(move |mut menu, _, _| {
                                            if test_loading && test_items.is_empty() {
                                                return menu.item(
                                                    PopupMenuItem::new("正在加载需求测试线...")
                                                        .disabled(true),
                                                );
                                            }
                                            if test_items.is_empty() {
                                                return menu.item(
                                                    PopupMenuItem::new("暂无可选需求测试线")
                                                        .disabled(true),
                                                );
                                            }
                                            for item in &test_items {
                                                let slug = item.slug.clone();
                                                let is_cur = tracked_for_menu.as_deref()
                                                    == Some(slug.as_str());
                                                let prefix = if is_cur { "✓ " } else { "" };
                                                let item_label = if !item.detail_hydrated {
                                                    format!(
                                                        "{prefix}{} ({} · 待探测)",
                                                        item.slug, item.latest_tag
                                                    )
                                                } else if item.matched_asset.is_none() {
                                                    format!(
                                                        "{prefix}{} ({} · 无当前平台包)",
                                                        item.slug, item.latest_tag
                                                    )
                                                } else {
                                                    format!(
                                                        "{prefix}{} ({})",
                                                        item.slug, item.latest_tag
                                                    )
                                                };
                                                let w = app_weak.clone();
                                                menu = menu.item(
                                                    PopupMenuItem::new(item_label)
                                                        .disabled(
                                                            item.detail_hydrated
                                                                && item.matched_asset.is_none(),
                                                        )
                                                        .on_click(move |_, _, cx| {
                                                            if let Some(ent) = w.upgrade() {
                                                                ent.update(cx, |this, cx| {
                                                                    this.switch_tracked_test_slug_async(
                                                                        slug.clone(),
                                                                        cx,
                                                                    );
                                                                });
                                                            }
                                                        }),
                                                );
                                            }
                                            menu
                                        }),
                                )
                                .child(
                                    Button::new("modal-updater-test-refresh")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .flex_shrink_0()
                                        .disabled(test_loading || busy)
                                        .icon(LucideIcon::RefreshCw)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_test_releases_async(cx);
                                        })),
                                ),
                        ),
                ),
        );

        if let Some(test_list) = &app.updater_test_releases
            && test_list.probe_truncated
        {
            summary_box = summary_box.child(render_continue_probe_button(
                "modal-updater-test-continue-probe",
                test_list.skipped_incomplete_count,
                busy || test_loading,
                ProbeContinueTarget::TestReleaseList,
                cx,
            ));
        }
    } else {
        summary_box = summary_box.child(
            v_flex()
                .w_full()
                .min_w(px(0.))
                .gap_1p5()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("发布通道"),
                        )
                        .child(
                            ui_tokens::segmented_bar(&theme)
                                .flex_shrink_0()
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
                                    let selected = active_channel == ReleaseChannel::Preview;
                                    div()
                                        .id("modal-updater-channel-preview")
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
                                                    ReleaseChannel::Preview,
                                                    cx,
                                                );
                                            }))
                                        })
                                        .when(busy && !selected, |el| el.opacity(0.5))
                                        .child("预览版")
                                }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("正式版与预览版共享 ~/.arbiter/ 数据目录，仅允许向前升级切换，禁止降级"),
                ),
        );
    }

    if let Some((is_error, message)) = &app.updater_inline_feedback {
        let color = if *is_error {
            ui_tokens::semantic_danger(&theme)
        } else {
            theme.primary
        };
        let background = if *is_error {
            ui_tokens::banner_danger_bg(&theme)
        } else {
            theme.primary.opacity(0.12)
        };
        summary_box = summary_box.child(
            h_flex()
                .w_full()
                .min_w(px(0.))
                .p_2()
                .gap_1p5()
                .items_start()
                .rounded_sm()
                .bg(background)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(color)
                        .child(message.clone()),
                )
                .child(
                    Button::new("updater-dismiss-feedback")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .tooltip("关闭提示")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_updater_feedback();
                            cx.notify();
                        })),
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
                .w_full()
                .min_w(px(0.))
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .bg(theme.primary.opacity(0.08))
                .border_1()
                .border_color(theme.primary.opacity(0.28))
                .child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.))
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
                                        .flex_shrink_0()
                                        .text_color(theme.primary),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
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
                        .w_full()
                        .min_w(px(0.))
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
                .w_full()
                .min_w(px(0.))
                .p_2()
                .gap_1p5()
                .items_start()
                .rounded_sm()
                .bg(theme.primary.opacity(0.12))
                .child(
                    Icon::new(LucideIcon::Clock)
                        .size(px(13.))
                        .mt_0p5()
                        .flex_shrink_0()
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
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
            if rel.probe_truncated && (rel.empty_repo_hint.is_some() || !rel.has_update) {
                summary_box = summary_box.child(render_continue_probe_button(
                    "modal-updater-continue-probe",
                    rel.skipped_incomplete_count,
                    busy,
                    ProbeContinueTarget::ReleaseUpdate,
                    cx,
                ));
            } else if rel.empty_repo_hint.is_none() {
                let is_ready_for_this = app.updater_installed_app.is_some()
                    && app.updater_ready_tag.as_deref() == Some(rel.latest_tag.as_str());
                let is_manual_ready = matches!(
                    &app.updater_install_outcome,
                    Some(InstallOutcome::ManualPackageReady { .. })
                );
                let ch_label = rel.channel.label();
                let (status_icon, status_line, status_color): (LucideIcon, String, Hsla) =
                    if is_ready_for_this && is_manual_ready {
                        (
                            LucideIcon::Download,
                            format!("{} {} 安装包已下载（待手工完成）", ch_label, rel.latest_tag),
                            ui_tokens::semantic_success(&theme),
                        )
                    } else if is_ready_for_this {
                        (
                            LucideIcon::CircleCheck,
                            format!(
                                "{} {} 已准备就绪（当前 v{}），重启后生效",
                                ch_label, rel.latest_tag, rel.current_version
                            ),
                            ui_tokens::semantic_success(&theme),
                        )
                    } else {
                        (
                            LucideIcon::Tag,
                            format!("可用版本 {}", rel.latest_tag),
                            theme.foreground,
                        )
                    };
                summary_box = summary_box.child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.))
                        .justify_between()
                        .items_start()
                        .gap_2()
                        .when(
                            is_ready_for_this
                                || (rel.has_update && rel.blocked_reason.is_none()
                                    && app.updater_inline_feedback.is_none()),
                            |el| el.child(h_flex()
                                .gap_1p5()
                                .child(
                                    Icon::new(status_icon)
                                        .size(px(14.))
                                        .mt_0p5()
                                        .flex_shrink_0()
                                        .text_color(status_color),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(status_color)
                                        .child(status_line),
                                ),
                            ),
                        )
                        .when(!rel.published_at.trim().is_empty(), |el| {
                            let raw_published_at = rel.published_at.clone();
                            let formatted_published_at =
                                format_updater_published_at(&raw_published_at);
                            el.child(
                                div()
                                    .id("modal-updater-published-at")
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(raw_published_at.clone()).build(window, cx)
                                    })
                                    .child(format!("发布于 {formatted_published_at}")),
                            )
                        }),
                );
                if rel.probe_truncated {
                    summary_box = summary_box.child(render_continue_probe_button(
                        "modal-updater-continue-probe",
                        rel.skipped_incomplete_count,
                        busy,
                        ProbeContinueTarget::ReleaseUpdate,
                        cx,
                    ));
                } else if rel.skipped_incomplete_count > 0 {
                    summary_box = summary_box.child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "已跳过 {} 个不完整或缺少本平台资产的候选版本",
                                rel.skipped_incomplete_count
                            )),
                    );
                }
                if let Some(asset) = &rel.matched_asset {
                    let mb = (asset.size as f64) / (1024.0 * 1024.0);
                    let asset_line = format!("安装包: {} ({:.2} MB)", asset.name, mb);
                    let asset_tooltip = asset_line.clone();
                    summary_box = summary_box.child(
                        div()
                            .id("modal-updater-matched-asset")
                            .w_full()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.primary)
                            .truncate()
                            .tooltip(move |window, cx| {
                                Tooltip::new(asset_tooltip.clone()).build(window, cx)
                            })
                            .child(asset_line),
                    );
                } else {
                    summary_box = summary_box.child(
                        h_flex()
                            .w_full()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(
                                Icon::new(LucideIcon::TriangleAlert)
                                    .size(px(13.))
                                    .flex_shrink_0()
                                    .text_color(ui_tokens::semantic_warning(&theme)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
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
        Some(Err(_)) | None => {
            fallback_msg = Some((false, "点击「检查更新」获取最新版本".to_string()));
        }
    }

    if let Some(InstallOutcome::ManualPackageReady {
        pkg_path,
        install_cmd,
        hint,
    }) = app.updater_install_outcome.clone()
    {
        summary_box = summary_box.child(render_manual_package_card(
            "modal-updater-manual",
            "已下载安装包（待手工完成）",
            pkg_path,
            install_cmd,
            hint,
            &theme,
            cx,
        ));
    }

    let content_area: AnyElement = if let Some(md_notes) = notes_body {
        let cleaned_notes = strip_redundant_release_notes_heading(&md_notes);
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .px_3()
            .py_2()
            .child(
                TextView::markdown("updater-release-notes", cleaned_notes)
                    .plugin(FrontmatterPlugin)
                    .text_size(px(12.5))
                    .style(updater_release_notes_text_style())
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
            .id("modal-updater-fallback-scroll")
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_y_scroll()
            .p_3()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .w_full()
                    .min_w(px(0.))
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

    let side_by_side_card: Option<AnyElement> = if !test_flavor {
        let expanded = app.updater_test_panel_expanded;
        let test_loading = app.updater_test_releases_loading;
        let test_list_max_h = 110.0;
        let mut card = v_flex()
            .w_full()
            .min_w(px(0.))
            .flex_shrink_0()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .w_full()
                    .min_w(px(0.))
                    .px_2p5()
                    .py_1p5()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .id("modal-updater-test-panel-toggle")
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_updater_test_panel(cx);
                            }))
                            .child(
                                Icon::new(if expanded {
                                    LucideIcon::ChevronDown
                                } else {
                                    LucideIcon::ChevronRight
                                })
                                .size(px(13.))
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child("安装需求测试版"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child("旁路安装独立 Arbiter Test（~/.arbiter-test/，不改写本体通道）"),
                            ),
                    )
                    .when(expanded, |el| {
                        el.child(
                            Button::new("modal-updater-test-list-refresh")
                                .ghost()
                                .with_size(Size::XSmall)
                                .flex_shrink_0()
                                .disabled(test_loading || busy)
                                .icon(LucideIcon::RefreshCw)
                                .label("刷新")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_test_releases_async(cx);
                                })),
                        )
                    }),
            );

        if expanded {
            let mut body = v_flex()
                .w_full()
                .min_w(px(0.))
                .px_2p5()
                .pb_2p5()
                .gap_1p5()
                .border_t_1()
                .border_color(theme.border)
                .pt_2();

            if test_loading {
                body = body.child(
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("正在加载需求测试版列表..."),
                );
            }
            if let Some(test_list) = &app.updater_test_releases {
                if test_list.probe_truncated {
                    body = body.child(render_continue_probe_button(
                        "modal-updater-sbs-continue-probe",
                        test_list.skipped_incomplete_count,
                        busy || test_loading,
                        ProbeContinueTarget::TestReleaseList,
                        cx,
                    ));
                }
                if test_list.items.is_empty() {
                    body = body.child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("暂无可用的需求测试版"),
                    );
                } else {
                    let mut list_box = v_flex()
                        .id("modal-updater-test-list-scroll")
                        .w_full()
                        .min_w(px(0.))
                        .gap_1()
                        .max_h(px(test_list_max_h))
                        .overflow_y_scroll();
                    for (idx, item) in test_list.items.iter().enumerate() {
                        let slug_for_install = item.slug.clone();
                        let can_sbs_install =
                            !busy && (item.matched_asset.is_some() || !item.detail_hydrated);
                        let install_label = if item.matched_asset.is_some() {
                            "下载安装"
                        } else if !item.detail_hydrated {
                            "探测并安装"
                        } else {
                            "无匹配包"
                        };
                        let meta_tooltip = if item.published_at.trim().is_empty() {
                            format!("{} ({})", item.slug, item.latest_tag)
                        } else {
                            format!(
                                "{} ({}) · {}",
                                item.slug,
                                item.latest_tag,
                                format_updater_published_at(&item.published_at)
                            )
                        };
                        list_box = list_box.child(
                            h_flex()
                                .w_full()
                                .min_w(px(0.))
                                .px_2()
                                .py_1()
                                .gap_2()
                                .justify_between()
                                .items_center()
                                .rounded_sm()
                                .bg(ui_tokens::card_surface_bg(&theme))
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            h_flex()
                                                .id(SharedString::from(format!(
                                                    "modal-updater-test-item-meta-{idx}"
                                                )))
                                                .flex_1()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .gap_1p5()
                                                .items_center()
                                                .tooltip(move |window, cx| {
                                                    Tooltip::new(meta_tooltip.clone())
                                                        .build(window, cx)
                                                })
                                                .child(
                                                    div()
                                                        .min_w(px(0.))
                                                        .flex_shrink(1.0)
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.foreground)
                                                        .truncate()
                                                        .child(item.slug.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .max_w(px(210.))
                                                        .min_w(px(0.))
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(theme.primary.opacity(0.1))
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .text_color(theme.primary)
                                                        .truncate()
                                                        .child(item.latest_tag.clone()),
                                                ),
                                        )
                                        .when(!item.published_at.trim().is_empty(), |el| {
                                            let raw_ts = item.published_at.clone();
                                            let formatted_ts = format_updater_published_at(&raw_ts);
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "modal-updater-test-item-ts-{idx}"
                                                    )))
                                                    .flex_shrink_0()
                                                    .whitespace_nowrap()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(raw_ts.clone())
                                                            .build(window, cx)
                                                    })
                                                    .child(formatted_ts),
                                            )
                                        })
                                        .when(
                                            !item.detail_hydrated
                                                && item.published_at.trim().is_empty(),
                                            |el| {
                                                el.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("待探测"),
                                                )
                                            },
                                        ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "modal-updater-test-install-{idx}"
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .flex_shrink_0()
                                    .disabled(!can_sbs_install)
                                    .icon(LucideIcon::Download)
                                    .label(install_label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.install_side_by_side_test_release_async(
                                            slug_for_install.clone(),
                                            cx,
                                        );
                                    })),
                                ),
                        );
                    }
                    body = body.child(list_box);
                }
            }
            if app.updater_side_by_side_app.is_some() {
                let sbs_tag = app
                    .updater_side_by_side_tag
                    .as_deref()
                    .unwrap_or("Arbiter Test");
                body = body.child(
                    h_flex()
                        .w_full()
                        .min_w(px(0.))
                        .p_2()
                        .gap_2()
                        .justify_between()
                        .items_center()
                        .rounded_sm()
                        .bg(theme.primary.opacity(0.08))
                        .border_1()
                        .border_color(theme.primary.opacity(0.28))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(LucideIcon::CircleCheck)
                                        .size(px(13.))
                                        .flex_shrink_0()
                                        .text_color(ui_tokens::semantic_success(&theme)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(format!("已旁路安装 {sbs_tag}")),
                                ),
                        )
                        .child(
                            Button::new("modal-updater-launch-sbs")
                                .primary()
                                .with_size(Size::XSmall)
                                .flex_shrink_0()
                                .icon(LucideIcon::Play)
                                .label("立即启动 Arbiter Test")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.launch_side_by_side_test_app_action(cx);
                                })),
                        ),
                );
            }
            if let Some((pkg_path, install_cmd, hint)) = app.updater_side_by_side_manual.clone() {
                body = body.child(render_manual_package_card(
                    "modal-updater-sbs-manual",
                    "已下载测试版安装包（待手工完成）",
                    pkg_path,
                    install_cmd,
                    hint,
                    &theme,
                    cx,
                ));
            }
            card = card.child(body);
        }
        Some(card.into_any_element())
    } else {
        None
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

    let footer_outcome = app.updater_install_outcome.clone();
    let footer_installed_app = app.updater_installed_app.clone();
    let footer_installed_replaced = app.updater_installed_replaced;

    let version_tooltip = format!(
        "当前版本: v{CURRENT_VERSION} · {}",
        current_actual_channel().label()
    );

    v_flex()
        .id("updater-settings-content")
        .size_full()
        .overflow_y_scroll()
        .p_5()
        .gap_3()
        .child(
            h_flex()
                .w_full()
                .min_w(px(0.))
                .justify_between()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("关于与更新 · {}", app_display_name())),
                        )
                        .child(
                            div()
                                .id("modal-updater-version-badge")
                                .min_w(px(0.))
                                .max_w_full()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .border_1()
                                .border_color(theme.border)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .tooltip(move |window, cx| {
                                    Tooltip::new(version_tooltip.clone()).build(window, cx)
                                })
                                .child(format!("v{CURRENT_VERSION}")),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_2()
                        .items_center()
                        .child(
                            h_flex()
                                .id("modal-updater-auto-check")
                                .flex_shrink_0()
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
                                        .whitespace_nowrap()
                                        .child("自动检查更新"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_auto_check_update(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .id("modal-updater-auto-download")
                                .flex_shrink_0()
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
                                        .whitespace_nowrap()
                                        .child("允许后台更新"),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_auto_download_update(cx);
                                })),
                        ),
                ),
        )
        .child(summary_box)
        .child(content_area)
        .when_some(side_by_side_card, |el, card| el.child(card))
        .child(
            h_flex()
                .w_full()
                .min_w(px(0.))
                .flex_shrink_0()
                .flex_wrap()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    h_flex()
                        .flex_shrink_0()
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
                                    })),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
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
                        .when(
                            matches!(
                                &footer_outcome,
                                Some(
                                    InstallOutcome::ReplacedReadyToRelaunch { .. }
                                        | InstallOutcome::WindowsRelaunchReady { .. }
                                )
                            ) || (footer_outcome.is_none()
                                && footer_installed_app.is_some()
                                && footer_installed_replaced),
                            |el| {
                                el.child(
                                    Button::new("modal-updater-relaunch")
                                        .primary()
                                        .with_size(Size::Small)
                                        .icon(LucideIcon::RefreshCw)
                                        .label("立即重启完成更新")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.relaunch_updated_app_action(cx);
                                        })),
                                )
                            },
                        )
                        .when_some(
                            match &footer_outcome {
                                Some(InstallOutcome::ManualPackageReady { pkg_path, .. }) => {
                                    Some(pkg_path.clone())
                                }
                                None if !footer_installed_replaced => footer_installed_app.clone(),
                                _ => None,
                            },
                            |el, inst_path| {
                                el.child(
                                    Button::new("modal-updater-open-pkg-dir")
                                        .primary()
                                        .with_size(Size::Small)
                                        .icon(LucideIcon::FolderOpen)
                                        .label("打开所在目录")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let dir = inst_path.parent().unwrap_or(&inst_path);
                                            this.open_path_in_os(dir, cx);
                                        })),
                                )
                            },
                        ),
                ),
        )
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
                                            let _ = this.import_native_session(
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
                        .child("CLI 会话管理"),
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
        let warn_cross_flavor = is_test_flavor()
            && !sid.trim().is_empty()
            && arbiter_plugin::supports_native_session_delete(pid);
        let mut text_col = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap_0p5()
            .child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(format!(
                        "确认永久删除 [{pid}] 会话「{del_title}」({short_del})？此操作不可撤销。"
                    )),
            );
        if warn_cross_flavor {
            text_col = text_col.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(danger)
                    .child("注意：将同步从底层原生 CLI 全局历史永久删除，正式版中的同一会话也会消失"),
            );
        }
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
                        .items_start()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(danger),
                        )
                        .child(text_col),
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
    let has_native_delete_target = targets.iter().any(|item| {
        item.session_id
            .as_deref()
            .is_some_and(|sid| !sid.trim().is_empty())
            && arbiter_plugin::supports_native_session_delete(&item.provider_id)
    });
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
        .child({
            let (note_text, note_color) = if is_test_flavor() {
                if has_native_delete_target {
                    (
                        "此操作将关闭关联的运行终端并移除本工作空间记录；测试版删除会同步从底层 CLI 全局历史中永久移除，正式版同一会话也会一并消失。",
                        danger,
                    )
                } else {
                    ("关闭终端并移除本工作空间记录", theme.muted_foreground)
                }
            } else {
                (
                    "此操作将关闭关联的运行终端，并从本工作空间及底层 CLI 历史中删除对应会话记录。",
                    theme.muted_foreground,
                )
            };
            div()
                .w_full()
                .min_w(px(0.))
                .text_xs()
                .text_color(note_color)
                .child(note_text)
        })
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

/// 目录级一键关闭打开中会话确认弹窗（design.md §4.17.2：状态分桶、Shell 提示与仅运行中防误关守卫）
fn render_rail_close_sessions_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let Some(pending) = app.pending_rail_close_sessions.as_ref() else {
        return div().into_any_element();
    };
    let finished_count = pending.items.iter().filter(|i| !i.running).count();
    let running_count = pending.items.len() - finished_count;
    let has_shell = pending.items.iter().any(|i| i.provider_id == "shell");
    let include_running = pending.include_running;
    let closable_count = if include_running {
        pending.items.len()
    } else {
        finished_count
    };
    let confirm_disabled = closable_count == 0;
    let only_running = finished_count == 0 && running_count > 0;
    let danger = ui_tokens::semantic_danger(&theme);
    let warning = tokens.warning.fg;
    let title_text = match &pending.scope {
        RailCloseSessionsScope::Workspace(_) => {
            format!("一键关闭「{}」打开中的会话？", pending.scope_label)
        }
        RailCloseSessionsScope::Project(_) => {
            format!("一键关闭「{}」项目下打开的会话？", pending.scope_label)
        }
    };

    let mut preview_box = v_flex()
        .p_3()
        .gap_1p5()
        .rounded_md()
        .bg(ui_tokens::card_surface_bg(&theme))
        .border_1()
        .border_color(theme.border);
    for item in pending
        .items
        .iter()
        .filter(|item| include_running || !item.running)
        .take(8)
    {
        let dot_color = if item.running {
            warning
        } else {
            theme.muted_foreground
        };
        preview_box = preview_box.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(dot_color),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(if item.running {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!("@{}", item.agent_name)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(format!("{} · {}", item.title, item.ws_name)),
                ),
        );
    }
    if closable_count > 8 {
        preview_box = preview_box.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("... 以及另外 {} 个", closable_count - 8)),
        );
    }
    if confirm_disabled {
        preview_box = preview_box.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无已执行完毕的会话，请勾选下方选项纳入执行中的会话"),
        );
    }

    v_flex()
        .id("modal-rail-close-sessions-card")
        .relative()
        .occlude()
        .w(px(520.))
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
                        .child(Icon::new(LucideIcon::X).size(px(16.)).text_color(danger))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(title_text),
                        ),
                )
                .child(
                    Button::new("modal-rail-close-x")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_rail_close_sessions = None;
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded_full()
                                .bg(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("已执行完毕 {finished_count}")),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded_full()
                                .bg(warning),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(warning)
                                .child(format!("正在执行中 {running_count}")),
                        ),
                ),
        )
        .child(preview_box)
        .when(running_count > 0, |el| {
            el.child(
                h_flex()
                    .id("modal-rail-close-include-running")
                    .gap_1p5()
                    .items_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(p) = this.pending_rail_close_sessions.as_mut() {
                            p.include_running = !p.include_running;
                        }
                        cx.notify();
                    }))
                    .child(render_modern_checkbox(include_running, &theme))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!("同时关闭正在执行中的会话 ({running_count})")),
                    ),
            )
        })
        .when(has_shell, |el| {
            el.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(warning)
                    .child("纯 Shell 终端关闭后无历史记录可恢复"),
            )
        })
        .when(include_running && running_count > 0, |el| {
            el.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(danger)
                    .child("将中断正在执行的终端，并将其绑定的「进行中 / 待审查」看板任务释放回「待办」"),
            )
        })
        .when(only_running && !include_running, |el| {
            el.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(danger)
                    .child("当前所有打开中的会话均在执行中，请勾选上方选项后确认关闭"),
            )
        })
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("modal-rail-close-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_rail_close_sessions = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-rail-close-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::X)
                        .disabled(confirm_disabled)
                        .label(format!("确认关闭 ({closable_count})"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_rail_close_sessions(window, cx);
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
            let md_id = SharedString::from(format!("{prefix}-md-preview"));
            TextView::markdown(md_id.clone(), preview_md)
                .plugin(FrontmatterPlugin)
                .plugin(crate::mermaid_plugin::MermaidPlugin::new_for_host(
                    theme.mode.is_dark(),
                    md_id,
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
                img(crate::image_cache::thumbnail_image_source(
                    path.clone(),
                    48,
                    48,
                ))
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

pub(crate) fn modal_primary_shortcut(event: &KeyDownEvent) -> bool {
    let key = &event.keystroke;
    #[cfg(target_os = "macos")]
    let primary = key.modifiers.platform && !key.modifiers.control;
    #[cfg(not(target_os = "macos"))]
    let primary = key.modifiers.control;
    primary && !key.modifiers.alt && !key.modifiers.shift && key.key == "enter"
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
    let is_continuing = app.continuing_discovery_id.is_some();
    let confirming_del_id = app.confirming_delete_discovery_id.clone();
    let confirming_clear_all = app.confirming_clear_discovery_history;
    let continuing_record = app.continuing_discovery_id.as_deref().and_then(|id| {
        history.iter().find(|record| record.id == id).cloned()
    });
    let continuing_online_agent = continuing_record.as_ref().and_then(|record| {
        let ws_id = target_ws_id?;
        app.discovery_online_terminal(ws_id, record)
            .map(|terminal| terminal.agent_name.clone())
    });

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
            let rid_resume = rec.id.clone();
            let rid_promote = rec.id.clone();
            let rid_del_ask = rec.id.clone();
            let rid_del_confirm = rec.id.clone();
            let is_selected = selected_id.as_deref() == Some(rec.id.as_str());
            let is_promoting = promoting_id.as_deref() == Some(rec.id.as_str());
            let is_confirming_del = confirming_del_id.as_deref() == Some(rec.id.as_str());
            let is_promoted =
                rec.promoted_change.is_some() || rec.status == "promoted";
            let is_ready = !is_promoted && rec.status == "ready";
            let online_terminal = target_ws_id.and_then(|ws_id| {
                app.discovery_online_terminal(ws_id, rec)
                    .map(|terminal| (ws_id, terminal.agent_name.clone()))
            });
            let has_online_terminal = online_terminal.is_some();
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
                    .when_some(online_terminal, |el, (ws_id, agent_name)| {
                        el.child(
                            Button::new(SharedString::from(format!("new-req-hist-focus-{hi}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("切回讨论")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_all_modals();
                                    this.focus_workspace_terminal(
                                        ws_id,
                                        &agent_name,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
                    .when(
                        !has_online_terminal && !is_promoted,
                        |el| {
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "new-req-hist-resume-{hi}"
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("续接讨论")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.resume_discovery_record(&rid_resume, window, cx);
                                })),
                            )
                        },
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
                                                this.schedule_new_req_draft_save(cx);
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
                .on_click(cx.listener(|this, _, _, cx| {
                    let target = this.new_req_modal_target.clone();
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
                            if app.show_new_req_modal && app.new_req_modal_target == target {
                                app.new_req_selected_spec_root = Some(picked);
                                app.schedule_new_req_draft_save(cx);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                })),
        );

    let continuation_bar = app.continuing_discovery_id.as_ref().map(|record_id| {
        let record_id = record_id.clone();
        let status = match (&continuing_record, &continuing_online_agent) {
            (None, _) => format!("续接孵化：{record_id} · 记录已移除"),
            (_, Some(agent)) => format!("续接孵化：{record_id} · 会话在线 · @{agent}"),
            _ => format!("续接孵化：{record_id} · 会话离线"),
        };
        let mut bar = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .px_2p5()
            .py_1p5()
            .gap_2()
            .items_center()
            .rounded_md()
            .bg(tokens.info.bg)
            .border_1()
            .border_color(tokens.info.border)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .text_color(tokens.info.fg)
                    .child(status),
            );
        if let (Some(ws_id), Some(agent_name)) =
            (target_ws_id, continuing_online_agent.clone())
        {
            bar = bar.child(
                Button::new("new-req-continuing-focus")
                    .secondary()
                    .with_size(Size::XSmall)
                    .label("切回讨论")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_all_modals();
                        this.focus_workspace_terminal(ws_id, &agent_name, window, cx);
                    })),
            );
        } else if continuing_record.as_ref().is_some_and(|record| {
            record.promoted_change.is_none() && record.status != "promoted"
        }) {
            bar = bar.child(
                Button::new("new-req-continuing-resume")
                    .secondary()
                    .with_size(Size::XSmall)
                    .label("续接讨论")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.resume_discovery_record(&record_id, window, cx);
                    })),
            );
        }
        bar.child(
            Button::new("new-req-continuing-new")
                .ghost()
                .with_size(Size::XSmall)
                .label("新建全新需求")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.detach_discovery_record(cx);
                })),
        )
    });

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
                                    "轻量变更",
                                    is_quick,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_quick_mode = FlowMode::Quick;
                                    this.schedule_new_req_draft_save(cx);
                                    cx.notify();
                                })),
                            )
                            .child(
                                ui_tokens::segmented_item(
                                    "new-req-flow-full",
                                    "完整规范",
                                    !is_quick,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_quick_mode = FlowMode::SpecDriven;
                                    this.schedule_new_req_draft_save(cx);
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
        .when_some(continuation_bar, |el, bar| el.child(bar))
        .child(render_rich_brief_editor(
            "new-req-modal",
            RichBriefTarget::Discovery,
            &app.board_discovery_input.clone(),
            &app.board_discovery_attachments.clone(),
            app.board_discovery_view_mode,
            &theme,
            cx,
        ))
        .when_some(
            render_shared_physical_repo_full_banner("new-req-shared-repo-notice", &tokens),
            |el, banner| el.child(banner),
        )
        .child(
            h_flex()
                .mt_auto()
                .flex_shrink_0()
                .justify_end()
                .items_center()
                .gap_2()
                .when(is_direct || !is_continuing, |el| {
                    el.when_some(target_ws_id, |el, ws_id| {
                        let sub_stage = if is_direct { "proposal" } else { "discovery" };
                        let choice = app.resolve_dispatch_session_for_ui(
                            ws_id,
                            StageSlot::Planning,
                            sub_stage,
                            Some(&app.board_discovery_session),
                        );
                        el.child(render_board_session_selector(
                            "modal-new-req-session",
                            Size::Small,
                            app,
                            ws_id,
                            StageSlot::Planning,
                            Some(&format!("planning:{sub_stage}")),
                            &choice,
                            |this, c, cx| {
                                this.board_discovery_session = c;
                                cx.notify();
                            },
                            cx,
                        ))
                    })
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
                .child(
                    Button::new("modal-new-req-submit")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Sparkles)
                        .label(if is_direct {
                            "创建提案"
                        } else if is_continuing {
                            "继续孵化"
                        } else {
                            "开始孵化"
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_new_requirement(window, cx);
                        })),
                ),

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
                                        "只读孵化",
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
                                        "直接建变更",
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

/// 两段式需求变更弹窗（站内修订 proposal.md，或外部已定稿需求只读评估确认后直达增量重算）
fn render_amend_requirement_modal(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
    let (w, h) = app.box_size("amend-req", 820.0, 560.0);
    let read_only = app.amend_modal_read_only;
    let external_recompute = app.amend_modal_external_recompute;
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
    let raw_pending = target_ws_id
        .and_then(|ws_id| app.hub.flow_get_overlay(ws_id).pending_amend_explore);
    let (matched_pending, unrelated_pending) = match raw_pending {
        Some(p)
            if same_amend_explore_context(&p, &app.amend_source_bug_ids, external_recompute) =>
        {
            (Some(p), None)
        }
        other => (None, other),
    };
    let has_pending = matched_pending.is_some();
    let matched_explore_running = target_ws_id
        .zip(matched_pending.as_ref())
        .is_some_and(|(ws_id, pending)| app.amend_explore_status(ws_id, pending).0);
    let unrelated_occupancy = target_ws_id
        .zip(unrelated_pending.as_ref())
        .map(|(ws_id, pending)| {
            let (running, ready, live) = app.amend_explore_status(ws_id, pending);
            let status_label = if ready {
                "已就绪，等待拍板"
            } else if running {
                "探索进行中"
            } else if live {
                "等待探索输出"
            } else {
                "会话已离线，等待恢复"
            };
            (
                format_amend_explore_source_label(pending),
                pending.agent_name.clone(),
                status_label.to_string(),
                pending.session_id.clone(),
            )
        });
    let external_summary_meta = if external_recompute {
        matched_pending.as_ref().map(|p| {
            let sync_label = match p.target_sync_source.as_deref() {
                Some("upstream_pull") => "同步来源：远端上游安全拉取".to_string(),
                Some("default_branch_sync") => "同步来源：远端默认分支同步".to_string(),
                Some("local_synced") => "同步来源：本地提案已对齐".to_string(),
                Some(other) if !other.trim().is_empty() => {
                    format!("同步来源：{}", other.trim())
                }
                _ => "同步来源：外部规范总仓".to_string(),
            };
            let sha_short = p
                .target_proposal_sha256
                .as_deref()
                .map(|s| s.get(..12).unwrap_or(s))
                .map(|s| format!("目标 SHA：{s}"))
                .unwrap_or_else(|| {
                    let base = p.proposal_sha256.get(..12).unwrap_or(&p.proposal_sha256);
                    format!("基线 SHA：{base}")
                });
            let summary_text = std::fs::read_to_string(&p.summary_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|s| {
                    if s.chars().count() > 3000 {
                        let truncated: String = s.chars().take(3000).collect();
                        format!("{truncated}\n…（预览已截断，确认重算时将自动注入完整评估摘要）")
                    } else {
                        s
                    }
                });
            (p.agent_name.clone(), sync_label, sha_short, summary_text)
        })
    } else {
        None
    };
    let linked_bug_ids = &app.amend_source_bug_ids;
    let bug_badge_label = (!linked_bug_ids.is_empty()).then(|| {
        let joined = linked_bug_ids
            .iter()
            .map(|id| format!("BUG-{id}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("关联缺陷 {joined}")
    });
    let online_explore_target = !external_recompute
        && !read_only
        && target_ws_id
            .is_some_and(|ws_id| app.is_amend_finalize_targeting_online_explore(ws_id));
    let unrelated_occupied = unrelated_occupancy.is_some();
    let finalize_in_flight = target_ws_id.is_some_and(|ws_id| app.is_amend_finalize_in_flight(ws_id));
    let external_recompute_blocked =
        matched_explore_running || unrelated_occupied || finalize_in_flight;
    let external_recompute_tip = if finalize_in_flight {
        "当前变更已有定稿 proposal.md 写入进行中，请等待完成后再确认重算".to_string()
    } else if matched_explore_running {
        "当前探索仍在运行，请等待探索完成后再确认重算".to_string()
    } else if let Some((source_label, agent_name, status_label, _)) = &unrelated_occupancy {
        format!(
            "当前探索槽位被「{source_label}」占用（负责会话 @{agent_name}，状态：{status_label}），请先处理该探索后再确认重算"
        )
    } else {
        String::new()
    };
    let direct_submit_blocked = if read_only {
        matched_explore_running || unrelated_occupied || finalize_in_flight
    } else {
        matched_explore_running || finalize_in_flight
    };
    let direct_submit_block_tip: Option<String> = if finalize_in_flight {
        Some("当前变更已有定稿 proposal.md 写入进行中，请等待完成后再提交".to_string())
    } else if read_only {
        if matched_explore_running {
            Some("当前探索会话正在运行，请等待探索完成或先放弃本轮探索后再重新开始探索".to_string())
        } else if let Some((source_label, agent_name, status_label, _)) = &unrelated_occupancy {
            Some(format!(
                "当前探索槽位被「{source_label}」占用（负责会话 @{agent_name}，状态：{status_label}），暂不能开始新的探索；可切换到「修订需求」直接更新文档"
            ))
        } else {
            None
        }
    } else if matched_explore_running {
        Some("当前探索会话正在运行，请等待其完成后再拍板更新".to_string())
    } else {
        None
    };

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
                            Icon::new(if external_recompute {
                                LucideIcon::Sparkles
                            } else {
                                LucideIcon::Pencil
                            })
                            .size(px(16.))
                            .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(if external_recompute {
                                    "确认外部评估并重算方案"
                                } else {
                                    "发起变更"
                                }),
                        )
                        .when_some(bug_badge_label, |el, lbl| {
                            el.child(
                                div()
                                    .id("modal-amend-bug-badge")
                                    .tooltip(|window, cx| {
                                        Tooltip::new("本次需求变更将精准回写关联缺陷状态")
                                            .build(window, cx)
                                    })
                                    .child(ui_tokens::status_pill(lbl, &tokens.warning)),
                            )
                        })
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
                            this.amend_source_bug_ids.clear();
                            this.amend_modal_external_recompute = false;
                            this.amend_modal_target = None;
                            this.clear_attachment_image_preview();
                            cx.notify();
                        })),
                ),
        )
        .child(
            v_flex()
                .flex_shrink_0()
                .gap_1p5()
                .when_some(
                    unrelated_occupancy.clone(),
                    |el, (source_label, agent_name, status_label, session_id)| {
                        let session_note = session_id
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| format!(" · 会话：{s}"))
                            .unwrap_or_default();
                        el.child(
                            h_flex()
                                .id("modal-amend-unrelated-occupancy-banner")
                                .px_2p5()
                                .py_1p5()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .rounded_md()
                                .border_1()
                                .border_color(tokens.warning.border)
                                .bg(tokens.warning.bg)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .gap_1p5()
                                        .items_start()
                                        .child(
                                            Icon::new(LucideIcon::TriangleAlert)
                                                .size(px(14.))
                                                .flex_shrink_0()
                                                .text_color(tokens.warning.fg),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .text_xs()
                                                .text_color(tokens.warning.fg)
                                                .child(format!(
                                                    "探索槽位被其它上下文占用：来源「{source_label}」 · 负责会话占位：@{agent_name}（{status_label}）{session_note}。当前上下文无法操作该探索，可切换至「修订需求」直接更新文档。"
                                                )),
                                        ),
                                )
                                .child(
                                    Button::new("modal-amend-switch-to-direct")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::FileCheck)
                                        .label("切换到「修订需求」")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.amend_modal_read_only = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                    },
                )
                .when(external_recompute, |el| {
                    el.child(
                        h_flex()
                            .px_2p5()
                            .py_1p5()
                            .gap_2()
                            .items_start()
                            .rounded_md()
                            .border_1()
                            .border_color(tokens.info.border)
                            .bg(tokens.info.bg)
                            .child(
                                Icon::new(LucideIcon::Info)
                                    .size(px(14.))
                                    .flex_shrink_0()
                                    .text_color(tokens.info.fg),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(tokens.info.fg)
                                    .child("外部规范总仓 proposal.md 已定稿，严禁修改外部总仓 proposal.md。确认后将把评估口径写入 decisions.md 并直接触发增量方案重算；下方输入区可用于可选补充技术决策说明或确认意见，若留空将直接采用评估摘要与决策口径。"),
                            ),
                    )
                    .when_some(
                        external_summary_meta,
                        |el, (agent_name, sync_label, sha_short, summary_text)| {
                            el.child(
                                v_flex()
                                    .p_2()
                                    .gap_1p5()
                                    .rounded_md()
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
                                                h_flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .flex_wrap()
                                                    .child(
                                                        Icon::new(LucideIcon::FileText)
                                                            .size(px(13.))
                                                            .text_color(theme.primary),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .child(format!(
                                                                "外部只读评估摘要 · @{agent_name}"
                                                            )),
                                                    )
                                                    .child(ui_tokens::status_pill(
                                                        sha_short,
                                                        &tokens.info,
                                                    ))
                                                    .child(ui_tokens::status_pill(
                                                        sync_label,
                                                        &tokens.warning,
                                                    )),
                                            )
                                            .when(matched_pending.is_some(), |el| {
                                                el.child(
                                                    Button::new("modal-amend-abandon-explore")
                                                        .ghost()
                                                        .with_size(Size::XSmall)
                                                        .label("放弃本轮探索")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.abandon_pending_amend_explore(
                                                                    window, cx,
                                                                );
                                                            },
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("modal-amend-external-summary-preview")
                                            .max_h(px(120.))
                                            .overflow_y_scroll()
                                            .px_2p5()
                                            .py_1p5()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(theme.border)
                                            .bg(theme.background)
                                            .text_xs()
                                            .text_color(if summary_text.is_some() {
                                                theme.foreground
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .child(summary_text.unwrap_or_else(|| {
                                                "暂无评估摘要文件正文，确认后将按当前评估记录与补充说明执行方案重算。".to_string()
                                            })),
                                    ),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.text_secondary)
                            .child("补充技术决策说明 / 确认意见（可选，留空直接采用评估摘要与决策口径）"),
                    )
                })
                .when(!external_recompute, |el| {
                    el.child(
                        ui_tokens::segmented_bar(&theme)
                            .child(
                                ui_tokens::segmented_item_with_icon(
                                    "amend-mode-two-phase",
                                    LucideIcon::Compass,
                                    "只读探索",
                                    read_only,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.amend_modal_read_only = true;
                                    cx.notify();
                                })),
                            )
                            .child(
                                ui_tokens::segmented_item_with_icon(
                                    "amend-mode-direct",
                                    LucideIcon::FileCheck,
                                    "修订需求",
                                    !read_only,
                                    &theme,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.amend_modal_read_only = false;
                                    cx.notify();
                                })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .child(if read_only {
                                "由选定会话分析需求对现有代码与任务的影响并保存探索摘要。"
                            } else {
                                "派发会话更新 proposal.md，并在看板记录需求版本。"
                            }),
                    )
                    .when(has_pending, |el| {
                        el.child(
                            Button::new("modal-amend-abandon-explore")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("放弃本轮探索")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.abandon_pending_amend_explore(window, cx);
                                })),
                        )
                    })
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
                    })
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
        .when_some(
            render_shared_physical_repo_full_banner("amend-req-shared-repo-notice", &tokens),
            |el, banner| el.child(banner),
        )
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
                        .when_some(target_ws_id, |el, ws_id| {
                            if external_recompute {
                                let choice = app.resolve_dispatch_session_for_ui(
                                    ws_id,
                                    StageSlot::Planning,
                                    "plan",
                                    None,
                                );
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("派发会话"),
                                )
                                .child(render_board_session_selector(
                                    "modal-amend-plan-session",
                                    Size::Small,
                                    app,
                                    ws_id,
                                    StageSlot::Planning,
                                    Some("planning:plan"),
                                    &choice,
                                    move |this, c, cx| {
                                        let selection = match c {
                                            BoardSessionChoice::Existing(agent_name) => {
                                                StageDispatchOverride::ExistingSession(agent_name)
                                            }
                                            BoardSessionChoice::NewSession {
                                                provider_id: Some(provider_id),
                                                model,
                                                effort,
                                            } => StageDispatchOverride::TempProvider {
                                                provider_id,
                                                model,
                                                effort,
                                            },
                                            _ => {
                                                this.clear_stage_dispatch_override(
                                                    ws_id,
                                                    StageSlot::Planning,
                                                    cx,
                                                );
                                                return;
                                            }
                                        };
                                        this.stage_dispatch_overrides
                                            .insert((ws_id, StageSlot::Planning.as_tag()), selection);
                                        cx.notify();
                                    },
                                    cx,
                                ))
                            } else {
                                let (sub_stage, selection) = if read_only {
                                    ("amend_explore", app.amend_explore_session_choice_for(ws_id))
                                } else {
                                    ("amend", app.amend_finalize_session_choice_for(ws_id))
                                };
                                let choice = app.resolve_dispatch_session_for_ui(
                                    ws_id,
                                    StageSlot::Planning,
                                    sub_stage,
                                    Some(&selection),
                                );
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("派发会话"),
                                )
                                .child(render_board_session_selector(
                                    "modal-amend-explore-session",
                                    Size::Small,
                                    app,
                                    ws_id,
                                    StageSlot::Planning,
                                    Some(&format!("planning:{sub_stage}")),
                                    &choice,
                                    |this, c, cx| {
                                        this.set_amend_explore_session_choice(c, cx);
                                    },
                                    cx,
                                ))
                            }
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
                                    this.amend_source_bug_ids.clear();
                                    this.amend_modal_external_recompute = false;
                                    this.amend_modal_target = None;
                                    cx.notify();
                                })),
                        )
                        .when(external_recompute, |el| {
                            el.child(
                                Button::new("modal-amend-switch-to-proposal")
                                    .secondary()
                                    .with_size(Size::Small)
                                    .icon(LucideIcon::Pencil)
                                    .label("仍需修订 proposal.md")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.amend_modal_external_recompute = false;
                                        this.amend_modal_read_only = false;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("modal-amend-external-recompute-submit")
                                    .primary()
                                    .with_size(Size::Small)
                                    .disabled(external_recompute_blocked)
                                    .when(external_recompute_blocked, |b| {
                                        b.tooltip(external_recompute_tip.clone())
                                    })
                                    .icon(LucideIcon::Sparkles)
                                    .label("确认并重算方案")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_external_drift_amend_recompute(window, cx);
                                    })),
                            )
                        })
                        .when(!external_recompute, |el| {
                            el.child(
                                Button::new("modal-amend-submit")
                                    .primary()
                                    .with_size(Size::Small)
                                    .disabled(direct_submit_blocked)
                                    .when(direct_submit_block_tip.is_some(), |b| {
                                        b.tooltip(
                                            direct_submit_block_tip.clone().unwrap_or_default(),
                                        )
                                    })
                                    .icon(if read_only { LucideIcon::Compass } else { LucideIcon::FileCheck })
                                    .label(if read_only {
                                        "开始探索"
                                    } else if has_pending {
                                        "拍板更新"
                                    } else {
                                        "更新文档"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_amend_requirement(window, cx);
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

/// 「新建任务」极简弹窗（任务标题 / 前置依赖 / 执行者，不含波次字段）
fn render_create_task_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let cur_assignee = app.create_task_assignee.clone();
    let online_agents: Vec<String> = app
        .active_workspace_id
        .map(|ws_id| {
            app.hub
                .workspace_terminals(ws_id)
                .into_iter()
                .filter(|t| t.is_alive() && t.provider_id != "shell")
                .map(|t| t.agent_name.clone())
                .collect()
        })
        .unwrap_or_default();
    let assignee_label = cur_assignee
        .as_deref()
        .map(|a| format!("@{a}"))
        .unwrap_or_else(|| "待认领".to_string());
    let app_weak = cx.weak_entity();

    v_flex()
        .id("modal-create-task-card")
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
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::Plus)
                                .size(px(16.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("新建任务"),
                        ),
                )
                .child(
                    Button::new("modal-create-task-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_create_task_modal(cx);
                        })),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("任务标题"),
                )
                .child(Input::new(&app.create_task_title_input)),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("前置依赖"),
                )
                .child(Input::new(&app.create_task_depends_input)),
        )
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("执行者"),
                )
                .child(
                    Button::new("create-task-assignee-picker")
                        .secondary()
                        .with_size(Size::Small)
                        .label(format!("{assignee_label} ▾"))
                        .dropdown_menu(move |mut menu, _, _| {
                            let w_none = app_weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new("待认领")
                                    .checked(cur_assignee.is_none())
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w_none.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.create_task_assignee = None;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            );
                            for name in &online_agents {
                                let nc = name.clone();
                                let w = app_weak.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("@{name}"))
                                        .checked(cur_assignee.as_deref() == Some(name.as_str()))
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.create_task_assignee = Some(nc.clone());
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
            h_flex()
                .pt_1()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("modal-create-task-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_create_task_modal(cx);
                        })),
                )
                .child(
                    Button::new("modal-create-task-submit")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Check)
                        .label("创建")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_create_task_modal(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// 「提 Bug」弹窗：复用富文本编辑器（粘贴截图 / 拖入文件），附件落在独立 `bug-<ts>/` 草稿目录
fn render_bug_modal(app: &mut ArbiterApp, cx: &mut Context<ArbiterApp>) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = ui_tokens::UiTokens::from_theme(&theme);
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
                                .child("提 Bug"),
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
        .when_some(
            render_shared_physical_repo_full_banner("bug-modal-shared-repo-notice", &tokens),
            |el, banner| el.child(banner),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .id("modal-bug-auto-triage")
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .tooltip(|window, cx| {
                            Tooltip::new(
                                "提报后立即触发 AI 归因，停留看板并通过顶部轻条展示运行状态",
                            )
                            .build(window, cx)
                        })
                        .child(render_modern_checkbox(
                            app.bug_modal_auto_triage,
                            &theme,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.foreground)
                                .whitespace_nowrap()
                                .child("提报后自动 AI 归因"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bug_modal_auto_triage = !this.bug_modal_auto_triage;
                            cx.notify();
                        })),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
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
                            .child("需求变更对比"),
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
    let can_safe_pull = drift.can_pull_upstream();
    let can_sync_default = drift.can_sync_default_branch();
    let dirty_worktree = remote_probe.as_ref().is_some_and(|p| p.dirty_worktree);
    let behind_count = remote_probe.as_ref().map(|p| p.behind_count).unwrap_or(0);
    let default_branch_ref = remote_probe
        .as_ref()
        .and_then(|p| p.default_branch_ref.clone());
    let default_commit = remote_probe.as_ref()
        .and_then(|p| p.default_branch_commit.as_deref())
        .and_then(|commit| commit.get(..12));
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
    let has_default_branch_drift = drift.has_default_branch_update();

    let overlay_drifted = app.active_workspace_id.is_some_and(|ws_id| {
        let ov = app.hub.flow_get_overlay(ws_id);
        arbiter_swarm::is_proposal_design_drifted(&ov) || ov.design_sync_in_progress
    });
    let is_drifted = overlay_drifted
        || drift.local_drifted
        || behind_count > 0
        || has_default_branch_drift
        || !drift.diff_unified.trim().is_empty();
    let primary_action =
        resolve_external_drift_primary_action(can_safe_pull, can_sync_default, is_drifted);
    let pending_explore = app
        .active_workspace_id
        .and_then(|ws_id| app.hub.flow_get_overlay(ws_id).pending_amend_explore);
    let explore_running = app
        .active_workspace_id
        .zip(pending_explore.as_ref())
        .is_some_and(|(ws_id, pending)| app.amend_explore_status(ws_id, pending).0);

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
            "远端上游分支 @{u} 存在未拉取新提交；点击下方「安全拉取更新」同步本地后即可查看完整行级 Diff。"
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
            let ref_lbl = match default_commit {
                Some(commit) => format!("{ref_lbl} @ {commit}"),
                None => ref_lbl.to_string(),
            };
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
                    "远端默认分支 {ref_lbl} 有 {default_behind} 个新提交更新了 proposal.md（工作树干净，可点击下方「同步并重算方案」）"
                )
            } else {
                format!(
                    "远端默认分支 {ref_lbl} 的 proposal.md 与本地存在差异（工作树干净，可点击下方「同步并重算方案」）"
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

    let weak = cx.weak_entity();
    let remote_preview = can_sync_default.then(|| drift.clone());
    let tools = Button::new("modal-drift-tools")
        .ghost()
        .with_size(Size::XSmall)
        .icon(LucideIcon::Ellipsis)
        .tooltip("需求对比工具")
        .dropdown_menu(move |mut menu, _, _| {
            if can_safe_pull {
                let weak = weak.clone();
                menu = menu.item(PopupMenuItem::new("安全拉取").on_click(move |_, _, cx| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(cx, |app, cx| app.safe_pull_external_spec_repo(cx));
                    }
                }));
            }
            if has_default_branch_drift {
                let weak = weak.clone();
                let remote_preview = remote_preview.clone();
                menu = menu.item(PopupMenuItem::new("用远端提案覆盖并增量同步")
                    .disabled(!can_sync_default)
                    .on_click(move |_, window, cx| {
                        if let Some(entity) = weak.upgrade()
                            && let Some(preview) = &remote_preview
                        {
                            entity.update(cx, |app, cx| {
                                app.sync_proposal_from_default_branch_and_recompute(preview, true, window, cx);
                            });
                        }
                    }));
            }
            if is_drifted {
                let goto_weak = weak.clone();
                let mark_weak = weak.clone();
                menu = menu
                    .item(PopupMenuItem::new("前往方案").on_click(move |_, _, cx| {
                        if let Some(entity) = goto_weak.upgrade() {
                            entity.update(cx, |app, cx| {
                                app.show_external_drift_diff_modal = false;
                                app.set_active_board_sub_view(crate::state::BoardSubView::Design);
                                app.switch_main_tab(crate::state::MainTab::Board, false, cx);
                            });
                        }
                    }))
                    .item(PopupMenuItem::new("标为已同步").on_click(move |_, _, cx| {
                        if let Some(entity) = mark_weak.upgrade() {
                            entity.update(cx, |app, cx| {
                                app.show_external_drift_diff_modal = false;
                                app.confirm_mark_design_synced(cx);
                            });
                        }
                    }));
            }
            let weak = weak.clone();
            menu.item(PopupMenuItem::new("增量同步").on_click(move |_, window, cx| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |app, cx| {
                        app.show_external_drift_diff_modal = false;
                        app.trigger_incremental_design_recompute(window, cx);
                    });
                }
            }))
        });

    let sync_preview = drift.clone();
    let primary_btn = match primary_action {
        ExternalDriftPrimaryAction::SafePull => Button::new("modal-drift-primary")
            .primary()
            .with_size(Size::Small)
            .icon(LucideIcon::ArrowDownToLine)
            .label("安全拉取更新")
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_external_drift_diff_modal = false;
                this.safe_pull_external_spec_repo(cx);
            })),
        ExternalDriftPrimaryAction::SyncDefaultAndRecompute => Button::new("modal-drift-primary")
            .primary()
            .with_size(Size::Small)
            .icon(LucideIcon::GitBranch)
            .label("同步并重算方案")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.show_external_drift_diff_modal = false;
                this.sync_proposal_from_default_branch_and_recompute(
                    &sync_preview,
                    true,
                    window,
                    cx,
                );
            })),
        ExternalDriftPrimaryAction::IncrementalRecompute => Button::new("modal-drift-primary")
            .primary()
            .with_size(Size::Small)
            .icon(LucideIcon::Sparkles)
            .label("直接增量重算方案")
            .on_click(cx.listener(|this, _, window, cx| {
                this.show_external_drift_diff_modal = false;
                this.trigger_incremental_design_recompute(window, cx);
            })),
        ExternalDriftPrimaryAction::Close => Button::new("modal-drift-primary")
            .primary()
            .with_size(Size::Small)
            .label("关闭")
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_external_drift_diff_modal = false;
                cx.notify();
            })),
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
                                .child("需求变更对比"),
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
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(tools)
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
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .when_some(app.active_workspace_id, |el, ws_id| {
                            let selection = app.amend_explore_session_choice_for(ws_id);
                            let choice = app.resolve_dispatch_session_for_ui(
                                ws_id,
                                StageSlot::Planning,
                                "amend_explore",
                                Some(&selection),
                            );
                            el.child(render_board_session_selector(
                                "modal-drift-explore-session",
                                Size::Small,
                                app,
                                ws_id,
                                StageSlot::Planning,
                                Some("planning:amend_explore"),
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
                        .when(primary_action != ExternalDriftPrimaryAction::Close, |el| {
                            el.child(
                                Button::new("modal-drift-close")
                                    .ghost()
                                    .with_size(Size::Small)
                                    .label("取消")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_external_drift_diff_modal = false;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child({
                            let probe_pending =
                                app.external_drift_probing || remote_probe.is_none();
                            Button::new("modal-drift-explore")
                                .secondary()
                                .with_size(Size::Small)
                                .disabled(explore_running || probe_pending)
                                .icon(LucideIcon::Compass)
                                .label(if probe_pending && !explore_running {
                                    "远端探测中…"
                                } else {
                                    "先只读评估影响"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_external_drift_explore(window, cx);
                                }))
                        })
                        .child(primary_btn),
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

/// 重写方案二次确认弹窗（提示并行覆盖风险并支持「增量重构」与「全部重规划」双策略）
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
    let tasks = app
        .active_workspace_id
        .map(|ws_id| app.active_flow_tasks(ws_id))
        .unwrap_or_default();
    let done_count = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let active_dev_count = tasks
        .iter()
        .filter(|t| matches!(t.status, SwarmTaskStatus::Doing | SwarmTaskStatus::Review))
        .count();
    let has_non_todo = done_count > 0 || active_dev_count > 0 || has_parallel_dev;
    let parallel_agent_note = app
        .active_board_apply_dispatch_state()
        .and_then(|d| d.target_agent.as_deref())
        .map(|a| format!("（@{a}）"))
        .unwrap_or_default();

    v_flex()
        .id("modal-full-regenerate-confirm-card")
        .relative()
        .occlude()
        .w(px(520.))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(if has_non_todo {
            tokens.warning.fg.opacity(0.55)
        } else {
            danger.opacity(0.45)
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
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(16.))
                                .text_color(if has_non_todo {
                                    tokens.warning.fg
                                } else {
                                    danger
                                }),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("重写方案"),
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
                        .child("全部重规划将覆写以下规划工件，并重置人工修改与任务状态："),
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
                        .child("• specs/（覆写协议增量规范）"),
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
        .when(has_non_todo, |el| {
            let risk_msg = if has_parallel_dev || active_dev_count > 0 {
                format!(
                    "并行覆盖风险：当前存在 {active_dev_count} 项进行中/待审查任务、{done_count} 项已完成任务{parallel_agent_note}。全量重写将覆盖或冲突在研进度，建议优先选择「增量重构」保留未受影响已完成任务。"
                )
            } else {
                format!(
                    "进度覆盖风险：当前已有 {done_count} 项已完成任务。全部重规划将清空已完成勾选状态，建议优先选择「增量重构」保留未受影响已完成任务。"
                )
            };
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
                            .child(risk_msg),
                    ),
            )
        })
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("增量重构：保留未受影响已完成任务；全部重规划：全量重置方案与任务清单。"),
        )
        .child(
            h_flex()
                .justify_end()
                .items_center()
                .gap_2()
                .child(
                    Button::new("modal-full-regen-cancel")
                        .ghost()
                        .with_size(Size::Small)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("modal-full-regen-incremental")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Sparkles)
                        .label("增量重构")
                        .tooltip("保留未受影响已完成任务，仅原地重构方案与未完成任务")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            this.dispatch_openspec_plan_bundle_with_mode(true, cx);
                        })),
                )
                .child(
                    Button::new("modal-full-regen-confirm")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::RotateCw)
                        .label("全部重规划")
                        .tooltip("全量重写方案、协议规范与任务清单")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_full_regenerate_confirm_modal = false;
                            this.dispatch_openspec_plan_bundle_with_mode(false, cx);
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
                                .child("清理 Worktree"),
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
                        .label("取消")
                        .tooltip("保留工作区与代码")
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
                            "清理中..."
                        } else {
                            "强制清理"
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
                                    true,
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
                            .child("恢复提案基线"),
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
                                .child("恢复提案基线"),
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
                        .label("还原需求版本")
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
