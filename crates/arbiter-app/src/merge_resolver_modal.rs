//! IDEA 两层分支冲突解决器与原生 AI 终端合并模态框

use arbiter_git::{
    ChunkKind, ChunkResolution, ConflictFileEntry, ConflictKind, ConflictSide, MergeChunk,
    MergeDirection, ThreeWayMergeModel,
};
use arbiter_swarm::StageSlot;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Editor;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::modals::{render_box_resize_grip, render_searchable_model_picker};
use crate::state::{
    ArbiterApp, BatchMergeQueueState, MergeResolverLayer, MergeResolverState, StageDispatchOverride,
    ThreeWayChunkOp, provider_supports_model_flag,
};
use crate::ui_tokens::{self, SemanticTone, UiTokens};

const DEFAULT_MODAL_SIZE: (f32, f32) = (1080.0, 740.0);
const MIN_MODAL_SIZE: (f32, f32) = (760.0, 520.0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidePaneKind {
    Left,
    Right,
}

/// 渲染两层冲突解决器模态框；未开启合并会话时返回 `None`，挂起时返回右下角恢复胶囊。
pub fn render_merge_resolver_modal(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let resolver = app.merge_resolver.clone()?;
    let batch_queue = app.batch_merge_queue.clone();
    let theme = cx.theme().clone();
    let tokens = UiTokens::from_theme(&theme);

    if app.merge_resolver_minimized {
        return Some(render_minimized_pill(app, &resolver, &theme, &tokens, cx));
    }

    let (w, h) = app.box_size("merge-resolver", DEFAULT_MODAL_SIZE.0, DEFAULT_MODAL_SIZE.1);
    let body = match &resolver.layer {
        MergeResolverLayer::FileList => render_file_list_layer(
            app,
            &resolver,
            batch_queue.as_ref(),
            window,
            &theme,
            &tokens,
            cx,
        ),
        MergeResolverLayer::ThreeWayEditor { rel_path } => {
            render_three_way_layer(app, &resolver, rel_path, &theme, &tokens, cx)
        }
    };

    let card = v_flex()
        .id("modal-merge-resolver-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .max_w(gpui::relative(0.96))
        .max_h(gpui::relative(0.94))
        .p_5()
        .gap_3()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(body)
        .child(render_box_resize_grip(
            "merge-resolver",
            DEFAULT_MODAL_SIZE,
            MIN_MODAL_SIZE,
            &theme,
            cx,
        ));

    Some(
        deferred(
            div()
                .id("merge-resolver-backdrop")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(tokens.modal_backdrop)
                .flex()
                .items_center()
                .justify_center()
                .child(card),
        )
        .with_priority(11)
        .into_any_element(),
    )
}

fn render_minimized_pill(
    app: &ArbiterApp,
    resolver: &MergeResolverState,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let (resolved_cnt, total_cnt, pending_review_cnt) = conflict_progress(&resolver.session.conflicts);
    let bottom_offset = if app.status_banner.is_some() { 76. } else { 16. };
    let tone = if pending_review_cnt > 0 {
        &tokens.warning
    } else {
        &tokens.info
    };

    deferred(
        h_flex()
            .id("merge-resolver-minimized-pill")
            .occlude()
            .absolute()
            .bottom(px(bottom_offset))
            .right_4()
            .px_3()
            .py_2()
            .gap_2p5()
            .items_center()
            .rounded(px(ui_tokens::RADIUS_XL))
            .bg(tokens.surface_overlay)
            .border_1()
            .border_color(tone.border)
            .shadow_lg()
            .cursor_pointer()
            .hover(|s| s.bg(tokens.row_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.restore_merge_resolver(cx);
            }))
            .child(
                div()
                    .w(px(22.))
                    .h(px(22.))
                    .rounded_md()
                    .bg(tone.bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(LucideIcon::GitMerge).size(px(13.)).text_color(tone.fg)),
            )
            .child(
                v_flex()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "冲突合并挂起中 · {}",
                                        resolver.session.repo_name
                                    )),
                            )
                            .when_some(app.batch_merge_queue.as_ref(), |el, queue| {
                                el.child(ui_tokens::status_pill(
                                    batch_queue_badge_label(queue),
                                    &tokens.purple,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if pending_review_cnt > 0 {
                                format!(
                                    "已解决 {resolved_cnt}/{total_cnt} · {pending_review_cnt} 个待人工复核（点击恢复）"
                                )
                            } else {
                                format!("已解决 {resolved_cnt}/{total_cnt}（点击恢复）")
                            }),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(theme.primary.opacity(0.14))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.primary)
                    .child("恢复"),
            ),
    )
    .with_priority(15)
    .into_any_element()
}

fn render_file_list_layer(
    app: &mut ArbiterApp,
    resolver: &MergeResolverState,
    batch_queue: Option<&BatchMergeQueueState>,
    window: &mut Window,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let session = &resolver.session;
    let busy = is_resolver_busy(resolver);
    let (resolved_cnt, total_cnt, pending_review_cnt) = conflict_progress(&session.conflicts);
    let unresolved_only_cnt = session.conflicts.iter().filter(|c| !c.resolved).count();
    let all_ready = session
        .conflicts
        .iter()
        .all(|c| c.resolved && !c.ai_written_pending_review);

    let (dir_label, dir_tone, finalize_label, base_finalize_tip, base_abort_tip) =
        match session.direction {
            MergeDirection::PullIntoCurrent => (
                "拉入当前",
                &tokens.info,
                "完成合并提交",
                "完成当前仓库合并提交并恢复正常分支状态",
                "中止当前合并（git merge --abort）并恢复合并前工作树",
            ),
            MergeDirection::PushToTarget => (
                "合入目标并推送 · 临时 Worktree",
                &tokens.purple,
                "完成提交并推送",
                "完成当前仓库合并提交并推送至目标远端分支，随后清理临时 Worktree",
                "中止合并并自动销毁临时 Detached Worktree，主工作区不受影响",
            ),
        };
    let (finalize_tip, abort_tip) = match batch_queue {
        Some(queue) if !queue.pending.is_empty() => {
            let remaining = queue.pending.len();
            (
                format!("{base_finalize_tip}；提交后将自动衔接执行剩余 {remaining} 仓批量队列"),
                format!("{base_abort_tip}；中止当前仓后将自动衔接执行剩余 {remaining} 仓批量队列"),
            )
        }
        Some(_) => (
            format!("{base_finalize_tip}；提交后将结束本次批量队列并汇报逐仓结果汇总"),
            format!("{base_abort_tip}；中止当前仓后将结束本次批量队列并汇报逐仓结果汇总"),
        ),
        None => (base_finalize_tip.to_string(), base_abort_tip.to_string()),
    };

    let available_ai_providers = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .collect::<Vec<_>>();
    let temp_provider_valid = resolver
        .temp_ai_provider_id
        .as_deref()
        .is_some_and(|pid| available_ai_providers.iter().any(|p| p.id == pid));
    let effective_provider = if temp_provider_valid {
        resolver
            .temp_ai_provider_id
            .as_deref()
            .and_then(|pid| available_ai_providers.iter().find(|p| p.id == pid).cloned())
    } else {
        None
    }
    .or_else(|| {
        app.resolve_stage_effective_provider_for_ui(
            app.active_workspace_id,
            StageSlot::Merge,
        )
    });
    let effective_pid = effective_provider
        .as_ref()
        .map(|p| p.id.clone())
        .unwrap_or_default();
    let supports_model = effective_provider
        .as_ref()
        .is_some_and(provider_supports_model_flag);
    let merge_route_model = if let Some(ws_id) = app.active_workspace_id {
        if let Some(StageDispatchOverride::TempProvider { model, .. }) =
            app.stage_dispatch_override(ws_id, StageSlot::Merge)
        {
            model.clone()
        } else {
            let ws_routes = app.hub.workspace_flow_config(ws_id).stage_agent_routes;
            ws_routes
                .as_ref()
                .map(|r| r.slot(StageSlot::Merge).model.clone())
                .unwrap_or_else(|| app.global_stage_routes.slot(StageSlot::Merge).model.clone())
        }
    } else {
        app.global_stage_routes.slot(StageSlot::Merge).model.clone()
    };
    let temp_agent_label = if temp_provider_valid {
        resolver
            .temp_ai_provider_id
            .as_deref()
            .and_then(|pid| available_ai_providers.iter().find(|p| p.id == pid))
            .map(|p| format!("临时 Agent：{} ▾", p.name))
            .unwrap_or_else(|| "临时 Agent：跟随 Merge 路由 ▾".to_string())
    } else if let Some(route_provider) = effective_provider.as_ref() {
        format!("临时 Agent：跟随 Merge 路由（{}） ▾", route_provider.name)
    } else {
        "临时 Agent：跟随 Merge 路由 ▾".to_string()
    };
    let picker_model = if temp_provider_valid {
        resolver.temp_ai_model.clone()
    } else {
        merge_route_model
    };
    let bind_provider_on_model = !temp_provider_valid;

    let temp_model_picker = render_searchable_model_picker(
        "merge-resolver-temp-model",
        &effective_pid,
        picker_model.as_deref(),
        supports_model,
        app,
        window,
        cx,
        {
            let effective_pid_for_cb = effective_pid.clone();
            move |app_mut, picked_model, cx| {
                if let Some(r) = app_mut.merge_resolver.as_mut() {
                    let has_model = picked_model.is_some();
                    r.temp_ai_model = picked_model;
                    if has_model
                        && bind_provider_on_model
                        && !effective_pid_for_cb.is_empty()
                    {
                        r.temp_ai_provider_id = Some(effective_pid_for_cb.clone());
                    }
                    cx.notify();
                }
            }
        },
    );

    let weak_temp_agent = cx.entity().downgrade();
    let providers_for_menu = available_ai_providers.clone();
    let cur_temp_pid = resolver
        .temp_ai_provider_id
        .clone()
        .filter(|pid| available_ai_providers.iter().any(|p| &p.id == pid));
    let temp_agent_btn = Button::new("merge-resolver-temp-agent")
        .ghost()
        .with_size(Size::XSmall)
        .label(temp_agent_label)
        .tooltip("仅本次冲突合并会话临时生效，关闭弹窗复位")
        .dropdown_menu(move |mut menu, _, _| {
            let w0 = weak_temp_agent.clone();
            menu = menu.item(
                PopupMenuItem::new("跟随 Merge 路由")
                    .checked(cur_temp_pid.is_none())
                    .on_click(move |_, _window, cx| {
                        if let Some(ent) = w0.upgrade() {
                            ent.update(cx, |app, cx| {
                                if let Some(r) = app.merge_resolver.as_mut() {
                                    r.temp_ai_provider_id = None;
                                    r.temp_ai_model = None;
                                    cx.notify();
                                }
                            });
                        }
                    }),
            );
            for p in &providers_for_menu {
                let pid = p.id.clone();
                let pname = p.name.clone();
                let checked = cur_temp_pid.as_deref() == Some(pid.as_str());
                let w_item = weak_temp_agent.clone();
                menu = menu.item(
                    PopupMenuItem::new(pname).checked(checked).on_click(
                        move |_, _window, cx| {
                            if let Some(ent) = w_item.upgrade() {
                                ent.update(cx, |app, cx| {
                                    if let Some(r) = app.merge_resolver.as_mut() {
                                        if r.temp_ai_provider_id.as_deref() != Some(pid.as_str()) {
                                            r.temp_ai_model = None;
                                        }
                                        r.temp_ai_provider_id = Some(pid.clone());
                                        cx.notify();
                                    }
                                });
                            }
                        },
                    ),
                );
            }
            menu
        });

    let header = h_flex()
        .flex_shrink_0()
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(Icon::new(LucideIcon::GitMerge).size(px(16.)).text_color(theme.primary))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("分支冲突解决器"),
                )
                .child(ui_tokens::status_pill(session.repo_name.clone(), &tokens.info))
                .when_some(batch_queue, |el, queue| {
                    el.child(ui_tokens::status_pill(
                        batch_queue_badge_label(queue),
                        &tokens.purple,
                    ))
                })
                .child(ui_tokens::status_pill(dir_label, dir_tone))
                .child(ui_tokens::status_pill(
                    format!("已解决 {resolved_cnt} / {total_cnt}"),
                    if all_ready {
                        &tokens.success
                    } else {
                        &tokens.danger
                    },
                ))
                .when(pending_review_cnt > 0, |el| {
                    el.child(ui_tokens::status_pill(
                        format!("{pending_review_cnt} 待人工复核"),
                        &tokens.warning,
                    ))
                }),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(temp_agent_btn)
                .child(temp_model_picker)
                .child(
                    Button::new("merge-resolver-minimize")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Terminal)
                        .label("挂起查看终端")
                        .tooltip(
                            "挂起解决器弹窗以便切回 Swarm 终端观察进度，可随时从右下角胶囊恢复",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.minimize_merge_resolver(cx);
                        })),
                ),
        );

    let branch_bar = h_flex()
        .flex_shrink_0()
        .px_3()
        .py_2()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .rounded_md()
        .bg(tokens.surface_elevated)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("左侧(当前业务):"),
                        )
                        .child(ui_tokens::status_pill(
                            session.left_branch.clone(),
                            &tokens.info,
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child("vs"),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("右侧(目标/来源):"),
                        )
                        .child(ui_tokens::status_pill(
                            session.right_branch.clone(),
                            &tokens.purple,
                        )),
                ),
        )
        .child({
            let dir_str = session.merge_work_dir.display().to_string();
            let dir_tip = dir_str.clone();
            div()
                .id("merge-work-dir-label")
                .max_w(px(340.))
                .text_xs()
                .font_family("Menlo")
                .text_color(theme.muted_foreground)
                .truncate()
                .tooltip(move |w, cx| Tooltip::new(format!("合并工作目录: {dir_tip}")).build(w, cx))
                .child(format!("工作目录: {dir_str}"))
        });

    let mut list_box = v_flex()
        .id("merge-resolver-file-list")
        .size_full()
        .overflow_y_scroll()
        .p_2()
        .gap_1p5();

    if session.conflicts.is_empty() {
        list_box = list_box.child(ui_tokens::empty_state_view(
            LucideIcon::CircleCheck,
            "当前工作树无未解决冲突文件",
            "可直接完成合并提交",
            theme,
        ));
    } else {
        for (idx, entry) in session.conflicts.iter().enumerate() {
            list_box = list_box.child(render_conflict_file_row(
                idx,
                entry,
                &session.left_branch,
                &session.right_branch,
                session.direction,
                busy,
                theme,
                tokens,
                cx,
            ));
        }
    }

    let mut footer_hint = if pending_review_cnt > 0 {
        format!("尚有 {pending_review_cnt} 个 AI 改写文件待人工复核并 git add")
    } else if !all_ready {
        format!("尚有 {unresolved_only_cnt} 个冲突文件未解决，解决后方可完成合并")
    } else {
        "所有冲突已解决并暂存，可安全完成合并".to_string()
    };
    if let Some(queue) = batch_queue {
        let remaining = queue.pending.len();
        if remaining > 0 {
            footer_hint.push_str(&format!("（提交或中止后自动衔接剩余 {remaining} 仓）"));
        } else {
            footer_hint.push_str("（最后一仓，完成后汇报批量汇总）");
        }
    }

    let footer = h_flex()
        .flex_shrink_0()
        .pt_1()
        .justify_between()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("merge-resolver-ai-all")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Sparkles)
                        .label("AI 全量合并")
                        .disabled(busy || unresolved_only_cnt == 0)
                        .tooltip("派发工作区 AI 终端协助处理剩余全部冲突文件（不自动 git add/commit）")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dispatch_ai_merge_action(None, window, cx);
                        })),
                )
                .child(
                    Button::new("merge-resolver-refresh")
                        .ghost()
                        .with_size(Size::Small)
                        .icon(LucideIcon::RefreshCw)
                        .label("刷新状态")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_merge_conflicts_action(cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(if all_ready {
                            tokens.success.fg
                        } else {
                            theme.muted_foreground
                        })
                        .child(footer_hint),
                )
                .child(
                    Button::new("merge-resolver-abort")
                        .danger()
                        .with_size(Size::Small)
                        .icon(LucideIcon::X)
                        .label("中止合并")
                        .disabled(busy)
                        .tooltip(abort_tip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.abort_merge_action(cx);
                        })),
                )
                .child(
                    Button::new("merge-resolver-finalize")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::GitCommitHorizontal)
                        .label(finalize_label)
                        .disabled(busy || !all_ready)
                        .tooltip(finalize_tip)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.finalize_merge_action(cx);
                        })),
                ),
        );

    v_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_2p5()
        .child(header)
        .child(branch_bar)
        .when_some(render_status_banners(resolver, true, theme, tokens, cx), |el, b| {
            el.child(b)
        })
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(list_box),
        )
        .child(footer)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_conflict_file_row(
    idx: usize,
    entry: &ConflictFileEntry,
    left_branch: &str,
    right_branch: &str,
    direction: MergeDirection,
    busy: bool,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let pending_ai_review = entry.ai_written_pending_review && !entry.resolved;
    let (status_label, status_tone) = if pending_ai_review {
        ("AI 已写入 · 待人工复核", &tokens.warning)
    } else if entry.resolved {
        ("已解决", &tokens.success)
    } else {
        ("未解决", &tokens.danger)
    };
    let (kind_label, kind_tone) = conflict_kind_meta(entry.kind, direction, tokens);

    let left_btn_label = format!("采用 {}", truncate_label(left_branch, 14));
    let right_btn_label = format!("采用 {}", truncate_label(right_branch, 14));
    let left_tip = format!("采用左侧分支（{left_branch}）版本并暂存");
    let right_tip = format!("采用右侧分支（{right_branch}）版本并暂存");

    let rel_for_open = entry.rel_path.clone();
    let rel_for_left = entry.rel_path.clone();
    let rel_for_right = entry.rel_path.clone();
    let rel_for_three_way = entry.rel_path.clone();
    let rel_for_ai = entry.rel_path.clone();
    let rel_for_ai_review = entry.rel_path.clone();
    let rel_for_ai_confirm = entry.rel_path.clone();
    let rel_path_tip = entry.rel_path.clone();
    let is_binary = entry.is_binary;

    let row_bg = if pending_ai_review {
        tokens.warning.bg
    } else if entry.resolved {
        theme.muted.opacity(0.28)
    } else {
        tokens.surface_elevated
    };
    let row_border = if pending_ai_review {
        tokens.warning.border
    } else {
        tokens.border_subtle
    };

    h_flex()
        .id(SharedString::from(format!("merge-file-row-{idx}")))
        .flex_shrink_0()
        .px_3()
        .py_2()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .rounded_md()
        .bg(row_bg)
        .border_1()
        .border_color(row_border)
        .hover(|s| s.bg(tokens.row_hover))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(220.))
                .items_center()
                .gap_2()
                .child(
                    Icon::new(LucideIcon::FileCode)
                        .size(px(14.))
                        .text_color(tokens.file_icon_color(&entry.rel_path)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("merge-file-path-{idx}")))
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .font_family("Menlo")
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .truncate()
                        .when(!is_binary && !busy, |el| {
                            el.cursor_pointer().on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_three_way_editor_action(
                                        rel_for_open.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        })
                        .tooltip(move |w, cx| Tooltip::new(rel_path_tip.clone()).build(w, cx))
                        .child(entry.rel_path.clone()),
                )
                .child(ui_tokens::status_pill(kind_label, kind_tone))
                .when(is_binary, |el| {
                    el.child(ui_tokens::status_pill("Binary", &tokens.warning))
                })
                .child(ui_tokens::status_pill(status_label, status_tone)),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .when(pending_ai_review, |el| {
                    el.when(!is_binary, |inner| {
                        inner.child(
                            Button::new(SharedString::from(format!("merge-file-{idx}-ai-review")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Columns2)
                                .label("三栏复核")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_three_way_editor_action(
                                        rel_for_ai_review.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("merge-file-{idx}-ai-confirm")))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("确认采用并 git add")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirm_ai_resolved_file_action(
                                    rel_for_ai_confirm.clone(),
                                    cx,
                                );
                            })),
                    )
                })
                .child(
                    Button::new(SharedString::from(format!("merge-file-{idx}-use-left")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(left_btn_label)
                        .disabled(busy)
                        .tooltip(left_tip)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.merge_resolve_use_side_action(
                                rel_for_left.clone(),
                                ConflictSide::Left,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("merge-file-{idx}-use-right")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(right_btn_label)
                        .disabled(busy)
                        .tooltip(right_tip)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.merge_resolve_use_side_action(
                                rel_for_right.clone(),
                                ConflictSide::Right,
                                cx,
                            );
                        })),
                )
                .when(!pending_ai_review, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("merge-file-{idx}-three-way")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Columns2)
                            .label("进入三栏")
                            .disabled(busy || is_binary)
                            .tooltip(if is_binary {
                                "二进制文件不支持三栏文本合并，请直接采用左侧或右侧"
                            } else {
                                "进入三栏可视化合并编辑器"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_three_way_editor_action(
                                    rel_for_three_way.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                })
                .child(
                    Button::new(SharedString::from(format!("merge-file-{idx}-ai-single")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("AI 合并")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_ai_merge_action(Some(rel_for_ai.clone()), window, cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_three_way_layer(
    app: &ArbiterApp,
    resolver: &MergeResolverState,
    rel_path: &str,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let busy = is_resolver_busy(resolver);
    let left_branch = resolver.session.left_branch.clone();
    let right_branch = resolver.session.right_branch.clone();
    let rel_for_ai = rel_path.to_string();

    let (total_conflicts, unresolved_conflicts, active_conflict_pos, non_conflict_pending) =
        if let Some(model) = resolver.three_way_model.as_ref() {
            let conflict_ids: Vec<usize> = model
                .chunks
                .iter()
                .filter(|c| c.kind == ChunkKind::Conflict)
                .map(|c| c.id)
                .collect();
            let unresolved = model.unresolved_conflict_indices().len();
            let pos = resolver
                .active_chunk_id
                .and_then(|aid| conflict_ids.iter().position(|&id| id == aid))
                .map(|idx| idx + 1)
                .unwrap_or(0);
            let non_conf = model
                .chunks
                .iter()
                .filter(|c| {
                    c.resolution == ChunkResolution::Unresolved
                        && matches!(
                            c.kind,
                            ChunkKind::LeftOnly | ChunkKind::RightOnly | ChunkKind::BothSame
                        )
                })
                .count();
            (conflict_ids.len(), unresolved, pos, non_conf)
        } else {
            (0, 0, 0, 0)
        };

    let header_row = h_flex()
        .flex_shrink_0()
        .justify_between()
        .items_center()
        .gap_2()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(
                    Button::new("merge-three-way-back")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowLeft)
                        .label("← 返回文件列表")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_three_way_to_list(cx);
                        })),
                )
                .child(
                    Icon::new(LucideIcon::FileCode)
                        .size(px(14.))
                        .text_color(tokens.file_icon_color(rel_path)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_sm()
                        .font_family("Menlo")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .truncate()
                        .child(rel_path.to_string()),
                )
                .when_some(app.batch_merge_queue.as_ref(), |el, queue| {
                    el.child(ui_tokens::status_pill(
                        batch_queue_badge_label(queue),
                        &tokens.purple,
                    ))
                })
                .child(ui_tokens::status_pill(
                    resolver.resolved_lang.clone(),
                    &tokens.info,
                ))
                .child(ui_tokens::status_pill(
                    if total_conflicts == 0 {
                        "无冲突块".to_string()
                    } else {
                        format!("未解冲突 {unresolved_conflicts} / {total_conflicts}")
                    },
                    if unresolved_conflicts == 0 {
                        &tokens.success
                    } else {
                        &tokens.danger
                    },
                )),
        )
        .child(
            Button::new("merge-three-way-minimize")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Terminal)
                .label("挂起查看终端")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.minimize_merge_resolver(cx);
                })),
        );

    let toolbar_row = h_flex()
        .flex_shrink_0()
        .px_2p5()
        .py_1p5()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .rounded_md()
        .bg(tokens.surface_elevated)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            h_flex()
                .items_center()
                .gap_1p5()
                .flex_wrap()
                .child(
                    Button::new("merge-three-way-apply-non-conflict")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Layers)
                        .label(if non_conflict_pending > 0 {
                            format!("应用全部无冲突变更 ({non_conflict_pending})")
                        } else {
                            "应用全部无冲突变更".to_string()
                        })
                        .disabled(busy || non_conflict_pending == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_non_conflicting_chunks_action(window, cx);
                        })),
                )
                .child(
                    Button::new("merge-three-way-prev-conflict")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ChevronLeft)
                        .label("上一处冲突")
                        .disabled(busy || total_conflicts == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.jump_three_way_conflict(false, window, cx);
                        })),
                )
                .child(ui_tokens::kbd_badge(
                    format!("{active_conflict_pos} / {total_conflicts}"),
                    theme,
                ))
                .child(
                    Button::new("merge-three-way-next-conflict")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ChevronRight)
                        .label("下一处冲突")
                        .disabled(busy || total_conflicts == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.jump_three_way_conflict(true, window, cx);
                        })),
                )
                .child(
                    Button::new("merge-three-way-toggle-base")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Eye)
                        .label(if resolver.show_base_pane {
                            "隐藏 Base 祖先"
                        } else {
                            "显示 Base 祖先"
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_three_way_base(cx);
                        })),
                )
                .child(
                    Button::new("merge-three-way-ai-file")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("AI 合并此文件")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_ai_merge_action(Some(rel_for_ai.clone()), window, cx);
                        })),
                ),
        )
        .child(
            Button::new("merge-three-way-save-stage")
                .primary()
                .with_size(Size::Small)
                .icon(LucideIcon::Save)
                .label("保存并标记已解决")
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.save_three_way_and_stage_action(window, cx);
                })),
        );

    let main_panes = if let Some(model) = resolver.three_way_model.as_ref() {
        h_flex()
            .flex_1()
            .min_h(px(0.))
            .gap_2()
            .overflow_hidden()
            .child(render_side_chunks_pane(
                SidePaneKind::Left,
                &left_branch,
                model,
                resolver.active_chunk_id,
                &app.merge_left_scroll,
                busy,
                theme,
                tokens,
                cx,
            ))
            .child(render_middle_editor_pane(
                app,
                unresolved_conflicts,
                theme,
                tokens,
            ))
            .child(render_side_chunks_pane(
                SidePaneKind::Right,
                &right_branch,
                model,
                resolver.active_chunk_id,
                &app.merge_right_scroll,
                busy,
                theme,
                tokens,
                cx,
            ))
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(ui_tokens::empty_state_view(
                LucideIcon::Columns2,
                "正在加载三路文件内容...",
                "",
                theme,
            ))
            .into_any_element()
    };

    v_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_2()
        .child(header_row)
        .child(toolbar_row)
        .when_some(render_status_banners(resolver, false, theme, tokens, cx), |el, b| {
            el.child(b)
        })
        .when(resolver.show_base_pane, |el| {
            el.child(render_base_pane(resolver, theme, tokens))
        })
        .child(main_panes)
        .into_any_element()
}

fn render_base_pane(
    resolver: &MergeResolverState,
    theme: &Theme,
    tokens: &UiTokens,
) -> AnyElement {
    let mut base_scroll = v_flex()
        .id("merge-three-way-base-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .p_2()
        .gap_1();

    if !resolver.has_common_base {
        base_scroll = base_scroll.child(
            div()
                .px_2()
                .py_2()
                .text_xs()
                .text_color(tokens.warning.fg)
                .child("无共同祖先 (AA 双端新增)：两侧各自独立新增该文件，下方左/右两栏已直接按文本差异对齐。"),
        );
    } else if let Some(model) = resolver.three_way_model.as_ref() {
        let mut line_no = 1usize;
        for chunk in &model.chunks {
            let is_active = resolver.active_chunk_id == Some(chunk.id);
            let show_chunk = chunk.kind != ChunkKind::Unchanged || is_active;
            if show_chunk {
                let (bg, border) = if is_active {
                    (tokens.warning.bg, tokens.warning.border)
                } else {
                    (tokens.surface_elevated, tokens.border_subtle)
                };
                let mut block = v_flex()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(bg)
                    .border_1()
                    .border_color(border);
                if chunk.base_lines.is_empty() {
                    block = block.child(
                        div()
                            .text_xs()
                            .font_family("Menlo")
                            .text_color(theme.muted_foreground)
                            .child(format!("[块 #{}] (Base 中无此段，属于新增区间)", chunk.id + 1)),
                    );
                } else {
                    for (offset, line) in chunk.base_lines.iter().enumerate() {
                        block = block.child(render_code_line(line_no + offset, line, theme));
                    }
                }
                base_scroll = base_scroll.child(block);
            }
            line_no += chunk.base_lines.len();
        }
    }

    v_flex()
        .flex_shrink_0()
        .h(px(136.))
        .overflow_hidden()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1()
                .justify_between()
                .items_center()
                .bg(tokens.surface_elevated)
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Base 共同祖先参照"),
                        )
                        .when(!resolver.has_common_base, |el| {
                            el.child(ui_tokens::status_pill("无共同祖先", &tokens.warning))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("仅展示差异关联祖先片段"),
                ),
        )
        .child(base_scroll)
        .into_any_element()
}

fn render_middle_editor_pane(
    app: &ArbiterApp,
    unresolved_conflicts: usize,
    theme: &Theme,
    tokens: &UiTokens,
) -> AnyElement {
    v_flex()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .justify_between()
                .items_center()
                .gap_1p5()
                .bg(tokens.surface_elevated)
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(ui_tokens::status_pill("合并结果", &tokens.success))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("可自由编辑"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if unresolved_conflicts == 0 {
                            tokens.success.fg
                        } else {
                            tokens.warning.fg
                        })
                        .child(if unresolved_conflicts == 0 {
                            "可直接精修后保存"
                        } else {
                            "保存时校验无冲突标记"
                        }),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .p_1()
                .child(Editor::new(&app.merge_result_editor).h(gpui::relative(1.0))),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_side_chunks_pane(
    side: SidePaneKind,
    branch_name: &str,
    model: &ThreeWayMergeModel,
    active_chunk_id: Option<usize>,
    scroll_handle: &ScrollHandle,
    busy: bool,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let (pane_prefix, branch_tone, scroll_id, id_prefix) = match side {
        SidePaneKind::Left => (
            "左侧",
            &tokens.info,
            "merge-three-way-left-scroll",
            "left",
        ),
        SidePaneKind::Right => (
            "右侧",
            &tokens.purple,
            "merge-three-way-right-scroll",
            "right",
        ),
    };

    let mut scroll = v_flex()
        .id(scroll_id)
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .p_1p5()
        .gap_1();

    let mut line_no = 1usize;
    for chunk in &model.chunks {
        let lines = match side {
            SidePaneKind::Left => &chunk.left_lines,
            SidePaneKind::Right => &chunk.right_lines,
        };
        scroll = scroll.child(render_chunk_block(
            side,
            id_prefix,
            branch_name,
            chunk,
            lines,
            line_no,
            active_chunk_id == Some(chunk.id),
            busy,
            theme,
            tokens,
            cx,
        ));
        line_no += lines.len();
    }

    let branch_tip = format!("{pane_prefix}分支: {branch_name}");
    v_flex()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_shrink_0()
                .px_2p5()
                .py_1p5()
                .justify_between()
                .items_center()
                .gap_1p5()
                .bg(tokens.surface_elevated)
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_1p5()
                        .child(ui_tokens::status_pill(pane_prefix, branch_tone))
                        .child(
                            div()
                                .id(SharedString::from(format!("merge-pane-{id_prefix}-branch")))
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .truncate()
                                .tooltip(move |w, cx| Tooltip::new(branch_tip.clone()).build(w, cx))
                                .child(branch_name.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("只读"),
                ),
        )
        .child(scroll)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_chunk_block(
    side: SidePaneKind,
    id_prefix: &str,
    branch_name: &str,
    chunk: &MergeChunk,
    lines: &[String],
    start_line_no: usize,
    is_active: bool,
    busy: bool,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let is_diff = chunk.kind != ChunkKind::Unchanged;
    let is_conflict = chunk.kind == ChunkKind::Conflict;
    let is_resolved = chunk.resolution != ChunkResolution::Unresolved;

    let (bg, border) = if is_conflict && !is_resolved {
        if is_active {
            (tokens.danger.bg, theme.primary)
        } else {
            (tokens.danger.bg, tokens.danger.border)
        }
    } else if is_conflict && is_resolved {
        if is_active {
            (tokens.success.bg, theme.primary)
        } else {
            (tokens.success.bg, tokens.success.border)
        }
    } else if is_diff {
        let side_bg = match side {
            SidePaneKind::Left => tokens.info.bg,
            SidePaneKind::Right => tokens.purple.bg,
        };
        let side_border = match side {
            SidePaneKind::Left => tokens.info.border,
            SidePaneKind::Right => tokens.purple.border,
        };
        if is_resolved {
            (theme.muted.opacity(0.25), tokens.border_subtle)
        } else {
            (side_bg, side_border)
        }
    } else {
        (theme.transparent, theme.transparent)
    };

    let can_operate = match (side, chunk.kind) {
        (_, ChunkKind::Conflict | ChunkKind::BothSame) => true,
        (SidePaneKind::Left, ChunkKind::LeftOnly) => true,
        (SidePaneKind::Right, ChunkKind::RightOnly) => true,
        _ => false,
    };

    let mut box_el = v_flex()
        .flex_shrink_0()
        .rounded_sm()
        .bg(bg)
        .when(is_diff, |el| el.border_1().border_color(border))
        .px_1p5()
        .py_1();

    if is_diff {
        let chunk_id = chunk.id;
        let kind_tag = chunk_badge_label(chunk.kind, chunk.resolution);
        let badge_tone = if is_conflict && !is_resolved {
            &tokens.danger
        } else if is_resolved {
            &tokens.success
        } else {
            &tokens.warning
        };
        let (accept_label, accept_op, accept_tip, ignore_op, both_label, both_op, both_tip) =
            match side {
                SidePaneKind::Left => (
                    ">>",
                    ThreeWayChunkOp::AcceptLeft,
                    format!("采纳左侧（{branch_name}）此区块"),
                    ThreeWayChunkOp::IgnoreLeft,
                    "左+右",
                    ThreeWayChunkOp::AcceptBothLeftFirst,
                    "保留双侧内容（左侧在前，右侧在后）",
                ),
                SidePaneKind::Right => (
                    "<<",
                    ThreeWayChunkOp::AcceptRight,
                    format!("采纳右侧（{branch_name}）此区块"),
                    ThreeWayChunkOp::IgnoreRight,
                    "右+左",
                    ThreeWayChunkOp::AcceptBothRightFirst,
                    "保留双侧内容（右侧在前，左侧在后）",
                ),
            };

        box_el = box_el.child(
            h_flex()
                .pb_1()
                .justify_between()
                .items_center()
                .gap_1()
                .child(ui_tokens::status_pill(kind_tag, badge_tone))
                .when(can_operate, |el| {
                    el.child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "merge-chunk-{id_prefix}-{chunk_id}-accept"
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .label(accept_label)
                                .disabled(busy)
                                .tooltip(accept_tip)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.three_way_chunk_action(chunk_id, accept_op, window, cx);
                                })),
                            )
                            .when(is_conflict, |inner| {
                                inner.child(
                                    Button::new(SharedString::from(format!(
                                        "merge-chunk-{id_prefix}-{chunk_id}-both"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label(both_label)
                                    .disabled(busy)
                                    .tooltip(both_tip)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.three_way_chunk_action(chunk_id, both_op, window, cx);
                                    })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "merge-chunk-{id_prefix}-{chunk_id}-ignore"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("×")
                                .disabled(busy)
                                .tooltip("忽略此侧该区块变更")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.three_way_chunk_action(chunk_id, ignore_op, window, cx);
                                })),
                            ),
                    )
                }),
        );
    }

    if lines.is_empty() {
        if is_diff {
            box_el = box_el.child(
                div()
                    .px_1()
                    .text_xs()
                    .font_family("Menlo")
                    .text_color(theme.muted_foreground)
                    .child("(此侧该区块为空)"),
            );
        }
    } else {
        for (offset, line) in lines.iter().enumerate() {
            box_el = box_el.child(render_code_line(start_line_no + offset, line, theme));
        }
    }

    box_el.into_any_element()
}

fn render_code_line(line_no: usize, text: &str, theme: &Theme) -> AnyElement {
    h_flex()
        .w_full()
        .items_start()
        .gap_2()
        .child(
            div()
                .w(px(34.))
                .flex_shrink_0()
                .text_right()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground.opacity(0.65))
                .child(format!("{line_no}")),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.foreground)
                .child(if text.is_empty() {
                    " ".to_string()
                } else {
                    text.to_string()
                }),
        )
        .into_any_element()
}

fn render_status_banners(
    resolver: &MergeResolverState,
    in_file_list: bool,
    theme: &Theme,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let busy_text = resolver
        .busy_label
        .as_deref()
        .or(resolver.loading_file.then_some("正在读取三路文件内容..."));
    if resolver.error.is_none() && busy_text.is_none() && !resolver.ai_dispatched {
        return None;
    }

    let mut stack = v_flex().flex_shrink_0().gap_1p5();

    if let Some(err) = &resolver.error {
        stack = stack.child(
            h_flex()
                .px_3()
                .py_2()
                .gap_2()
                .items_start()
                .rounded_md()
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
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
                        .child(err.clone()),
                ),
        );
    }

    if let Some(busy_msg) = busy_text {
        stack = stack.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded_md()
                .bg(tokens.info.bg)
                .border_1()
                .border_color(tokens.info.border)
                .child(
                    Icon::new(LucideIcon::RefreshCw)
                        .size(px(13.))
                        .text_color(tokens.info.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(tokens.info.fg)
                        .child(busy_msg.to_string()),
                ),
        );
    }

    if resolver.ai_dispatched {
        let agent = resolver
            .ai_target_agent
            .as_deref()
            .unwrap_or("AI 终端");
        let work_dir = resolver.session.merge_work_dir.display();
        stack = stack.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .justify_between()
                .rounded_md()
                .bg(tokens.purple.bg)
                .border_1()
                .border_color(tokens.purple.border)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(LucideIcon::Sparkles)
                                .size(px(13.))
                                .text_color(tokens.purple.fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!(
                                    "已派发 @{agent} 改写 `{work_dir}` 中的冲突文件；AI 不会执行 git add/commit，写盘完成后请人工复核确认。"
                                )),
                        ),
                )
                .when(in_file_list, |el| {
                    el.child(
                        Button::new("merge-resolver-ai-banner-minimize")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Terminal)
                            .label("切去终端查看")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.minimize_merge_resolver(cx);
                            })),
                    )
                }),
        );
    }

    Some(stack.into_any_element())
}

fn batch_queue_badge_label(queue: &BatchMergeQueueState) -> String {
    format!(
        "批量队列 {}/{} · 剩余 {} 仓",
        queue.current_index,
        queue.total,
        queue.pending.len()
    )
}

fn is_resolver_busy(resolver: &MergeResolverState) -> bool {
    resolver.busy_label.is_some() || resolver.loading_file
}

fn conflict_progress(conflicts: &[ConflictFileEntry]) -> (usize, usize, usize) {
    let total = conflicts.len();
    let resolved = conflicts
        .iter()
        .filter(|c| c.resolved && !c.ai_written_pending_review)
        .count();
    let pending_review = conflicts
        .iter()
        .filter(|c| c.ai_written_pending_review && !c.resolved)
        .count();
    (resolved, total, pending_review)
}

fn conflict_kind_meta(
    kind: ConflictKind,
    direction: MergeDirection,
    tokens: &UiTokens,
) -> (&'static str, &SemanticTone) {
    let reversed = direction == MergeDirection::PushToTarget;
    match kind {
        ConflictKind::BothModified => ("UU · 双方修改", &tokens.danger),
        ConflictKind::BothAdded => ("AA · 双端新增", &tokens.warning),
        ConflictKind::DeletedByUs => (
            if reversed {
                "DU · 右侧已删"
            } else {
                "DU · 左侧已删"
            },
            &tokens.warning,
        ),
        ConflictKind::DeletedByThem => (
            if reversed {
                "UD · 左侧已删"
            } else {
                "UD · 右侧已删"
            },
            &tokens.warning,
        ),
        ConflictKind::AddedByUs => (
            if reversed {
                "AU · 右侧新增"
            } else {
                "AU · 左侧新增"
            },
            if reversed { &tokens.purple } else { &tokens.info },
        ),
        ConflictKind::AddedByThem => (
            if reversed {
                "UA · 左侧新增"
            } else {
                "UA · 右侧新增"
            },
            if reversed { &tokens.info } else { &tokens.purple },
        ),
        ConflictKind::BothDeleted => ("DD · 双方删除", &tokens.danger),
    }
}

fn chunk_badge_label(kind: ChunkKind, resolution: ChunkResolution) -> &'static str {
    match resolution {
        ChunkResolution::AppliedLeft => "已采纳左侧",
        ChunkResolution::AppliedRight => "已采纳右侧",
        ChunkResolution::AppliedBoth => match kind {
            ChunkKind::BothSame => "已采纳相同变更",
            _ => "已保留双侧",
        },
        ChunkResolution::Ignored => "已忽略",
        ChunkResolution::CustomEdited => "已手工编辑",
        ChunkResolution::Unresolved => match kind {
            ChunkKind::Conflict => "冲突",
            ChunkKind::LeftOnly => "仅左侧修改",
            ChunkKind::RightOnly => "仅右侧修改",
            ChunkKind::BothSame => "双侧相同修改",
            ChunkKind::Unchanged => "未变更",
        },
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}
