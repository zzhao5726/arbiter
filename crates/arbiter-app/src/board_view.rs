use std::fs;
use std::path::PathBuf;

use arbiter_plugin::{
    OpenSpecArtifactFileMeta, OpenSpecArtifactItem, OpenSpecArtifactStatus,
    OpenSpecWorkspaceSnapshot, detect_native_default_model, parse_proposal_version_header,
};
use arbiter_swarm::{
    FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowTask, ManagedTerminal,
    RepoScopeSuggestionKind, RepoScopeSuggestionStatus, StageFlowKind, StageSessionPolicy,
    StageSlot, SwarmTaskStatus, WorkspaceFlowConfig, is_proposal_design_drifted, is_task_blocked,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, BoardSessionChoice, BoardSubView, BugPendingAction, CodeSubMode, DeliverScope, MainTab,
    NewRequirementMode, StageDispatchOverride, has_remaining_paused_suggestions,
    provider_supports_model_flag, visible_repo_scope_suggestions,
};
use crate::ui_tokens;

/// 全宽 SpecFlow 编排与四列任务看板主视图
pub fn render_board_view(
    app: &mut ArbiterApp,
    _window: &mut Window,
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

    let cfg = app.hub.workspace_flow_config(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let terminals = app.hub.workspace_terminals(ws_id);
    let snap = app
        .openspec_snapshot
        .as_ref()
        .filter(|_| app.openspec_snapshot_ws_id == Some(ws_id))
        .cloned();

    let mut root = v_flex()
        .flex_1()
        .h_full()
        .overflow_hidden()
        .bg(theme.background);

    root = root.child(render_board_top_bar(
        app,
        ws_id,
        &cfg,
        &tasks,
        snap.as_ref(),
        &theme,
        cx,
    ));

    root = root.child(render_stage_stepper(
        app,
        ws_id,
        &cfg,
        &tasks,
        snap.as_ref(),
        &theme,
        cx,
    ));

    let body: AnyElement = match app.active_board_sub_view() {
        BoardSubView::Requirement => {
            render_requirement_subview(app, ws_id, &cfg, snap.as_ref(), &theme, cx)
        }
        BoardSubView::Design => render_design_subview(app, ws_id, &cfg, snap.as_ref(), &theme, cx),
        BoardSubView::Tasks => {
            render_tasks_subview(app, ws_id, &cfg, &tasks, &terminals, snap.as_ref(), &theme, cx)
        }
    };

    root.child(div().flex_1().overflow_hidden().child(body))
        .into_any_element()
}

fn render_change_picker_row(
    id: SharedString,
    label: String,
    sub_label: Option<String>,
    checked: bool,
    theme: &gpui_kit::component::Theme,
) -> Stateful<Div> {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let has_sub = sub_label.is_some();
    let title_col = if let Some(sub) = sub_label {
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(1.))
            .child(
                div()
                    .truncate()
                    .text_xs()
                    .font_weight(if checked {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if checked {
                        theme.primary
                    } else {
                        theme.foreground
                    })
                    .child(label),
            )
            .child(
                div()
                    .truncate()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground.opacity(0.85))
                    .child(sub),
            )
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_w(px(0.))
            .truncate()
            .text_xs()
            .font_weight(if checked {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if checked {
                theme.primary
            } else {
                theme.foreground
            })
            .child(label)
            .into_any_element()
    };

    h_flex()
        .id(id)
        .when(has_sub, |el| el.min_h(px(36.)).py_1())
        .when(!has_sub, |el| el.h(px(26.)))
        .flex_shrink_0()
        .px_2()
        .gap_1p5()
        .items_center()
        .rounded(px(4.))
        .cursor_pointer()
        .bg(if checked {
            tokens.row_active
        } else {
            theme.transparent
        })
        .hover(move |s| {
            if checked {
                s.bg(tokens.row_active)
            } else {
                s.bg(tokens.row_hover)
            }
        })
        .child(
            div()
                .w(px(14.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(checked, |el| {
                    el.child(
                        Icon::new(LucideIcon::Check)
                            .size(px(12.))
                            .text_color(theme.primary),
                    )
                }),
        )
        .child(title_col)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn has_external_proposal_drift(app: &ArbiterApp) -> bool {
    app.external_proposal_drift.as_ref().is_some_and(|d| {
        d.local_drifted
            || !d.diff_unified.trim().is_empty()
            || d.remote_probe.as_ref().is_some_and(|p| {
                p.behind_count > 0
                    || p.default_branch_behind_count > 0
                    || !p.default_branch_proposal_diff.trim().is_empty()
            })
    })
}

fn resolve_proposal_path(
    spec_root: &std::path::Path,
    slug: &str,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
) -> PathBuf {
    snap.and_then(|s| {
        s.artifacts
            .iter()
            .find(|a| a.id == "proposal")
            .and_then(|a| a.resolved_path.clone())
    })
    .unwrap_or_else(|| {
        spec_root
            .join("openspec")
            .join("changes")
            .join(slug)
            .join("proposal.md")
    })
}

fn render_stepper_drift_strip(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    snap: &OpenSpecWorkspaceSnapshot,
    is_design_view: bool,
    include_primary_cta: bool,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let overlay = app.hub.flow_get_overlay(ws_id);
    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
    let has_paused_repo_scope = has_remaining_paused_suggestions(&overlay.repo_scope_suggestions);
    let sync_in_progress =
        overlay.design_sync_in_progress || active_phase == Some("incremental_recompute");
    let version_drifted = is_proposal_design_drifted(&overlay);

    let drift = app.external_proposal_drift.as_ref();
    let probe = drift.and_then(|d| d.remote_probe.as_ref());
    let behind_count = probe.map_or(0, |p| p.behind_count);
    let default_branch_ref = probe.and_then(|p| p.default_branch_ref.clone());
    let default_behind = probe.map_or(0, |p| p.default_branch_behind_count);
    let default_has_diff =
        probe.is_some_and(|p| !p.default_branch_proposal_diff.trim().is_empty());
    let has_local_diff =
        drift.is_some_and(|d| d.local_drifted || !d.diff_unified.trim().is_empty());
    let ext_drifted =
        has_local_diff || behind_count > 0 || default_behind > 0 || default_has_diff;

    if !sync_in_progress && !version_drifted && !ext_drifted && !has_paused_repo_scope {
        return None;
    }

    let dirty_worktree = probe.is_some_and(|p| p.dirty_worktree);
    let remote_commits = probe.map(|p| p.remote_commits.clone()).unwrap_or_default();
    let default_commits = probe
        .map(|p| p.default_branch_commits.clone())
        .unwrap_or_default();

    let disk_ver = snap
        .spec_root
        .as_ref()
        .zip(snap.selected_change.as_ref())
        .map(|(root, slug)| resolve_proposal_path(root, slug, Some(snap)))
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|s| parse_proposal_version_header(&s).version)
        .unwrap_or(0);
    let base_ver = if overlay.design_synced_version > 0 {
        overlay.design_synced_version
    } else {
        drift.map_or(1, |d| d.baseline_version.max(1))
    };
    let cur_ver = overlay
        .proposal_version
        .max(drift.map_or(0, |d| d.current_version))
        .max(disk_ver)
        .max(base_ver);
    let ver_badge = if cur_ver != base_ver {
        format!("v{base_ver} → v{cur_ver}")
    } else {
        format!("v{cur_ver}")
    };

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let tone = if has_paused_repo_scope {
        &tokens.warning
    } else if sync_in_progress {
        &tokens.info
    } else {
        &tokens.warning
    };
    let title = if has_paused_repo_scope {
        "等待确认仓库范围"
    } else if sync_in_progress {
        "方案同步中"
    } else if ext_drifted && !version_drifted {
        "外部规范仓需求已更新"
    } else {
        "需求已更新，方案待同步"
    };

    let line_stats = drift
        .filter(|d| d.added_lines > 0 || d.removed_lines > 0)
        .map(|d| format!("+{} / -{} 行", d.added_lines, d.removed_lines));

    let mut tooltip_lines: Vec<String> = Vec::new();
    if has_paused_repo_scope {
        tooltip_lines.push(
            "规划端发现仓库范围待确认并已暂停等待，请在「② 方案 → 涉及仓库」建议卡片确认补充或忽略后继续。"
                .to_string(),
        );
    } else if sync_in_progress {
        tooltip_lines.push(
            "技术方案与任务正在增量同步中，待规划端执行 arbiter-ctl spec sync-design 或人工点击「标记已同步」闭合。"
                .to_string(),
        );
    } else if is_design_view {
        tooltip_lines.push(
            "需求相对当前方案基线存在更新，可查看 Diff、发起只读影响探索或触发增量更新方案。"
                .to_string(),
        );
    } else {
        tooltip_lines
            .push("需求已更新，请前往「② 方案」工作台同步更新技术方案、协议与任务。".to_string());
    }
    if let Some(d) = drift {
        let src = d.diff_source_label.trim();
        if !src.is_empty() {
            tooltip_lines.push(format!("差异来源: {src}"));
        }
    }
    if behind_count > 0 {
        tooltip_lines.push(format!("上游分支 @{{u}} 领先 {behind_count} 个提交"));
    }
    if default_behind > 0 || default_has_diff {
        let ref_name = default_branch_ref.as_deref().unwrap_or("默认分支");
        if default_behind > 0 {
            tooltip_lines.push(format!("远端默认分支 {ref_name} 有 {default_behind} 个新提交"));
        } else {
            tooltip_lines.push(format!("远端默认分支 {ref_name} 有内容差异"));
        }
    }
    if dirty_worktree {
        let dirty_msg = if default_behind > 0 && behind_count == 0 {
            "警告：规范仓本地工作树存在未提交改动，已禁用远端默认分支单文件覆盖同步，请先手动处理本地修改。"
        } else {
            "警告：规范仓本地工作树存在未提交改动，已禁用自动拉取（安全拉取）以免覆盖本地修改，请手动合并后再同步。"
        };
        tooltip_lines.push(dirty_msg.to_string());
    }
    if !remote_commits.is_empty() {
        tooltip_lines.push(format!(
            "上游提交:\n{}",
            remote_commits
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    if !default_commits.is_empty() {
        let ref_name = default_branch_ref.as_deref().unwrap_or("默认分支");
        tooltip_lines.push(format!(
            "{ref_name} 提交:\n{}",
            default_commits
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    let detail_tooltip = tooltip_lines.join("\n");

    let ai_providers: Vec<(String, String)> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .map(|p| (p.id, p.name))
        .collect();
    let live_ai_terms: Vec<(String, String, String)> = app
        .hub
        .workspace_terminals(ws_id)
        .into_iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| (t.agent_name.clone(), t.provider_id.clone(), t.display_title()))
        .collect();
    let default_pid = ai_providers
        .iter()
        .find(|(id, _)| *id == app.selected_provider_id)
        .or_else(|| ai_providers.first())
        .map(|(id, _)| id.clone());
    let effective_explore_choice = match app.amend_explore_session_choice_for(ws_id) {
        BoardSessionChoice::FollowRole => BoardSessionChoice::NewSession(None),
        other => other,
    };
    let active_new_pid = match &effective_explore_choice {
        BoardSessionChoice::NewSession(pid_opt) => pid_opt
            .as_ref()
            .filter(|pid| ai_providers.iter().any(|(id, _)| id == *pid))
            .cloned()
            .or_else(|| default_pid.clone()),
        _ => None,
    };
    let app_weak_explore = cx.weak_entity();
    let explore_btn = Button::new(if is_design_view {
        "unified-drift-explore-design"
    } else {
        "unified-drift-explore-req"
    })
    .secondary()
    .with_size(Size::XSmall)
    .icon(LucideIcon::Search)
    .label("只读探索 ▾")
    .tooltip("选择目标 AI 会话（已有会话 / 新建会话）发起只读影响探索并跳转至会话页")
    .dropdown_menu(move |mut menu, _, _| {
        for (agent_name, pid, display_title) in &live_ai_terms {
            let checked = matches!(
                &effective_explore_choice,
                BoardSessionChoice::Existing(n) if n == agent_name
            );
            let label = format_session_menu_label(agent_name, pid, display_title);
            let ag_c = agent_name.clone();
            let w = app_weak_explore.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .checked(checked)
                    .on_click(move |_, window, cx| {
                        if let Some(ent) = w.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.trigger_external_drift_explore_with_choice(
                                    BoardSessionChoice::Existing(ag_c.clone()),
                                    window,
                                    cx,
                                );
                            });
                        }
                    }),
            );
        }
        if !live_ai_terms.is_empty() && !ai_providers.is_empty() {
            menu = menu.separator();
        }
        for (pid, pname) in &ai_providers {
            let checked = active_new_pid.as_deref() == Some(pid.as_str());
            let pid_c = pid.clone();
            let w = app_weak_explore.clone();
            menu = menu.item(
                PopupMenuItem::new(format!("新建 {pname} 会话"))
                    .checked(checked)
                    .on_click(move |_, window, cx| {
                        if let Some(ent) = w.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.trigger_external_drift_explore_with_choice(
                                    BoardSessionChoice::NewSession(Some(pid_c.clone())),
                                    window,
                                    cx,
                                );
                            });
                        }
                    }),
            );
        }
        menu
    });

    let mut left = h_flex()
        .id(if is_design_view {
            "unified-drift-info-design"
        } else {
            "unified-drift-info-req"
        })
        .gap_1p5()
        .items_center()
        .flex_wrap()
        .tooltip(move |window, cx| Tooltip::new(detail_tooltip.clone()).build(window, cx))
        .child(
            Icon::new(if sync_in_progress {
                LucideIcon::Sparkles
            } else {
                LucideIcon::TriangleAlert
            })
            .size(px(14.))
            .text_color(tone.fg),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tone.fg)
                .child(title),
        )
        .child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded_sm()
                .bg(theme.background.opacity(0.7))
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.foreground)
                .child(ver_badge),
        );

    if let Some(stats) = line_stats {
        left = left.child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded_sm()
                .bg(theme.background.opacity(0.55))
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.foreground)
                .child(stats),
        );
    }

    if behind_count > 0 {
        left = left.child(ui_tokens::status_pill(
            format!("上游落后 {behind_count}"),
            &tokens.warning,
        ));
    }
    if default_behind > 0 || default_has_diff {
        let ref_name = default_branch_ref.as_deref().unwrap_or("默认分支");
        let lbl = if default_behind > 0 {
            format!("{ref_name} +{default_behind}")
        } else {
            format!("{ref_name} 有差异")
        };
        left = left.child(ui_tokens::status_pill(lbl, &tokens.info));
    }
    if dirty_worktree {
        left = left.child(ui_tokens::status_pill(
            "本地有未提交改动（已禁用拉取）",
            &tokens.danger,
        ));
    }

    let mut actions = h_flex()
        .gap_1p5()
        .items_center()
        .flex_wrap()
        .child(
            Button::new(if is_design_view {
                "unified-drift-diff-design"
            } else {
                "unified-drift-diff-req"
            })
            .secondary()
            .with_size(Size::XSmall)
            .icon(LucideIcon::GitCompare)
            .label("Diff")
            .tooltip("查看需求变更行级 Diff 详情")
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_external_drift_diff_modal = true;
                cx.notify();
            })),
        )
        .when(behind_count > 0 && !dirty_worktree, |el| {
            el.child(
                Button::new(if is_design_view {
                    "unified-drift-pull-design"
                } else {
                    "unified-drift-pull-req"
                })
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Download)
                .label("安全拉取")
                .tooltip("工作树干净，执行 git pull --ff-only 安全拉取上游提交")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.safe_pull_external_spec_repo(cx);
                })),
            )
        })
        .child(explore_btn);

    if is_design_view {
        if has_paused_repo_scope {
            actions = actions.when(include_primary_cta, |el| {
                el.child(
                    Button::new("unified-drift-paused-repo-scope")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Clock)
                        .label("等待确认仓库范围")
                        .disabled(true)
                        .tooltip("请先在「涉及仓库」建议卡片中确认仓库范围后再继续同步"),
                )
            });
        } else if !sync_in_progress {
            actions = actions
                .child(
                    Button::new("unified-drift-synced-design")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("已同步")
                        .tooltip("确认技术方案与任务已手工对齐最新需求，刷新基线并解除 stale")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_mark_design_synced(cx);
                        })),
                )
                .child(
                    Button::new("unified-drift-refresh-design")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .tooltip(if app.external_drift_probing {
                            "正在探测外部 OpenSpec 规范仓与远端默认分支变更..."
                        } else {
                            "重新探测外部 OpenSpec 规范仓与远端默认分支变更"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check_external_proposal_drift(true, cx);
                        })),
                )
                .when(include_primary_cta, |el| {
                    el.child(
                        Button::new("unified-drift-recompute-design")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Sparkles)
                            .label("增量更新方案")
                            .tooltip("同步最新 proposal.md 至业务仓，并基于基线 Diff 增量修订方案、协议、任务与自测")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.trigger_incremental_design_recompute(window, cx);
                            })),
                    )
                });
        } else {
            actions = actions
                .child(
                    Button::new("unified-drift-refresh-design-syncing")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .tooltip(if app.external_drift_probing {
                            "正在探测外部 OpenSpec 规范仓与远端默认分支变更..."
                        } else {
                            "重新探测外部 OpenSpec 规范仓与远端默认分支变更"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check_external_proposal_drift(true, cx);
                        })),
                )
                .when(include_primary_cta, |el| {
                    el.child(
                        Button::new("unified-drift-mark-done-design")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("标记已同步")
                            .tooltip("确认规划端已完成方案与任务增量同步，刷新基线并解除 stale")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_mark_design_synced(cx);
                            })),
                    )
                });
        }
    } else {
        actions = actions
            .child(
                Button::new("unified-drift-refresh-req")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::RefreshCw)
                    .tooltip(if app.external_drift_probing {
                        "正在探测外部 OpenSpec 规范仓与远端默认分支变更..."
                    } else {
                        "重新探测外部 OpenSpec 规范仓与远端默认分支变更"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.check_external_proposal_drift(true, cx);
                    })),
            )
            .when(include_primary_cta, |el| {
                el.child(
                    Button::new("unified-drift-goto-design")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("去 ② 方案同步 →")
                        .tooltip("前往「② 方案」工作台同步更新技术方案、协议与任务")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_active_board_sub_view(BoardSubView::Design);
                            this.check_external_proposal_drift(false, cx);
                            cx.notify();
                        })),
                )
            });
    }

    Some(
        h_flex()
            .px_3()
            .py_1p5()
            .justify_between()
            .items_center()
            .gap_2()
            .flex_wrap()
            .rounded_md()
            .border_1()
            .border_color(tone.border)
            .bg(tone.bg)
            .child(left)
            .child(actions)
            .into_any_element(),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepperNodeState {
    Done,
    Active,
    Pending,
}

struct StepperDispatchBadge {
    label: String,
    target_agent: Option<String>,
    is_apply: bool,
}

struct StepperNode {
    num: &'static str,
    label: &'static str,
    state: StepperNodeState,
    badge: Option<String>,
    dispatch: Option<StepperDispatchBadge>,
    tip: String,
    target_view: Option<BoardSubView>,
}

fn build_stepper_dispatch_badge(
    ds: &crate::state::OpenSpecDispatchState,
    short_phase: &str,
    is_apply: bool,
) -> StepperDispatchBadge {
    let target_agent = ds
        .target_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let label = match target_agent.as_deref() {
        Some(ag) => format!("{short_phase} · @{ag}"),
        None => short_phase.to_string(),
    };
    StepperDispatchBadge {
        label,
        target_agent,
        is_apply,
    }
}

fn dispatch_target_tab_and_label(phase: &str) -> (BoardSubView, &'static str) {
    match phase {
        "amend_explore" => (BoardSubView::Requirement, "只读影响探索中"),
        "proposal_finalize" | "proposal" => (BoardSubView::Requirement, "定稿提案"),
        "critic" => (BoardSubView::Design, "方案挑刺"),
        "plan_bundle" => (BoardSubView::Design, "全套规范生成中"),
        "incremental_recompute" => (BoardSubView::Design, "增量更新方案中"),
        "design" | "specs" | "tasks" | "test-plan" | "overall-design" => {
            (BoardSubView::Design, "生成方案文档")
        }
        "apply" => (BoardSubView::Tasks, "并行开发中"),
        _ => (BoardSubView::Design, "AI 处理中"),
    }
}

fn format_stage_flow_ts(ts: i64) -> String {
    if ts <= 0 {
        return "--:--".to_string();
    }
    let local = ts + 8 * 3600;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let hh = secs / 3600;
    let mm = (secs % 3600) / 60;
    let ss = secs % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm_cal = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{mm_cal:02}-{dd:02} {hh:02}:{mm:02}:{ss:02}")
}

fn stage_display_label(stage: &str) -> &'static str {
    match stage {
        "requirement" => "① 需求",
        "design" => "② 方案",
        "tasks" => "③ 任务",
        "archive" => "归档收尾",
        _ => "流程",
    }
}

fn stage_menu_row(
    id: impl Into<ElementId>,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    sub_badge: Option<String>,
    danger: bool,
    theme: &gpui_kit::component::Theme,
) -> Stateful<Div> {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let label: SharedString = label.into();
    let fg = if danger {
        tokens.danger.fg
    } else {
        theme.foreground
    };
    let icon_fg = if danger {
        tokens.danger.fg
    } else {
        theme.muted_foreground
    };
    h_flex()
        .id(id)
        .w_full()
        .px_2()
        .py_1p5()
        .gap_2()
        .items_center()
        .justify_between()
        .rounded(px(4.))
        .cursor_pointer()
        .hover(move |s| s.bg(tokens.row_hover))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_1p5()
                .items_center()
                .child(Icon::new(icon).size(px(13.)).text_color(icon_fg))
                .child(div().text_xs().text_color(fg).truncate().child(label)),
        )
        .when_some(sub_badge, |el, b| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .py(px(1.))
                    .rounded_sm()
                    .bg(theme.secondary)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(b),
            )
        })
}

/// 显式跳过挑刺记录：仅当前方案版本的 `critic_skip:v{N}` 事件有效
pub(crate) fn critic_skip_note(cur_ver: u32) -> String {
    format!("critic_skip:v{cur_ver}")
}

/// 「② 方案」第 3 步挑刺侧输入
pub(crate) struct CriticStepInput {
    pub running: bool,
    pub verdict: Option<(arbiter_swarm::CriticOutcome, u32)>,
    pub skip_marked: bool,
    pub dispatched_version: Option<u32>,
    pub cur_ver: u32,
}

impl CriticStepInput {
    fn verdict_ok(&self) -> bool {
        self.verdict.is_some_and(|(o, v)| {
            o == arbiter_swarm::CriticOutcome::Pass && v == self.cur_ver
        })
    }

    /// 第 3 步完成：挑刺结论通过且版本对齐，或显式跳过记录
    pub fn step_done(&self) -> bool {
        self.verdict_ok() || self.skip_marked
    }

    /// 徽标优先级：派发中无徽标 > 已跳过 > 挑刺阻塞 > 已通过 > 已挑刺·待确认 > 未审查
    pub fn badge(&self) -> Option<&'static str> {
        if self.running {
            None
        } else if self.skip_marked {
            Some("已跳过")
        } else if self
            .verdict
            .is_some_and(|(o, v)| o == arbiter_swarm::CriticOutcome::Block && v == self.cur_ver)
        {
            Some("挑刺阻塞")
        } else if self.verdict_ok() {
            Some("已通过")
        } else if self.dispatched_version == Some(self.cur_ver) {
            Some("已挑刺·待确认")
        } else {
            Some("未审查")
        }
    }
}

/// 规范校验副徽标：`(ok, stale)`；通过且未过期 > 失败 > 已过期
pub(crate) fn validate_sub_badge(report: Option<(bool, bool)>) -> Option<&'static str> {
    report.map(|(ok, stale)| {
        if ok && !stale {
            "校验通过"
        } else if !ok {
            "校验失败"
        } else {
            "已过期"
        }
    })
}

/// 「③ 任务」流程条判定结果
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TasksStepFlags {
    /// 第 2 步：非人工验收任务无 Todo/Doing
    pub step2_done: bool,
    /// 第 3 步：非人工验收任务全部 Done、审查队列为空、自检项（required）全部通过或未配置
    pub step3_done: bool,
    /// 第 4 步：全部任务完成且无待交付仓库
    pub step4_done: bool,
    /// 未完成的人工验收任务数（「验收中 N」）
    pub manual_doing: usize,
    pub real_total: usize,
    pub real_done: usize,
    pub review_cnt: usize,
}

pub(crate) fn tasks_step_flags(
    tasks: &[FlowTask],
    checks: &[FlowCheckItem],
    pending_deliver: usize,
    archived: bool,
) -> TasksStepFlags {
    let real: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| !crate::state::is_manual_acceptance_task(t))
        .collect();
    let manual_doing = tasks
        .iter()
        .filter(|t| {
            crate::state::is_manual_acceptance_task(t) && t.status != SwarmTaskStatus::Done
        })
        .count();
    let real_done = real
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let review_cnt = real
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Review)
        .count();
    let step2_done = !real.is_empty()
        && !real
            .iter()
            .any(|t| matches!(t.status, SwarmTaskStatus::Todo | SwarmTaskStatus::Doing));
    let all_done = !real.is_empty() && real_done == real.len();
    let checks_ok = checks
        .iter()
        .filter(|c| c.required)
        .all(|c| c.status == FlowCheckStatus::Passed);
    let step3_done = all_done && review_cnt == 0 && checks_ok;
    TasksStepFlags {
        step2_done,
        step3_done,
        step4_done: archived || (all_done && pending_deliver == 0),
        manual_doing,
        real_total: real.len(),
        real_done,
        review_cnt,
    }
}

/// ①/②/③ 内容区顶部统一 48px 4 步横向流程条（软门禁 + 动态主推 + 非破坏回退 + 流转历史 + 收口横幅）
fn render_stage_stepper(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    snap_opt: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
    let cur_sub_view = app.active_board_sub_view();
    let loading_snapshot = app.openspec_loading && snap_opt.is_none();
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();

    let prop_path = snap_opt
        .and_then(|s| Some((s.spec_root.as_ref()?, s.selected_change.as_ref()?)))
        .or_else(|| {
            has_active_change
                .then_some(())
                .and_then(|_| Some((cfg.spec_root.as_ref()?, cfg.active_change.as_ref()?)))
        })
        .map(|(root, slug)| resolve_proposal_path(root, slug, snap_opt));
    let proposal_content = prop_path
        .as_ref()
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let prop_exists_nonempty = !proposal_content.trim().is_empty();
    let disk_ver = if prop_exists_nonempty {
        parse_proposal_version_header(&proposal_content).version
    } else {
        0
    };
    let proposal_ver = if prop_exists_nonempty {
        overlay.proposal_version.max(disk_ver).max(1)
    } else {
        overlay.proposal_version
    };

    let ready_discovery_id = app.board_discovery_history.get(&ws_id).and_then(|list| {
        list.iter()
            .find(|r| r.promoted_change.is_none() && r.status == "ready")
            .map(|r| r.id.clone())
    });
    let has_unpromoted_discovery = app
        .board_discovery_history
        .get(&ws_id)
        .is_some_and(|list| list.iter().any(|r| r.promoted_change.is_none()));

    let exploring_amend = active_phase == Some("amend_explore");
    let finalizing_proposal = active_phase == Some("proposal_finalize");
    let sync_in_progress =
        overlay.design_sync_in_progress || active_phase == Some("incremental_recompute");
    let has_paused_repo_scope = has_remaining_paused_suggestions(&overlay.repo_scope_suggestions);
    let plan_generating = matches!(
        active_phase,
        Some("plan_bundle" | "design" | "specs" | "tasks" | "test-plan" | "overall-design")
    );
    let drifted = has_active_change
        && (is_proposal_design_drifted(&overlay) || has_external_proposal_drift(app));
    let has_existing_plan = snap_opt
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id != "proposal" && a.exists));
    let has_tasks_doc = snap_opt
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id == "tasks" && a.exists))
        || !tasks.is_empty();
    let design_synced = has_active_change
        && prop_exists_nonempty
        && has_existing_plan
        && !drifted
        && !sync_in_progress
        && !has_paused_repo_scope
        && (overlay.design_synced_version >= proposal_ver.max(1)
            || overlay.design_synced_version > 0);

    let val_rep = app.active_validate_report();
    let current_design_ver = arbiter_swarm::critic_version(&overlay);
    let critic_running = active_phase == Some("critic");
    let skip_note = critic_skip_note(current_design_ver);
    let critic_in = CriticStepInput {
        running: critic_running,
        verdict: overlay
            .design_critic_verdict
            .as_ref()
            .map(|v| (v.outcome, v.version)),
        skip_marked: overlay.stage_history.iter().any(|e| {
            e.stage == "design" && e.kind == StageFlowKind::Skip && e.note == skip_note
        }),
        dispatched_version: overlay.design_critic_dispatched_version,
        cur_ver: current_design_ver,
    };
    let critic_ok = critic_in.step_done();
    let validate_badge = validate_sub_badge(val_rep.as_ref().map(|r| (r.ok, r.stale)));
    let revision_bug_ids: Vec<String> = overlay
        .bugs
        .iter()
        .filter(|b| {
            b.revision_pending
                && b.closed_at.is_none()
                && b.triage
                    .as_ref()
                    .is_some_and(|t| t.kind == arbiter_swarm::BugKind::Design)
        })
        .map(|b| b.id.to_string())
        .collect();

    let bug_revise_cnt = overlay
        .bugs
        .iter()
        .filter(|b| {
            b.revision_pending
                && b.closed_at.is_none()
                && b.revision_dispatched_at.is_none()
                && b.triage
                    .as_ref()
                    .is_some_and(|t| t.confirmed && t.kind == arbiter_swarm::BugKind::Design)
        })
        .count();

    let checks = app.hub.flow_checks(ws_id);
    let pending_deliver = app.deliver_pending_repo_count();
    let archived = overlay.stage_history.iter().any(|e| {
        e.stage == "archive" && e.kind == StageFlowKind::Advance && e.to_step == 2
    });
    let tf = tasks_step_flags(tasks, &checks, pending_deliver, archived);
    let total_tasks = tf.real_total;
    let done_cnt = tf.real_done;
    let review_cnt = tf.review_cnt;
    let ready_cnt = tasks
        .iter()
        .filter(|t| {
            t.status == SwarmTaskStatus::Todo
                && !crate::state::is_manual_acceptance_task(t)
                && !is_task_blocked(t, tasks)
        })
        .count();
    let all_tasks_done = total_tasks > 0 && done_cnt == total_tasks;
    let apply_active = app.has_active_parallel_dev(ws_id);
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();

    let apply_ds = app.active_board_apply_dispatch_state();
    let req_explore_dispatch = ds
        .filter(|d| d.active_phase.as_deref() == Some("amend_explore"))
        .map(|d| build_stepper_dispatch_badge(d, "探索中", false));
    let req_finalize_dispatch = ds
        .filter(|d| matches!(d.active_phase.as_deref(), Some("proposal_finalize" | "proposal")))
        .map(|d| build_stepper_dispatch_badge(d, "定稿中", false));
    let design_plan_dispatch = ds.and_then(|d| match d.active_phase.as_deref() {
        Some("incremental_recompute") => Some(build_stepper_dispatch_badge(d, "同步中", false)),
        Some("plan_bundle" | "design" | "specs" | "tasks" | "test-plan" | "overall-design") => {
            Some(build_stepper_dispatch_badge(d, "生成中", false))
        }
        _ => None,
    });
    let design_critic_dispatch = ds
        .filter(|d| d.active_phase.as_deref() == Some("critic"))
        .map(|d| build_stepper_dispatch_badge(d, "挑刺中", false));
    let tasks_apply_dispatch = apply_ds
        .filter(|d| d.active_phase.as_deref() == Some("apply"))
        .map(|d| build_stepper_dispatch_badge(d, "并行中", true));

    let steps: Vec<StepperNode> = match cur_sub_view {
        BoardSubView::Requirement => {
            let s1 = if exploring_amend || (!has_active_change && has_unpromoted_discovery) {
                StepperNodeState::Active
            } else if has_active_change || prop_exists_nonempty {
                StepperNodeState::Done
            } else {
                StepperNodeState::Active
            };
            let s2 = if !has_active_change || exploring_amend {
                StepperNodeState::Pending
            } else if finalizing_proposal || !prop_exists_nonempty {
                StepperNodeState::Active
            } else {
                StepperNodeState::Done
            };
            let s3 = if !has_active_change
                || !prop_exists_nonempty
                || exploring_amend
                || finalizing_proposal
            {
                StepperNodeState::Pending
            } else if design_synced || has_existing_plan || drifted || sync_in_progress {
                StepperNodeState::Done
            } else {
                StepperNodeState::Active
            };
            let s4 = if design_synced {
                StepperNodeState::Done
            } else if has_active_change
                && prop_exists_nonempty
                && !exploring_amend
                && !finalizing_proposal
            {
                StepperNodeState::Active
            } else {
                StepperNodeState::Pending
            };
            let s4_badge = if sync_in_progress {
                Some("同步中".to_string())
            } else if drifted {
                Some("待同步".to_string())
            } else if has_active_change && prop_exists_nonempty && !has_existing_plan {
                Some("待生成".to_string())
            } else if design_synced {
                Some("已同步".to_string())
            } else {
                None
            };
            vec![
                StepperNode {
                    num: "1",
                    label: "孵化/变更探索",
                    state: s1,
                    badge: None,
                    dispatch: req_explore_dispatch,
                    tip: "通过只读孵化或两段式变更影响探索梳理需求上下文".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "2",
                    label: "起草/修订提案",
                    state: s2,
                    badge: None,
                    dispatch: req_finalize_dispatch,
                    tip: "创建变更并拍板生成/原地修订 proposal.md".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "3",
                    label: "定稿与阶段交付",
                    state: s3,
                    badge: prop_exists_nonempty.then(|| format!("v{proposal_ver}")),
                    dispatch: None,
                    tip: "提案定稿后可随时通过「交付」或阶段菜单单独提交/推送 proposal.md".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "4",
                    label: "同步下游方案",
                    state: s4,
                    badge: s4_badge,
                    dispatch: None,
                    tip: "点击前往「② 方案」生成或增量同步技术方案、协议与任务".to_string(),
                    target_view: Some(BoardSubView::Design),
                },
            ]
        }
        BoardSubView::Design => {
            let s1 = if !has_active_change {
                StepperNodeState::Pending
            } else if !prop_exists_nonempty || drifted {
                StepperNodeState::Active
            } else {
                StepperNodeState::Done
            };
            let s2 = if !has_active_change || !prop_exists_nonempty {
                StepperNodeState::Pending
            } else if sync_in_progress || plan_generating || !has_existing_plan || drifted {
                StepperNodeState::Active
            } else {
                StepperNodeState::Done
            };
            let s3 = if !has_existing_plan || drifted || sync_in_progress {
                StepperNodeState::Pending
            } else if critic_ok {
                StepperNodeState::Done
            } else {
                StepperNodeState::Active
            };
            let s4 = if has_tasks_doc && !drifted && !sync_in_progress {
                if critic_ok {
                    StepperNodeState::Done
                } else {
                    StepperNodeState::Active
                }
            } else {
                StepperNodeState::Pending
            };
            let s3_badge = critic_in.badge().map(str::to_string);
            let s2_badge = if design_plan_dispatch.is_some() {
                None
            } else if has_paused_repo_scope {
                Some("等待确认仓库范围".to_string())
            } else if sync_in_progress {
                Some("同步中".to_string())
            } else if plan_generating {
                Some("生成中".to_string())
            } else if !revision_bug_ids.is_empty() {
                Some(format!("待修订（Bug {}）", revision_bug_ids.join("/")))
            } else {
                None
            };
            vec![
                StepperNode {
                    num: "1",
                    label: "对齐需求基线",
                    state: s1,
                    badge: (has_active_change && drifted).then(|| "有漂移".to_string()),
                    dispatch: None,
                    tip: "对比 proposal.md 最新版本与方案基线，可点击返回「① 需求」".to_string(),
                    target_view: Some(BoardSubView::Requirement),
                },
                StepperNode {
                    num: "2",
                    label: "生成/增量更新方案",
                    state: s2,
                    badge: s2_badge,
                    dispatch: design_plan_dispatch,
                    tip: "生成或原地增量更新 design.md / specs / tasks.md / test-plan.md"
                        .to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "3",
                    label: "挑刺审查 & 规范校验",
                    state: s3,
                    badge: s3_badge,
                    dispatch: design_critic_dispatch,
                    tip: "推荐先执行只读方案挑刺与 OpenSpec 校验（软门禁，不阻塞直接进入 ③ 任务）"
                        .to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "4",
                    label: "就绪与阶段交付",
                    state: s4,
                    badge: None,
                    dispatch: None,
                    tip: "方案与任务已就绪，可阶段交付文档或直接进入「③ 任务」开始实施".to_string(),
                    target_view: Some(BoardSubView::Tasks),
                },
            ]
        }
        BoardSubView::Tasks => {
            let s1 = if total_tasks == 0 {
                StepperNodeState::Active
            } else {
                StepperNodeState::Done
            };
            let s2 = if total_tasks == 0 {
                StepperNodeState::Pending
            } else if tf.step2_done {
                StepperNodeState::Done
            } else {
                StepperNodeState::Active
            };
            let s3 = if total_tasks == 0 {
                StepperNodeState::Pending
            } else if tf.step3_done {
                StepperNodeState::Done
            } else if review_cnt > 0 || failed_checks > 0 || tf.step2_done {
                StepperNodeState::Active
            } else {
                StepperNodeState::Pending
            };
            let s4 = if tf.step4_done {
                StepperNodeState::Done
            } else if tf.step3_done || (done_cnt > 0 && pending_deliver > 0) {
                StepperNodeState::Active
            } else {
                StepperNodeState::Pending
            };
            let s2_badge = if tasks_apply_dispatch.is_some() {
                None
            } else if apply_active {
                Some("执行中".to_string())
            } else if tf.manual_doing > 0 {
                Some(format!("验收中 {}", tf.manual_doing))
            } else if ready_cnt > 0 {
                Some(format!("就绪 {ready_cnt}"))
            } else {
                None
            };
            vec![
                StepperNode {
                    num: "1",
                    label: "波次就绪",
                    state: s1,
                    badge: (total_tasks > 0).then(|| format!("{done_cnt}/{total_tasks}")),
                    dispatch: None,
                    tip: "按任务依赖与分组拆分可执行波次".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "2",
                    label: "并发实施 (Apply)",
                    state: s2,
                    badge: s2_badge,
                    dispatch: tasks_apply_dispatch,
                    tip: "单任务认领或一键并行开发实施".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "3",
                    label: "自检与独立审查",
                    state: s3,
                    badge: if failed_checks > 0 {
                        Some(format!("失败 {failed_checks}"))
                    } else if review_cnt > 0 {
                        Some(format!("待审 {review_cnt}"))
                    } else {
                        None
                    },
                    dispatch: None,
                    tip: "展开底部「本地自检」运行编译/单测/门禁，并由独立 Reviewer 复核".to_string(),
                    target_view: None,
                },
                StepperNode {
                    num: "4",
                    label: "阶段交付 / 完结归档",
                    state: s4,
                    badge: if all_tasks_done {
                        Some("可归档".to_string())
                    } else if pending_deliver > 0 {
                        Some(format!("待交付 {pending_deliver}"))
                    } else {
                        None
                    },
                    dispatch: None,
                    tip: "支持按波次多次阶段交付，全部完成后进入独立「归档收尾」弹窗".to_string(),
                    target_view: None,
                },
            ]
        }
    };

    let mut steps_row = h_flex()
        .id("board-stepper-steps-scroll")
        .flex_1()
        .min_w(px(0.))
        .overflow_x_scroll()
        .gap_1p5()
        .items_center();

    for (idx, node) in steps.iter().enumerate() {
        if idx > 0 {
            steps_row = steps_row.child(
                Icon::new(LucideIcon::ChevronRight)
                    .size(px(12.))
                    .text_color(theme.muted_foreground.opacity(0.55)),
            );
        }
        let (border_c, bg_c, badge_bg, badge_fg, text_c, weight) = match node.state {
            StepperNodeState::Done => (
                tokens.success.border,
                tokens.success.bg,
                tokens.success.fg,
                theme.background,
                theme.foreground,
                FontWeight::MEDIUM,
            ),
            StepperNodeState::Active => (
                theme.primary.opacity(0.55),
                tokens.accent_soft,
                theme.primary,
                theme.primary_foreground,
                theme.foreground,
                FontWeight::SEMIBOLD,
            ),
            StepperNodeState::Pending => (
                theme.border.opacity(0.65),
                theme.background.opacity(0.55),
                theme.secondary,
                theme.muted_foreground,
                theme.muted_foreground,
                FontWeight::NORMAL,
            ),
        };
        let dispatch_agent = node.dispatch.as_ref().and_then(|d| d.target_agent.clone());
        let jump_agent = if node.target_view.is_none() {
            dispatch_agent
        } else {
            None
        };
        let tip = match jump_agent.as_deref() {
            Some(ag) => format!("{}\n点击跳转聚焦终端 @{ag}", node.tip),
            None => node.tip.clone(),
        };
        let target_view = node.target_view;
        let clickable = target_view.is_some() || jump_agent.is_some();
        let mut pill = h_flex()
            .id(SharedString::from(format!("board-stepper-node-{idx}")))
            .flex_shrink_0()
            .h(px(28.))
            .px_2()
            .gap_1p5()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(border_c)
            .bg(bg_c)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .when(clickable, |el| el.cursor_pointer())
            .when_some(target_view, |el, tv| {
                el.on_click(cx.listener(move |this, _, _, cx| {
                    this.set_active_board_sub_view(tv);
                    this.stage_action_menu_open = false;
                    if matches!(tv, BoardSubView::Requirement | BoardSubView::Design) {
                        this.check_external_proposal_drift(false, cx);
                    }
                    cx.notify();
                }))
            })
            .when_some(jump_agent, |el, agent| {
                el.on_click(cx.listener(move |this, _, window, cx| {
                    this.active_tab = MainTab::Swarm;
                    this.activate_workspace_terminal(ws_id, Some(agent.clone()));
                    let fh = this.ensure_terminal_focus_handle(ws_id, &agent, cx);
                    fh.focus(window, cx);
                    cx.notify();
                }))
            })
            .child(if node.state == StepperNodeState::Done {
                Icon::new(LucideIcon::CircleCheck)
                    .size(px(14.))
                    .text_color(tokens.success.fg)
                    .into_any_element()
            } else {
                div()
                    .w(px(16.))
                    .h(px(16.))
                    .rounded_full()
                    .bg(badge_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(badge_fg)
                    .child(node.num)
                    .into_any_element()
            })
            .child(
                div()
                    .text_xs()
                    .whitespace_nowrap()
                    .font_weight(weight)
                    .text_color(text_c)
                    .child(node.label),
            );
        if let Some(b) = &node.badge {
            pill = pill.child(
                div()
                    .px_1()
                    .py(px(0.5))
                    .rounded_sm()
                    .bg(theme.background.opacity(0.8))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(if node.state == StepperNodeState::Active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .child(b.clone()),
            );
        }
        if let Some(disp) = &node.dispatch {
            let tone = if disp.is_apply {
                &tokens.purple
            } else {
                &tokens.info
            };
            let is_apply = disp.is_apply;
            let clear_hover_bg = tone.border.opacity(0.45);
            let clear_fg = tone.fg;
            pill = pill.child(
                h_flex()
                    .flex_shrink_0()
                    .pl_1p5()
                    .pr_1()
                    .py(px(1.))
                    .gap_1()
                    .items_center()
                    .rounded_sm()
                    .border_1()
                    .border_color(tone.border)
                    .bg(tone.bg)
                    .child(
                        Icon::new(if is_apply {
                            LucideIcon::Zap
                        } else {
                            LucideIcon::Sparkles
                        })
                        .size(px(10.))
                        .text_color(tone.fg),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tone.fg)
                            .child(disp.label.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "board-stepper-dispatch-clear-{idx}"
                            )))
                            .cursor_pointer()
                            .p(px(1.))
                            .rounded_sm()
                            .text_color(clear_fg.opacity(0.8))
                            .hover(move |s| s.bg(clear_hover_bg).text_color(clear_fg))
                            .tooltip(|window, cx| {
                                Tooltip::new("手动结束当前派发态").build(window, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if is_apply {
                                    this.clear_board_apply_dispatch_state(cx);
                                } else {
                                    this.clear_board_dispatch_state(cx);
                                }
                            }))
                            .child(Icon::new(LucideIcon::X).size(px(10.))),
                    ),
            );
        }
        if cur_sub_view == BoardSubView::Design && idx == 2 {
            if let Some(vb) = validate_badge {
                pill = pill.child(
                    div()
                        .px_1()
                        .py(px(0.5))
                        .rounded_sm()
                        .bg(theme.secondary)
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(match vb {
                            "校验通过" => tokens.success.fg,
                            "校验失败" => tokens.danger.fg,
                            _ => theme.muted_foreground,
                        })
                        .child(vb),
                );
            }
            if has_active_change && has_existing_plan {
                let is_val = app.busy_validate_ws.contains(&ws_id);
                let design_ver = current_design_ver;
                pill = pill.child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_0p5()
                        .child(
                            Button::new("stepper-critic-inline-pass")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("✓ 标记通过")
                                .tooltip("人工确认当前方案版本挑刺通过")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.set_design_critic_reviewed(Some(design_ver), cx);
                                })),
                        )
                        .child(
                            Button::new("stepper-critic-inline-redo")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("重新挑刺")
                                .disabled(critic_running)
                                .tooltip("派发只读 Reviewer 重新挑刺当前方案")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.board_dispatch_design_critic(window, cx);
                                })),
                        )
                        .child(
                            Button::new("stepper-critic-inline-validate")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label(if is_val { "校验中..." } else { "校验规范" })
                                .tooltip("运行 OpenSpec 规范校验并持久化结果")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if !is_val {
                                        this.validate_openspec_action(cx);
                                    }
                                })),
                        ),
                );
            }
        }
        steps_row = steps_row.child(pill);
    }

    // 唯一 1 个动态主推进按钮
    let primary_cta: AnyElement = match cur_sub_view {
        BoardSubView::Requirement => {
            if !has_active_change {
                if let Some(rid) = ready_discovery_id.clone() {
                    Button::new("stepper-primary-req-promote")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowRight)
                        .label("一键转正需求")
                        .tooltip("将已定型孵化结论直接创建为 OpenSpec 需求变更")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.quick_promote_discovery_now(&rid, window, cx);
                        }))
                        .into_any_element()
                } else {
                    Button::new("stepper-primary-req-new")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Plus)
                        .label("新建需求")
                        .tooltip("发起只读需求孵化或直接创建 OpenSpec 变更")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                        }))
                        .into_any_element()
                }
            } else if exploring_amend {
                Button::new("stepper-primary-req-explore-commit")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileCheck)
                    .label("拍板修订 proposal.md（v+1）")
                    .tooltip("打开需求变更弹窗回填探索结论并拍板修订 proposal.md")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_amend_requirement_modal(window, cx);
                    }))
                    .into_any_element()
            } else if loading_snapshot && !prop_exists_nonempty {
                Button::new("stepper-primary-req-loading")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::RefreshCw)
                    .label("正在加载 OpenSpec...")
                    .disabled(true)
                    .tooltip("正在异步加载当前工作区的 OpenSpec 规范快照")
                    .into_any_element()
            } else if !prop_exists_nonempty {
                Button::new("stepper-primary-req-finalize")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileCheck)
                    .label("拍板生成 proposal.md")
                    .tooltip("派发 AI 整理并写入完整的 proposal.md 需求提案")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.finalize_discovery_to_proposal(None, window, cx);
                    }))
                    .into_any_element()
            } else if drifted || !has_existing_plan || sync_in_progress {
                Button::new("stepper-primary-req-sync-design")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowRight)
                    .label("去 ② 方案同步 →")
                    .tooltip("前往「② 方案」工作台生成或增量同步技术方案、协议与任务")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.record_stage_flow_event(
                            "requirement",
                            4,
                            1,
                            StageFlowKind::Advance,
                            "从 ① 需求进入 ② 方案同步",
                            cx,
                        );
                        this.set_active_board_sub_view(BoardSubView::Design);
                        this.check_external_proposal_drift(false, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                Button::new("stepper-primary-req-goto-design")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowRight)
                    .label("进入 ② 方案 →")
                    .tooltip("方案已对齐，前往「② 方案」工作台查看或审查")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.record_stage_flow_event(
                            "requirement",
                            4,
                            1,
                            StageFlowKind::Advance,
                            "从 ① 需求进入 ② 方案",
                            cx,
                        );
                        this.set_active_board_sub_view(BoardSubView::Design);
                        this.check_external_proposal_drift(false, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
        BoardSubView::Design => {
            if !has_active_change {
                Button::new("stepper-primary-design-goto-req")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowLeft)
                    .label("前往 ① 需求")
                    .tooltip("先在「① 需求」选择或新建 OpenSpec 变更")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_board_sub_view(BoardSubView::Requirement);
                        cx.notify();
                    }))
                    .into_any_element()
            } else if loading_snapshot && !prop_exists_nonempty {
                Button::new("stepper-primary-design-loading")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::RefreshCw)
                    .label("正在加载 OpenSpec...")
                    .disabled(true)
                    .tooltip("正在异步加载当前工作区的 OpenSpec 规范快照")
                    .into_any_element()
            } else if !prop_exists_nonempty {
                Button::new("stepper-primary-design-fill-prop")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileText)
                    .label("前往 ① 需求完善提案")
                    .tooltip("当前 proposal.md 尚未生成，前往「① 需求」拍板生成")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_board_sub_view(BoardSubView::Requirement);
                        cx.notify();
                    }))
                    .into_any_element()
            } else if has_paused_repo_scope {
                Button::new("stepper-primary-design-paused-scope")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Clock)
                    .label("等待确认仓库范围")
                    .disabled(true)
                    .tooltip("请先在「② 方案 → 涉及仓库」建议卡片确认补充或忽略后再继续生成方案")
                    .into_any_element()
            } else if sync_in_progress {
                Button::new("stepper-primary-design-mark-synced")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .label("标记已同步")
                    .tooltip("确认方案与任务增量同步已完成，刷新基线并解除同步中状态")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_mark_design_synced(cx);
                    }))
                    .into_any_element()
            } else if bug_revise_cnt > 0 && has_existing_plan {
                render_primary_cta_with_stage_preview(
                    app,
                    ws_id,
                    StageSlot::Planning,
                    Button::new("stepper-primary-design-bug-revise")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label(format!("按 Bug 增量修订方案 ({bug_revise_cnt})"))
                        .tooltip("合并本轮已确认的方案缺陷，原地增量修订方案、协议、任务与自测并生成修复任务")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dispatch_bug_design_revision(window, cx);
                        }))
                        .into_any_element(),
                    theme,
                    cx,
                )
            } else if drifted && has_existing_plan {
                render_primary_cta_with_stage_preview(
                    app,
                    ws_id,
                    StageSlot::Planning,
                    Button::new("stepper-primary-design-recompute")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("增量更新方案")
                        .tooltip("同步最新 proposal.md 至业务仓，并基于基线 Diff 增量修订方案、协议、任务与自测")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_incremental_design_recompute(window, cx);
                        }))
                        .into_any_element(),
                    theme,
                    cx,
                )
            } else if loading_snapshot && !has_existing_plan {
                Button::new("stepper-primary-design-loading-plan")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::RefreshCw)
                    .label("正在加载 OpenSpec...")
                    .disabled(true)
                    .tooltip("正在异步加载当前工作区的 OpenSpec 规范快照")
                    .into_any_element()
            } else if !has_existing_plan {
                render_primary_cta_with_stage_preview(
                    app,
                    ws_id,
                    StageSlot::Planning,
                    Button::new("stepper-primary-design-bundle")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("一键生成方案")
                        .tooltip("基于 proposal.md 一键生成方案、协议、任务与自测计划")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.dispatch_openspec_plan_bundle(window, cx);
                        }))
                        .into_any_element(),
                    theme,
                    cx,
                )
            } else if tasks.iter().any(|t| t.status != SwarmTaskStatus::Todo) {
                Button::new("stepper-primary-design-goto-tasks-active")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowRight)
                    .label("进入 ③ 任务 →")
                    .tooltip("进入「③ 任务」看板继续开发与自检")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_board_sub_view(BoardSubView::Tasks);
                        cx.notify();
                    }))
                    .into_any_element()
            } else if !critic_ok && !critic_running {
                render_primary_cta_with_stage_preview(
                    app,
                    ws_id,
                    StageSlot::Critic,
                    Button::new("stepper-primary-design-critic")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("派给审查做方案挑刺")
                        .tooltip("派发只读 Reviewer 挑刺审查技术方案（软门禁，也可直接切换 ③ 任务）")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.board_dispatch_design_critic(window, cx);
                        }))
                        .into_any_element(),
                    theme,
                    cx,
                )
            } else if val_rep.is_none() || val_rep.as_ref().is_some_and(|r| !r.ok || r.stale) {
                let is_val = app.busy_validate_ws.contains(&ws_id);
                Button::new("stepper-primary-design-validate")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileCheck)
                    .label(if is_val { "校验中..." } else { "校验 OpenSpec 规范" })
                    .tooltip("运行 OpenSpec 规范校验（软门禁，也可直接进入 ③ 任务）")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !is_val {
                            this.validate_openspec_action(cx);
                        }
                    }))
                    .into_any_element()
            } else {
                Button::new("stepper-primary-design-goto-tasks")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowRight)
                    .label("进入 ③ 任务 →")
                    .tooltip("方案审查与校验就绪，进入「③ 任务」看板")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.record_stage_flow_event(
                            "design",
                            4,
                            1,
                            StageFlowKind::Advance,
                            "方案就绪，进入 ③ 任务",
                            cx,
                        );
                        this.set_active_board_sub_view(BoardSubView::Tasks);
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
        BoardSubView::Tasks => {
            if cfg.mode != FlowMode::Scratch && cfg.active_change.is_none() {
                Button::new("stepper-primary-tasks-goto-req")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ArrowLeft)
                    .label("前往 ① 需求")
                    .tooltip("先选择或新建需求变更，或切换至 Scratch 临时任务")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_active_board_sub_view(BoardSubView::Requirement);
                        cx.notify();
                    }))
                    .into_any_element()
            } else if all_tasks_done {
                Button::new("stepper-primary-tasks-archive")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Archive)
                    .label("进入归档收尾")
                    .tooltip("全部任务已完成，打开独立「归档收尾」弹窗")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_archive_modal(cx);
                    }))
                    .into_any_element()
            } else if cfg.mode != FlowMode::Scratch && ready_cnt > 0 {
                render_primary_cta_with_stage_preview(
                    app,
                    ws_id,
                    StageSlot::Implement,
                    Button::new("stepper-primary-tasks-apply")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Zap)
                        .label(format!("一键并行开发 ({ready_cnt})"))
                        .tooltip("主 Agent 拉起内置 Subagent 并行开发就绪任务并在完成后统一验证审查")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.board_dispatch_parallel_apply(window, cx);
                        }))
                        .into_any_element(),
                    theme,
                    cx,
                )
            } else if failed_checks > 0 {
                Button::new("stepper-primary-tasks-checks")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ListChecks)
                    .label(format!("查看失败自检 ({failed_checks})"))
                    .tooltip("展开底部「本地自检」区排查失败项或派发修复")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tasks_checks_expanded = true;
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                let lbl = if pending_deliver > 0 {
                    format!("阶段交付 ({pending_deliver})")
                } else {
                    "阶段交付".to_string()
                };
                Button::new("stepper-primary-tasks-deliver")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::GitCommitHorizontal)
                    .label(lbl)
                    .tooltip("打开横切「阶段交付」弹窗按波次自检、提交与推送")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_deliver_modal(DeliverScope::Tasks, cx);
                    }))
                    .into_any_element()
            }
        }
    };

    // 次级动作 & 非破坏性阶段回退下拉菜单（绑定 app.stage_action_menu_open）
    let w_menu_open = cx.weak_entity();
    let w_menu_act = cx.weak_entity();
    let is_scratch = cfg.mode == FlowMode::Scratch;
    let has_baseline = overlay.proposal_baseline.is_some();
    let has_critic_mark = overlay.design_critic_reviewed_version.is_some();
    let checks_expanded = app.tasks_checks_expanded;
    let action_popover = Popover::new("board-stage-action-popover")
        .anchor(Anchor::TopRight)
        .p_1p5()
        .w(px(270.))
        .open(app.stage_action_menu_open)
        .on_open_change(move |open, _, cx| {
            let next = *open;
            if let Some(ent) = w_menu_open.upgrade() {
                ent.update(cx, |this, cx| {
                    if this.stage_action_menu_open != next {
                        this.stage_action_menu_open = next;
                        cx.notify();
                    }
                });
            }
        })
        .trigger(
            Button::new("board-stage-action-trigger")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Ellipsis)
                .label("阶段操作 ▾")
                .tooltip("阶段交付、次级动作与非破坏性阶段回退"),
        )
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            let mut col = v_flex().w_full().gap(px(2.));
            match cur_sub_view {
                BoardSubView::Requirement => {
                    let w1 = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-req-deliver",
                            LucideIcon::GitCommitHorizontal,
                            "阶段交付（① 需求提案）",
                            None,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w1.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.open_deliver_modal(DeliverScope::Requirement, cx);
                                });
                            }
                        })),
                    );
                    if has_active_change {
                        let w2 = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-req-finalize",
                                LucideIcon::FileCheck,
                                "拍板生成/更新完整需求文档",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w2.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.stage_action_menu_open = false;
                                            this.finalize_discovery_to_proposal(None, window, cx);
                                        });
                                    }
                                },
                            )),
                        );
                    }
                    col = col
                        .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("非破坏性回退"),
                        );
                    if exploring_amend || finalizing_proposal {
                        let w3 = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-req-cancel-explore",
                                LucideIcon::X,
                                "取消进行中探索 / 派发",
                                None,
                                true,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w3.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.cancel_requirement_explore(cx);
                                        });
                                    }
                                },
                            )),
                        );
                    }
                    if has_active_change {
                        let w4 = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-req-amend",
                                LucideIcon::Undo2,
                                "退回发起变更修订",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w4.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.reopen_requirement_for_amend(window, cx);
                                        });
                                    }
                                },
                            )),
                        );
                        if has_baseline {
                            let w5 = w_menu_act.clone();
                            col = col.child(
                                stage_menu_row(
                                    "stage-act-req-restore-baseline",
                                    LucideIcon::RotateCcw,
                                    "对比 / 恢复基线快照…",
                                    None,
                                    true,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w5.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.stage_action_menu_open = false;
                                                this.open_baseline_restore_confirm(cx);
                                            });
                                        }
                                    },
                                )),
                            );
                        }
                    }
                }
                BoardSubView::Design => {
                    let w1 = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-design-deliver",
                            LucideIcon::GitCommitHorizontal,
                            "阶段交付（② 方案文档）",
                            None,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w1.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.open_deliver_modal(DeliverScope::Design, cx);
                                });
                            }
                        })),
                    );
                    if has_active_change {
                        let w_val = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-design-validate",
                                LucideIcon::FileCheck,
                                "校验 OpenSpec 规范",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w_val.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.stage_action_menu_open = false;
                                            this.validate_openspec_action(cx);
                                        });
                                    }
                                },
                            )),
                        );
                    }
                    let w_skip = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-design-skip-tasks",
                            LucideIcon::ArrowRight,
                            "跳过挑刺，直接进入 ③ 任务",
                            Some("软门禁".to_string()),
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w_skip.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.record_stage_flow_event(
                                        "design",
                                        3,
                                        4,
                                        StageFlowKind::Skip,
                                        critic_skip_note(current_design_ver),
                                        cx,
                                    );
                                    this.set_active_board_sub_view(BoardSubView::Tasks);
                                    cx.notify();
                                });
                            }
                        })),
                    );
                    if has_active_change {
                        col = col
                            .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("挑刺与非破坏性回退"),
                            );
                        if !critic_ok {
                            let w_pass = w_menu_act.clone();
                            col = col.child(
                                stage_menu_row(
                                    "stage-act-design-critic-pass",
                                    LucideIcon::Check,
                                    format!("标记挑刺已通过（v{current_design_ver}）"),
                                    None,
                                    false,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w_pass.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_design_critic_reviewed(
                                                    Some(current_design_ver),
                                                    cx,
                                                );
                                            });
                                        }
                                    },
                                )),
                            );
                        }
                        if has_critic_mark {
                            let w_clr = w_menu_act.clone();
                            col = col.child(
                                stage_menu_row(
                                    "stage-act-design-critic-clear",
                                    LucideIcon::Undo2,
                                    "清除挑刺标记（退回重审）",
                                    None,
                                    false,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w_clr.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.set_design_critic_reviewed(None, cx);
                                            });
                                        }
                                    },
                                )),
                            );
                        }
                        let w_dirty = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-design-dirty",
                                LucideIcon::Undo2,
                                "撤销已同步标脏（退回基线对齐）",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w_dirty.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.rollback_design_mark_dirty(cx);
                                        });
                                    }
                                },
                            )),
                        );
                        if sync_in_progress {
                            let w_abort = w_menu_act.clone();
                            col = col.child(
                                stage_menu_row(
                                    "stage-act-design-abort-sync",
                                    LucideIcon::X,
                                    "中止卡住的方案同步态",
                                    None,
                                    true,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w_abort.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.abort_design_sync_in_progress(cx);
                                            });
                                        }
                                    },
                                )),
                            );
                        }
                        if has_existing_plan {
                            let w_regen = w_menu_act.clone();
                            col = col.child(
                                stage_menu_row(
                                    "stage-act-design-full-regen",
                                    LucideIcon::RotateCw,
                                    "全量重新生成（需二次确认）",
                                    None,
                                    true,
                                    &theme,
                                )
                                .on_click(cx.listener(
                                    move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w_regen.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.stage_action_menu_open = false;
                                                this.show_full_regenerate_confirm_modal = true;
                                                cx.notify();
                                            });
                                        }
                                    },
                                )),
                            );
                        }
                    }
                }
                BoardSubView::Tasks => {
                    let w1 = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-tasks-deliver",
                            LucideIcon::GitCommitHorizontal,
                            "阶段交付（③ 代码实现）",
                            None,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w1.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.open_deliver_modal(DeliverScope::Tasks, cx);
                                });
                            }
                        })),
                    );
                    let w_chk = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-tasks-checks",
                            LucideIcon::ListChecks,
                            if checks_expanded {
                                "收起本地自检"
                            } else {
                                "展开本地自检"
                            },
                            None,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w_chk.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.tasks_checks_expanded = !this.tasks_checks_expanded;
                                    cx.notify();
                                });
                            }
                        })),
                    );
                    let w_arch = w_menu_act.clone();
                    col = col.child(
                        stage_menu_row(
                            "stage-act-tasks-archive",
                            LucideIcon::Archive,
                            "打开「归档收尾」弹窗…",
                            None,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(move |state, _, window, cx| {
                            state.dismiss(window, cx);
                            if let Some(ent) = w_arch.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.stage_action_menu_open = false;
                                    this.open_archive_modal(cx);
                                });
                            }
                        })),
                    );
                    if !is_scratch {
                        col = col
                            .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("非破坏性回退上游修订"),
                            );
                        let w_des = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-tasks-back-design",
                                LucideIcon::Undo2,
                                "跳转 ② 方案修订 / 增量重算",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w_des.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.stage_action_menu_open = false;
                                            this.record_stage_flow_event(
                                                "tasks",
                                                2,
                                                2,
                                                StageFlowKind::Rollback,
                                                "从 ③ 任务跳转 ② 方案修订",
                                                cx,
                                            );
                                            this.set_active_board_sub_view(BoardSubView::Design);
                                            this.check_external_proposal_drift(false, cx);
                                            cx.notify();
                                        });
                                    }
                                },
                            )),
                        );
                        let w_req = w_menu_act.clone();
                        col = col.child(
                            stage_menu_row(
                                "stage-act-tasks-back-req",
                                LucideIcon::Undo2,
                                "跳转 ① 需求发起变更修订",
                                None,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(
                                move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w_req.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.stage_action_menu_open = false;
                                            this.record_stage_flow_event(
                                                "tasks",
                                                1,
                                                2,
                                                StageFlowKind::Rollback,
                                                "从 ③ 任务跳转 ① 需求修订",
                                                cx,
                                            );
                                            this.set_active_board_sub_view(BoardSubView::Requirement);
                                            this.check_external_proposal_drift(false, cx);
                                            cx.notify();
                                        });
                                    }
                                },
                            )),
                        );
                    }
                }
            }
            col
        });

    let history_cnt = overlay.stage_history.len();
    let history_btn = Button::new("board-stage-history-toggle")
        .when(app.stage_history_expanded, |b| b.secondary())
        .when(!app.stage_history_expanded, |b| b.ghost())
        .with_size(Size::XSmall)
        .icon(LucideIcon::Clock)
        .label(format!("流转历史 ({history_cnt})"))
        .tooltip("展开/收起阶段推进、回退、跳过与阶段交付时间线")
        .on_click(cx.listener(|this, _, _, cx| {
            this.stage_history_expanded = !this.stage_history_expanded;
            cx.notify();
        }));

    let bug_cluster: Option<AnyElement> = (cur_sub_view == BoardSubView::Tasks
        && has_active_change)
        .then(|| {
            let (mut pending_triage, mut fixing, mut verifying) = (0usize, 0usize, 0usize);
            for b in &overlay.bugs {
                match arbiter_swarm::bug_stage(b, &overlay.tasks) {
                    "待归因" => pending_triage += 1,
                    "修复中" => fixing += 1,
                    "待验证" => verifying += 1,
                    _ => {}
                }
            }
            let open_cnt = overlay.bugs.iter().filter(|b| b.closed_at.is_none()).count();
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .when(open_cnt > 0, |el| {
                    el.child(
                        h_flex()
                            .id("stepper-bug-counts")
                            .gap_1()
                            .items_center()
                            .cursor_pointer()
                            .tooltip(|window, cx| {
                                Tooltip::new("展开/收起「③ 任务」底部 Bug 列表").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bug_fold_expanded = !this.bug_fold_expanded;
                                cx.notify();
                            }))
                            .child(ui_tokens::status_pill(
                                format!("Bug 待归因 {pending_triage}"),
                                if pending_triage > 0 { &tokens.warning } else { &tokens.info },
                            ))
                            .child(ui_tokens::status_pill(
                                format!("修复中 {fixing}"),
                                &tokens.info,
                            ))
                            .child(ui_tokens::status_pill(
                                format!("待验证 {verifying}"),
                                if verifying > 0 { &tokens.success } else { &tokens.info },
                            )),
                    )
                })
                .child(
                    Button::new("stepper-bug-report")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::TriangleAlert)
                        .label("提 Bug")
                        .tooltip("提报测试缺陷（支持粘贴截图与文件），由 AI 归因后经你确认再分流")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_bug_modal(window, cx);
                        })),
                )
                .into_any_element()
        });

    let bar_row = h_flex()
        .w_full()
        .min_h(px(48.))
        .px_3()
        .py_1p5()
        .gap_3()
        .items_center()
        .justify_between()
        .child(steps_row)
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .when_some(bug_cluster, |el, c| el.child(c))
                .child(primary_cta)
                .child(action_popover)
                .child(history_btn),
        );

    let mut container = v_flex()
        .w_full()
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(bar_row);

    // 统一收口探索进行态横幅（① 需求，保留任务 8.2 手动关闭与拍板入口可达）
    if cur_sub_view == BoardSubView::Requirement && exploring_amend && has_active_change {
        let live_terms = app.hub.workspace_terminals(ws_id);
        let agent_txt = ds
            .and_then(|d| d.target_agent.as_deref())
            .map(|a| {
                let online = live_terms
                    .iter()
                    .any(|t| t.is_alive() && t.provider_id != "shell" && t.agent_name == a);
                if online {
                    format!("（@{a}）")
                } else {
                    format!("（@{a} · 已离线）")
                }
            })
            .unwrap_or_default();
        container = container.child(
            div().px_3().pb_2().child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .rounded_md()
                    .border_1()
                    .border_color(tokens.info.border)
                    .bg(tokens.info.bg)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                Icon::new(LucideIcon::Search)
                                    .size(px(14.))
                                    .text_color(tokens.info.fg),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tokens.info.fg)
                                    .truncate()
                                    .child(format!(
                                        "正在执行只读变更影响探索{agent_txt} — 梳理完成后可点击上方主按钮「拍板修订 proposal.md（v+1）」"
                                    )),
                            ),
                    )
                    .child(
                        Button::new("req-amend-explore-dismiss")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .tooltip("手动结束当前探索状态")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_amend_explore_banner(cx);
                            })),
                    ),
            ),
        );
    }

    // 统一收口需求漂移/同步状态条（① 需求 / ② 方案，单主按钮原则不重复渲染蓝色主推进按钮）
    if has_active_change
        && matches!(cur_sub_view, BoardSubView::Requirement | BoardSubView::Design)
        && let Some(snap) = snap_opt
    {
        let is_design = cur_sub_view == BoardSubView::Design;
        let include_primary_cta = if is_design {
            false
        } else {
            exploring_amend || !prop_exists_nonempty
        };
        if let Some(drift_strip) = render_stepper_drift_strip(
            app,
            ws_id,
            snap,
            is_design,
            include_primary_cta,
            theme,
            cx,
        ) {
            container = container.child(div().px_3().pb_2().child(drift_strip));
        }
    }

    // 默认折叠的「流转历史 (N)」时间线面板
    if app.stage_history_expanded {
        let mut hist_box = v_flex()
            .id("board-stage-history-panel")
            .max_h(px(168.))
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .bg(theme.background);

        if overlay.stage_history.is_empty() {
            hist_box = hist_box.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("暂无阶段流转记录（执行阶段推进、非破坏性回退、跳过挑刺或阶段交付后将自动记录）。"),
            );
        } else {
            for ev in overlay.stage_history.iter().rev() {
                let (kind_lbl, kind_tone) = match ev.kind {
                    StageFlowKind::Advance => ("推进", &tokens.success),
                    StageFlowKind::Rollback => ("回退", &tokens.warning),
                    StageFlowKind::Skip => ("跳过", &tokens.purple),
                    StageFlowKind::StageDeliver => ("阶段交付", &tokens.info),
                };
                let step_txt = if ev.from_step > 0 || ev.to_step > 0 {
                    format!("第{}步 → 第{}步", ev.from_step, ev.to_step)
                } else {
                    "-".to_string()
                };
                hist_box = hist_box.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .py_0p5()
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format_stage_flow_ts(ev.timestamp)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .py(px(1.))
                                .rounded_sm()
                                .bg(theme.secondary)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(stage_display_label(&ev.stage)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(step_txt),
                        )
                        .child(ui_tokens::status_pill(kind_lbl, kind_tone))
                        .when(!ev.actor.trim().is_empty(), |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(ev.actor.clone()),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(theme.foreground)
                                .truncate()
                                .child(ev.note.clone()),
                        ),
                );
            }
        }
        container = container.child(hist_box);
    }

    container.into_any_element()
}

fn render_board_top_bar(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    snap: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let app_weak = cx.weak_entity();
    let available_roots = snap.map(|s| s.available_roots.clone()).unwrap_or_default();
    let changes = snap.map(|s| s.changes.clone()).unwrap_or_default();
    let branch_changes = snap.map(|s| s.branch_changes.clone()).unwrap_or_default();
    let openspec_loading = app.openspec_loading;
    let change_summaries = app.board_overview_changes.clone();
    let stores = app.openspec_stores.clone();
    let cur_root = cfg
        .spec_root
        .clone()
        .or_else(|| snap.and_then(|s| s.spec_root.clone()));
    let (mode_label, mode_tooltip) = match cfg.mode {
        FlowMode::Scratch => (
            "临时任务 (Scratch)".to_string(),
            "临时任务 (Scratch)".to_string(),
        ),
        FlowMode::Quick | FlowMode::SpecDriven => {
            if let Some(slug) = cfg.active_change.as_deref() {
                let display = app.resolve_change_display_title(cur_root.as_deref(), slug);
                let lbl = format!("{} · {display}", cfg.mode.label());
                let tip = if display != slug {
                    format!("{} · {display}\n变更标识: {slug}", cfg.mode.label())
                } else {
                    lbl.clone()
                };
                (lbl, tip)
            } else {
                let lbl = format!("{} · 未选择变更", cfg.mode.label());
                (lbl.clone(), lbl)
            }
        }
    };
    let short_mode_label = truncate_chars(&mode_label, 22);
    let change_titles: std::collections::HashMap<String, String> = changes
        .iter()
        .map(|c| {
            let from_summary = change_summaries
                .iter()
                .find(|s| {
                    s.name == *c
                        && cur_root
                            .as_ref()
                            .is_some_and(|r| s.spec_root == *r)
                })
                .or_else(|| change_summaries.iter().find(|s| s.name == *c))
                .and_then(|s| s.title.clone());
            let title = from_summary
                .unwrap_or_else(|| app.resolve_change_display_title(cur_root.as_deref(), c));
            (c.clone(), title)
        })
        .collect();
    let cfg_mode = cfg.mode;
    let cfg_active_change = cfg.active_change.clone();
    let filter_input = app.board_change_filter_input.clone();
    let filter_for_open = filter_input.clone();
    let filter_focus_handle = filter_input.read(cx).focus_handle(cx);
    let app_weak_open = app_weak.clone();

    let mut left = h_flex().gap_1p5().items_center().min_w(px(0.)).flex_1().overflow_hidden();
    left = left.child(
        div().max_w(px(220.)).overflow_hidden().flex_shrink_0().child(
            Popover::new("board-mode-change-popover")
                .anchor(Anchor::TopLeft)
                .p_2()
                .w(px(420.))
                .track_focus(&filter_focus_handle)
                .trigger(
                    Button::new("board-mode-change-select")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::BookOpen)
                        .label(format!("{short_mode_label} ▾"))
                        .tooltip(mode_tooltip),
                )
                .on_open_change(move |open, window, cx| {
                    if *open {
                        if let Some(ent) = app_weak_open.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.refresh_openspec_snapshot(cx);
                            });
                        }
                        filter_for_open.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                            input.focus(window, cx);
                        });
                    }
                })
                .content(move |_, _, cx| {
                    let theme = cx.theme().clone();
                    let raw_query = filter_input.read(cx).value().to_string();
                    let query_terms: Vec<String> = raw_query
                        .split_whitespace()
                        .map(|s| s.to_ascii_lowercase())
                        .collect();
                    let matches_query = |haystack: &str| -> bool {
                        if query_terms.is_empty() {
                            return true;
                        }
                        let lower = haystack.to_ascii_lowercase();
                        query_terms.iter().all(|t| lower.contains(t.as_str()))
                    };

                    let has_query = !raw_query.trim().is_empty();
                    let filter_clear = filter_input.clone();
                    let w_ref = app_weak.clone();
                    let search_bar = h_flex()
                        .gap_1()
                        .items_center()
                        .pb_1p5()
                        .child(div().flex_1().child(Input::new(&filter_input).small()))
                        .when(has_query, |el| {
                            el.child(
                                Button::new("board-change-filter-clear")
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
                        })
                        .child(
                            Button::new("board-change-picker-refresh")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RefreshCw)
                                .disabled(openspec_loading)
                                .tooltip("拉取远端分支并刷新变更列表")
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = w_ref.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.refresh_openspec_snapshot_with_fetch(true, cx);
                                        });
                                    }
                                }),
                        );

                    let mut list_col = v_flex()
                        .id("board-change-picker-scroll")
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .gap(px(2.));

                    if matches_query("临时任务 scratch 不写仓库") {
                        let w_scr = app_weak.clone();
                        list_col = list_col.child(
                            render_change_picker_row(
                                "board-picker-scratch".into(),
                                "临时任务 (Scratch · 不写仓库)".to_string(),
                                None,
                                cfg_mode == FlowMode::Scratch,
                                &theme,
                            )
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                if let Some(ent) = w_scr.upgrade() {
                                    ent.update(cx, |this, cx| this.switch_flow_to_scratch(cx));
                                }
                            })),
                        );
                    }

                    if (!changes.is_empty() || !branch_changes.is_empty())
                        && let Some(root_p) = cur_root.clone()
                    {
                        let filtered_changes: Vec<String> = changes
                            .iter()
                            .filter(|c| {
                                let title = change_titles.get(*c).map(String::as_str).unwrap_or("");
                                if !title.is_empty() && title != c.as_str() {
                                    matches_query(&format!("{title} {c}"))
                                } else {
                                    matches_query(c)
                                }
                            })
                            .cloned()
                            .collect();
                        let filtered_branch_changes: Vec<_> = branch_changes
                            .iter()
                            .filter(|bc| {
                                matches_query(&format!(
                                    "{} {} {}",
                                    bc.slug,
                                    bc.source_branch.as_deref().unwrap_or(""),
                                    bc.summary_hint
                                ))
                            })
                            .cloned()
                            .collect();

                        if !changes.is_empty()
                            && (!filtered_changes.is_empty() || filtered_branch_changes.is_empty())
                        {
                            list_col = list_col
                                .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "变更 ({}/{})",
                                            filtered_changes.len(),
                                            changes.len()
                                        )),
                                );
                            if filtered_changes.is_empty() && filtered_branch_changes.is_empty() {
                                list_col = list_col.child(
                                    div()
                                        .px_2()
                                        .py_2()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("未找到匹配的变更"),
                                );
                            } else {
                                for (idx, c) in filtered_changes.into_iter().enumerate() {
                                    let summary = change_summaries
                                        .iter()
                                        .find(|s| s.name == c && s.spec_root == root_p)
                                        .or_else(|| change_summaries.iter().find(|s| s.name == c));
                                    let display_title = change_titles
                                        .get(&c)
                                        .cloned()
                                        .unwrap_or_else(|| c.clone());
                                    let sub_slug = (display_title != c).then(|| c.clone());
                                    let c_clone = c.clone();
                                    let c_tip = if let Some(s) = summary {
                                        if display_title != c {
                                            format!(
                                                "{display_title}\n变更标识: {c} ({} · 任务 {}/{})",
                                                if s.skip_specs { "轻量" } else { "完整规范" },
                                                s.done_tasks,
                                                s.total_tasks
                                            )
                                        } else {
                                            format!(
                                                "{c} ({} · 任务 {}/{})",
                                                if s.skip_specs { "轻量" } else { "完整规范" },
                                                s.done_tasks,
                                                s.total_tasks
                                            )
                                        }
                                    } else if display_title != c {
                                        format!("{display_title}\n变更标识: {c}")
                                    } else {
                                        c.clone()
                                    };
                                    let r_clone = root_p.clone();
                                    let checked = cfg_mode != FlowMode::Scratch
                                        && cfg_active_change.as_deref() == Some(c.as_str());
                                    let w = app_weak.clone();
                                    let mut row = render_change_picker_row(
                                        SharedString::from(format!("board-picker-chg-{idx}")),
                                        display_title,
                                        sub_slug,
                                        checked,
                                        &theme,
                                    );
                                    if let Some(s) = summary {
                                        let all_done =
                                            s.total_tasks > 0 && s.done_tasks >= s.total_tasks;
                                        let prog_color = if all_done {
                                            ui_tokens::semantic_success(&theme)
                                        } else {
                                            theme.muted_foreground
                                        };
                                        row = row.child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .flex_shrink_0()
                                                .when(s.planning_complete, |el| {
                                                    el.child(
                                                        div()
                                                            .px_1()
                                                            .rounded_sm()
                                                            .bg(ui_tokens::semantic_success(&theme)
                                                                .opacity(0.14))
                                                            .text_xs()
                                                            .text_color(ui_tokens::semantic_success(
                                                                &theme,
                                                            ))
                                                            .child("齐备"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .text_color(prog_color)
                                                        .child(format!(
                                                            "{}/{}",
                                                            s.done_tasks, s.total_tasks
                                                        )),
                                                ),
                                        );
                                    }
                                    list_col = list_col.child(
                                        row.tooltip(move |window, cx| {
                                            Tooltip::new(c_tip.clone()).build(window, cx)
                                        })
                                        .on_click(cx.listener(move |state, _, window, cx| {
                                            state.dismiss(window, cx);
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.switch_flow_to_change(
                                                        r_clone.clone(),
                                                        None,
                                                        c_clone.clone(),
                                                        cx,
                                                    );
                                                });
                                            }
                                        })),
                                    );
                                }
                            }
                        } else if changes.is_empty() && filtered_branch_changes.is_empty() && has_query {
                            list_col = list_col.child(
                                div()
                                    .px_2()
                                    .py_2()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("未找到匹配的变更"),
                            );
                        }

                        if !branch_changes.is_empty()
                            && (!filtered_branch_changes.is_empty() || !has_query)
                        {
                            list_col = list_col
                                .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                                .child(
                                    div()
                                        .px_2()
                                        .py_0p5()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "分支中的变更 ({}/{})",
                                            filtered_branch_changes.len(),
                                            branch_changes.len()
                                        )),
                                );
                            for (idx, bc) in filtered_branch_changes.into_iter().enumerate() {
                                let title = if !bc.summary_hint.trim().is_empty() {
                                    bc.summary_hint.clone()
                                } else {
                                    bc.slug.clone()
                                };
                                let sub_slug = (title != bc.slug).then(|| bc.slug.clone());
                                let src_branch = bc.source_branch.clone().unwrap_or_default();
                                let tip = if title != bc.slug {
                                    format!(
                                        "{title}\n变更标识: {}\n所在分支: {src_branch}\n点击将基于该分支获取/挂载至当前工作区",
                                        bc.slug
                                    )
                                } else {
                                    format!(
                                        "{}\n所在分支: {src_branch}\n点击将基于该分支获取/挂载至当前工作区",
                                        bc.slug
                                    )
                                };
                                let mut row = render_change_picker_row(
                                    SharedString::from(format!("board-picker-br-chg-{idx}")),
                                    title,
                                    sub_slug,
                                    false,
                                    &theme,
                                );
                                if !src_branch.is_empty() {
                                    row = row.child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .flex_shrink_0()
                                            .child(
                                                div()
                                                    .max_w(px(140.))
                                                    .truncate()
                                                    .px_1()
                                                    .py(px(1.))
                                                    .rounded_sm()
                                                    .bg(theme.primary.opacity(0.12))
                                                    .font_family("Menlo")
                                                    .text_xs()
                                                    .text_color(theme.primary)
                                                    .child(src_branch.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px_1()
                                                    .rounded_sm()
                                                    .bg(theme.muted)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child("获取"),
                                            ),
                                    );
                                }
                                let r_clone = root_p.clone();
                                let slug_clone = bc.slug.clone();
                                let br_clone = src_branch.clone();
                                let w = app_weak.clone();
                                list_col = list_col.child(
                                    row.tooltip(move |window, cx| {
                                        Tooltip::new(tip.clone()).build(window, cx)
                                    })
                                    .on_click(cx.listener(move |state, _, window, cx| {
                                        state.dismiss(window, cx);
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.switch_flow_to_branch_change(
                                                    r_clone.clone(),
                                                    slug_clone.clone(),
                                                    br_clone.clone(),
                                                    cx,
                                                );
                                            });
                                        }
                                    })),
                                );
                            }
                        }
                    }

                    let filtered_roots: Vec<_> = available_roots
                        .iter()
                        .filter_map(|r| {
                            let label = r
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("spec-root")
                                .to_string();
                            let text = format!("Spec 根目录: {label}");
                            matches_query(&text).then_some((r.clone(), text))
                        })
                        .collect();
                    let filtered_stores: Vec<_> = stores
                        .iter()
                        .filter_map(|st| {
                            let text = format!("Store: {}", st.id);
                            matches_query(&text).then_some((st.path.clone(), text))
                        })
                        .collect();
                    if (available_roots.len() > 1 || !stores.is_empty())
                        && (!filtered_roots.is_empty() || !filtered_stores.is_empty())
                    {
                        list_col = list_col
                            .child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)))
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("Spec 根目录 / Store"),
                            );
                        for (idx, (r_clone, text)) in filtered_roots.into_iter().enumerate() {
                            let checked = cur_root.as_ref() == Some(&r_clone);
                            let w = app_weak.clone();
                            list_col = list_col.child(
                                render_change_picker_row(
                                    SharedString::from(format!("board-picker-root-{idx}")),
                                    text,
                                    None,
                                    checked,
                                    &theme,
                                )
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.select_openspec_root(r_clone.clone(), cx);
                                        });
                                    }
                                })),
                            );
                        }
                        for (idx, (p_clone, text)) in filtered_stores.into_iter().enumerate() {
                            let checked = cur_root.as_ref() == Some(&p_clone);
                            let w = app_weak.clone();
                            list_col = list_col.child(
                                render_change_picker_row(
                                    SharedString::from(format!("board-picker-store-{idx}")),
                                    text,
                                    None,
                                    checked,
                                    &theme,
                                )
                                .on_click(cx.listener(move |state, _, window, cx| {
                                    state.dismiss(window, cx);
                                    if let Some(ent) = w.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            this.select_openspec_root(p_clone.clone(), cx);
                                        });
                                    }
                                })),
                            );
                        }
                    }

                    v_flex().w_full().child(search_bar).child(list_col)
                }),
        ),
    )
    .child(
        Button::new("board-new-req-toggle")
            .primary()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Plus)
            .label("新建需求")
            .tooltip("新建需求：支持只读孵化探讨或直接创建 OpenSpec 变更")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
            })),
    );

    if cfg.mode == FlowMode::Scratch && !tasks.is_empty() {
        left = left.child(
            Button::new("board-promote-scratch")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::CircleArrowUp)
                .label("升级为 OpenSpec")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.promote_scratch_to_change_from_ui(window, cx);
                })),
        );
    }

    let cli_missing = snap.is_some_and(|s| !s.cli_available)
        || app
            .openspec_cli_status
            .as_ref()
            .is_some_and(|s| !s.installed);
    if cli_missing {
        left = left.child(
            Button::new("board-install-openspec-cli")
                .primary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Download)
                .label("安装 OpenSpec CLI")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_cli_settings(window, cx);
                })),
        );
    }

    left = left.child(render_workspace_stage_routes_popover(
        app, ws_id, &theme, cx,
    ));

    let overlay = app.hub.flow_get_overlay(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let has_paused_repo_scope = has_remaining_paused_suggestions(&overlay.repo_scope_suggestions);
    let design_drifted = has_active_change
        && (is_proposal_design_drifted(&overlay) || has_external_proposal_drift(app));
    let top_menu_show_sync =
        (design_drifted || overlay.design_sync_in_progress) && !has_paused_repo_scope;
    let has_existing_plan = snap
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id != "proposal" && a.exists));

    if cfg.mode != FlowMode::Scratch && cfg.active_change.is_some() {
        let rev = cfg.revision.max(1);
        let w_more = cx.weak_entity();
        let more_btn = Button::new("board-change-actions-more")
            .ghost()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Ellipsis)
            .tooltip("变更校验、需求变更、远端更新、Diff 与归档")
            .dropdown_menu(move |menu, _, _| {
                let w1 = w_more.clone();
                let w2 = w_more.clone();
                let w3 = w_more.clone();
                let w4 = w_more.clone();
                let w5 = w_more.clone();
                let w6 = w_more.clone();
                let w7 = w_more.clone();
                let w8 = w_more.clone();
                let w9 = w_more.clone();
                let amend_lbl = if rev > 1 {
                    format!("需求变更 (Rev {rev})")
                } else {
                    "需求变更".to_string()
                };
                let mut m = menu
                    .item(PopupMenuItem::new("校验 OpenSpec 规范").on_click(move |_, _, cx| {
                        if let Some(ent) = w1.upgrade() {
                            ent.update(cx, |this, cx| this.validate_openspec_action(cx));
                        }
                    }))
                    .item(PopupMenuItem::new(amend_lbl).on_click(move |_, window, cx| {
                        if let Some(ent) = w2.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.open_amend_requirement_modal(window, cx);
                            });
                        }
                    }))
                    .item(PopupMenuItem::new("检查远端与外部更新").on_click(move |_, _, cx| {
                        if let Some(ent) = w5.upgrade() {
                            ent.update(cx, |this, cx| this.check_external_proposal_drift(true, cx));
                        }
                    }))
                    .item(PopupMenuItem::new("查看需求变更 Diff").on_click(move |_, _, cx| {
                        if let Some(ent) = w6.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.show_external_drift_diff_modal = true;
                                cx.notify();
                            });
                        }
                    }));
                if has_existing_plan || top_menu_show_sync {
                    m = m.separator();
                    if top_menu_show_sync {
                        m = m.item(PopupMenuItem::new("前往 ② 方案增量同步").on_click(
                            move |_, _, cx| {
                                if let Some(ent) = w7.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.set_active_board_sub_view(BoardSubView::Design);
                                        this.check_external_proposal_drift(false, cx);
                                        cx.notify();
                                    });
                                }
                            },
                        ));
                    }
                    m = m.item(PopupMenuItem::new("增量更新方案与任务").on_click(
                        move |_, window, cx| {
                            if let Some(ent) = w8.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.trigger_incremental_design_recompute(window, cx);
                                });
                            }
                        },
                    ));
                    if top_menu_show_sync {
                        m = m.item(PopupMenuItem::new("标记方案已同步").on_click(
                            move |_, _, cx| {
                                if let Some(ent) = w9.upgrade() {
                                    ent.update(cx, |this, cx| this.confirm_mark_design_synced(cx));
                                }
                            },
                        ));
                    }
                }
                m.separator()
                    .item(PopupMenuItem::new("刷新看板状态").on_click(move |_, _, cx| {
                        if let Some(ent) = w4.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.refresh_openspec_snapshot_with_fetch(true, cx);
                            });
                        }
                    }))
                    .separator()
                    .item(PopupMenuItem::new("归档收尾…").on_click(move |_, _, cx| {
                        if let Some(ent) = w3.upgrade() {
                            ent.update(cx, |this, cx| this.open_archive_modal(cx));
                        }
                    }))
            });
        left = left.child(more_btn);
    } else {
        left = left.child(
            Button::new("board-refresh-btn")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::RefreshCw)
                .tooltip("拉取远端分支并刷新 OpenSpec 状态")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_openspec_snapshot_with_fetch(true, cx);
                })),
        );
    }

    let warn_dot_color = ui_tokens::semantic_warning(theme);
    let info_dot_color = ui_tokens::semantic_info(theme);
    let purple_dot_color = ui_tokens::semantic_purple(theme);
    let live_terms = app.hub.workspace_terminals(ws_id);
    let resolve_term_status = |agent: Option<&str>| -> &'static str {
        let Some(ag) = agent.map(str::trim).filter(|s| !s.is_empty()) else {
            return "派发中";
        };
        match live_terms.iter().find(|t| t.agent_name == ag) {
            Some(t) => match t.agent_state() {
                arbiter_swarm::AgentState::Starting => "启动中",
                arbiter_swarm::AgentState::Busy => "运行中",
                arbiter_swarm::AgentState::WaitingApproval => "等待审批",
                arbiter_swarm::AgentState::Idle => "空闲",
                arbiter_swarm::AgentState::Exited => "已退出",
            },
            None => "已离线",
        }
    };
    let active_dispatch_for_tab = |view: BoardSubView| -> Option<(Hsla, String)> {
        if view == BoardSubView::Tasks {
            let apply_ds = app.active_board_apply_dispatch_state()?;
            let phase = apply_ds.active_phase.as_deref()?;
            let (_, phase_lbl) = dispatch_target_tab_and_label(phase);
            let status_lbl = resolve_term_status(apply_ds.target_agent.as_deref());
            let tip = match apply_ds
                .target_agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(ag) => format!("{phase_lbl} · @{ag}（{status_lbl}）"),
                None => format!("{phase_lbl}（{status_lbl}）"),
            };
            return Some((purple_dot_color, tip));
        }
        let ds = app.active_board_dispatch_state()?;
        let phase = ds.active_phase.as_deref()?;
        let (target_tab, phase_lbl) = dispatch_target_tab_and_label(phase);
        if target_tab != view {
            return None;
        }
        let status_lbl = resolve_term_status(ds.target_agent.as_deref());
        let tip = match ds
            .target_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(ag) => format!("{phase_lbl} · @{ag}（{status_lbl}）"),
            None => format!("{phase_lbl}（{status_lbl}）"),
        };
        Some((info_dot_color, tip))
    };

    let sub_tabs = ui_tokens::segmented_bar(&theme)
        .flex_shrink_0()
        .children(
            [
                (BoardSubView::Requirement, "① 需求"),
                (BoardSubView::Design, "② 方案"),
                (BoardSubView::Tasks, "③ 任务"),
            ]
            .into_iter()
            .map(|(view, lbl)| {
                let active = app.active_board_sub_view() == view;
                let dispatch_dot = if !active {
                    active_dispatch_for_tab(view)
                } else {
                    None
                };
                let show_drift_dot =
                    dispatch_dot.is_none() && view == BoardSubView::Design && design_drifted;
                ui_tokens::segmented_item(
                    SharedString::from(format!("board-subview-{lbl}")),
                    lbl,
                    active,
                    &theme,
                )
                .when_some(dispatch_dot, |el, (dot_c, tip)| {
                    el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(dot_c))
                })
                .when(show_drift_dot, |el| {
                    el.tooltip(|window, cx| {
                        Tooltip::new("需求版本已更新或存在外部漂移，请同步更新技术方案")
                            .build(window, cx)
                    })
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(warn_dot_color))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_active_board_sub_view(view);
                    this.stage_action_menu_open = false;
                    if matches!(view, BoardSubView::Requirement | BoardSubView::Design) {
                        this.check_external_proposal_drift(false, cx);
                    }
                    cx.notify();
                }))
            }),
        );

    let pending_deliver = app.deliver_pending_repo_count();
    let deliver_label = if pending_deliver > 0 {
        format!("交付 ({pending_deliver})")
    } else {
        "交付".to_string()
    };
    let deliver_tip = if pending_deliver > 0 {
        format!(
            "打开横切「阶段交付」弹窗（当前有 {pending_deliver} 个仓库含未提交或待推送变更，按当前阶段自动预选）"
        )
    } else {
        "打开横切「阶段交付」弹窗（支持按阶段提交、推送与分支合并）".to_string()
    };
    let deliver_btn = Button::new("board-top-deliver")
        .secondary()
        .with_size(Size::XSmall)
        .icon(LucideIcon::GitCommitHorizontal)
        .label(deliver_label)
        .tooltip(deliver_tip)
        .on_click(cx.listener(|this, _, _, cx| {
            this.open_deliver_modal(
                DeliverScope::from_board_sub_view(this.active_board_sub_view()),
                cx,
            );
        }));

    let all_tasks_done = !tasks.is_empty() && tasks.iter().all(|t| t.status == SwarmTaskStatus::Done);
    let archive_btn = Button::new("board-top-archive")
        .when(all_tasks_done, |b| b.primary())
        .when(!all_tasks_done, |b| b.ghost())
        .with_size(Size::XSmall)
        .icon(LucideIcon::Archive)
        .label("归档收尾")
        .tooltip(if all_tasks_done {
            "全部任务已完成，点击进入独立「归档收尾」弹窗"
        } else {
            "打开独立「归档收尾」弹窗（完结总览、OpenSpec 归档、MR 与 Worktree 清理）"
        })
        .on_click(cx.listener(|this, _, _, cx| {
            this.open_archive_modal(cx);
        }));

    let right = h_flex()
        .flex_shrink_0()
        .gap_1p5()
        .items_center()
        .child(sub_tabs)
        .child(deliver_btn)
        .child(archive_btn);

    h_flex()
        .h(px(ui_tokens::TOOLBAR_H))
        .px_3()
        .gap_2()
        .overflow_hidden()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(left)
        .child(right)
}

fn format_session_button_title(agent_name: &str, display_title: &str) -> String {
    let trimmed = display_title.trim();
    if !trimmed.is_empty() && trimmed != agent_name && trimmed != format!("@{agent_name}") {
        let short: String = trimmed.chars().take(20).collect();
        let ellipsis = if trimmed.chars().count() > 20 {
            "..."
        } else {
            ""
        };
        format!("{short}{ellipsis} ▾")
    } else {
        format!("@{agent_name} ▾")
    }
}

fn format_session_menu_label(agent_name: &str, pid: &str, display_title: &str) -> String {
    let trimmed = display_title.trim();
    if !trimmed.is_empty() && trimmed != agent_name && trimmed != format!("@{agent_name}") {
        let short: String = trimmed.chars().take(24).collect();
        let ellipsis = if trimmed.chars().count() > 24 {
            "..."
        } else {
            ""
        };
        format!("{short}{ellipsis} (@{agent_name})")
    } else {
        format!("@{agent_name} ({pid})")
    }
}

/// 4 个核心主推进按钮包装：旁侧展示截断白盒落点摘要 + Tooltip + `▾` 单次临时微调 Popover
fn render_primary_cta_with_stage_preview(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    slot: StageSlot,
    primary_button: AnyElement,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let (compact_summary, full_tooltip, is_temp_ov) =
        app.resolve_stage_dispatch_preview(ws_id, slot);
    let is_open = app.active_temp_override_popover == Some((ws_id, slot));
    let w_open = cx.weak_entity();
    let w_content = cx.weak_entity();
    let chip_text = if is_temp_ov {
        format!("临时·{compact_summary}")
    } else {
        compact_summary
    };

    let preview_chip = div()
        .id(SharedString::from(format!(
            "stage-preview-chip-{}",
            slot.as_tag()
        )))
        .max_w(px(148.))
        .h(px(22.))
        .px_1p5()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(if is_temp_ov {
            theme.primary.opacity(0.14)
        } else {
            theme.secondary.opacity(0.55)
        })
        .border_1()
        .border_color(if is_temp_ov {
            theme.primary.opacity(0.5)
        } else {
            theme.border
        })
        .text_xs()
        .text_color(if is_temp_ov {
            theme.primary
        } else {
            theme.muted_foreground
        })
        .truncate()
        .tooltip(move |window, cx| Tooltip::new(full_tooltip.clone()).build(window, cx))
        .child(chip_text);

    let mut trigger_btn = Button::new(SharedString::from(format!(
        "stage-temp-override-trigger-{}",
        slot.as_tag()
    )))
    .with_size(Size::XSmall)
    .label("▾")
    .tooltip("单次临时微调落点（仅本次派发生效，不改写全局与工作区配置）");
    if is_temp_ov {
        trigger_btn = trigger_btn.primary();
    } else {
        trigger_btn = trigger_btn.secondary();
    }

    let temp_popover = Popover::new(SharedString::from(format!(
        "stage-temp-override-popover-{}",
        slot.as_tag()
    )))
    .anchor(Anchor::TopRight)
    .p_2p5()
    .w(px(350.))
    .open(is_open)
    .on_open_change(move |open, window, cx| {
        let next = *open;
        if let Some(ent) = w_open.upgrade() {
            ent.update(cx, |this, cx| {
                if next {
                    let init_model = match this.stage_dispatch_override(ws_id, slot) {
                        Some(StageDispatchOverride::TempProvider { model, .. }) => {
                            model.as_deref().unwrap_or("").to_string()
                        }
                        _ => String::new(),
                    };
                    this.temp_stage_model_input.update(cx, |input, cx| {
                        if input.value().as_str() != init_model {
                            input.set_value(&init_model, window, cx);
                        }
                    });
                    this.active_temp_override_popover = Some((ws_id, slot));
                } else if this.active_temp_override_popover == Some((ws_id, slot)) {
                    this.active_temp_override_popover = None;
                }
                cx.notify();
            });
        }
    })
    .trigger(trigger_btn)
    .content(move |_, _, cx| {
        let theme = cx.theme().clone();
        let tokens = ui_tokens::UiTokens::from_theme(&theme);
        let Some(ent) = w_content.upgrade() else {
            return div().into_any_element();
        };
        let app_ref = ent.read(cx);
        let live_ov = app_ref.stage_dispatch_override(ws_id, slot).cloned();
        let live_terms = app_ref.collect_live_stage_snapshots(ws_id);
        let ai_providers: Vec<_> = app_ref
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        let temp_model_input = app_ref.temp_stage_model_input.clone();

        let mut col = v_flex().w_full().gap_2();
        let mut header = h_flex().w_full().justify_between().items_center().child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("单次临时微调（仅本次派发生效）"),
        );
        if live_ov.is_some() {
            let w_clear = w_content.clone();
            header = header.child(
                Button::new(SharedString::from(format!(
                    "temp-ov-clear-{}",
                    slot.as_tag()
                )))
                .ghost()
                .with_size(Size::XSmall)
                .label("恢复默认")
                .on_click(move |_, _, cx| {
                    if let Some(ent) = w_clear.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.clear_stage_dispatch_override(ws_id, slot, cx);
                            this.active_temp_override_popover = None;
                            cx.notify();
                        });
                    }
                }),
            );
        }
        col = col.child(header);

        col = col.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("直连已有在线会话"),
        );
        if live_terms.is_empty() {
            col = col.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(theme.secondary.opacity(0.3))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("当前工作区暂无在线非 Shell 会话"),
            );
        } else {
            let mut sess_list = v_flex().w_full().gap(px(2.));
            for term in live_terms {
                let agent_name = term.agent_name.clone();
                let is_selected = matches!(
                    live_ov.as_ref(),
                    Some(StageDispatchOverride::ExistingSession(n)) if n == &agent_name
                );
                let label = format!("@{} · {}", term.agent_name, term.display_title);
                let sub = term
                    .model
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|m| format!("{} · {}", term.provider_name, m))
                    .unwrap_or_else(|| term.provider_name.clone());
                let w_sess = w_content.clone();
                let agent_for_click = agent_name.clone();
                sess_list = sess_list.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "temp-ov-sess-{}-{}",
                            slot.as_tag(),
                            term.agent_name
                        )))
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .bg(if is_selected {
                            theme.primary.opacity(0.14)
                        } else {
                            theme.transparent
                        })
                        .hover(|s| s.bg(tokens.surface_overlay))
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w_sess.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.set_stage_dispatch_override(
                                        ws_id,
                                        slot,
                                        StageDispatchOverride::ExistingSession(
                                            agent_for_click.clone(),
                                        ),
                                        cx,
                                    );
                                    this.active_temp_override_popover = None;
                                    cx.notify();
                                });
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(if is_selected {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .child(if is_selected {
                                    format!("✓ {sub}")
                                } else {
                                    sub
                                }),
                        ),
                );
            }
            col = col.child(sess_list);
        }

        col = col.child(
            div()
                .mt_1()
                .pt_1p5()
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("临时指定 CLI / 模型（新建干净会话）"),
        );

        let selected_temp_pid = match live_ov.as_ref() {
            Some(StageDispatchOverride::TempProvider { provider_id, .. }) => {
                Some(provider_id.clone())
            }
            _ => None,
        };
        let mut prov_wrap = h_flex().w_full().flex_wrap().gap_1();
        for p in &ai_providers {
            let pid = p.id.clone();
            let pname = p.name.clone();
            let supports_flag = provider_supports_model_flag(p);
            let is_sel = selected_temp_pid.as_deref() == Some(pid.as_str());
            let w_prov = w_content.clone();
            let mut pbtn = Button::new(SharedString::from(format!(
                "temp-ov-prov-{}-{}",
                slot.as_tag(),
                pid
            )))
            .with_size(Size::XSmall)
            .label(pname);
            pbtn = if is_sel {
                pbtn.primary()
            } else {
                pbtn.secondary()
            };
            prov_wrap = prov_wrap.child(pbtn.on_click(move |_, window, cx| {
                if let Some(ent) = w_prov.upgrade() {
                    ent.update(cx, |this, cx| {
                        let cur_model = if supports_flag {
                            let raw = this.temp_stage_model_input.read(cx).value().trim().to_string();
                            (!raw.is_empty()).then_some(raw)
                        } else {
                            this.temp_stage_model_input.update(cx, |input, cx| {
                                if !input.value().is_empty() {
                                    input.set_value("", window, cx);
                                }
                            });
                            None
                        };
                        this.set_stage_dispatch_override(
                            ws_id,
                            slot,
                            StageDispatchOverride::TempProvider {
                                provider_id: pid.clone(),
                                model: cur_model,
                            },
                            cx,
                        );
                    });
                }
            }));
        }
        col = col.child(prov_wrap);

        if let Some(sel_pid) = selected_temp_pid
            && let Some(sel_provider) = ai_providers.iter().find(|p| p.id == sel_pid)
        {
            if provider_supports_model_flag(sel_provider) {
                let native_hint = detect_native_default_model(&sel_provider.id);
                let hint_line = native_hint
                    .as_deref()
                    .map(|m| format!("输入临时模型名（留空使用 CLI 默认: {m}）"))
                    .unwrap_or_else(|| "输入临时模型名（留空使用 CLI 默认配置）".to_string());
                col = col
                    .child(Input::new(&temp_model_input).small())
                    .child(div().text_xs().text_color(theme.muted_foreground).child(hint_line));
            } else {
                col = col.child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(theme.secondary.opacity(0.35))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("该 CLI 未声明 model_flag，将跟随 CLI 默认配置"),
                );
            }
        }

        col.into_any_element()
    });

    h_flex()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .child(primary_button)
        .child(preview_chip)
        .child(temp_popover)
        .into_any_element()
}

/// 看板顶栏轻量「工作区阶段路由 Popover」（替代旧版全局单选会话选择器）
fn render_workspace_stage_routes_popover(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    _theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let has_ws_override = app
        .hub
        .workspace_flow_config(ws_id)
        .stage_agent_routes
        .is_some();
    let trigger_label = if has_ws_override {
        "阶段路由 (工作区覆写) ▾"
    } else {
        "阶段路由 (跟随全局) ▾"
    };
    let w_open = cx.weak_entity();
    let w_content = cx.weak_entity();

    let mut trigger_btn = Button::new("board-stage-routes-trigger")
        .with_size(Size::XSmall)
        .icon(LucideIcon::Layers)
        .label(trigger_label)
        .tooltip("配置当前工作区各阶段 (planning / critic / implement) 的 CLI、模型与会话策略；未单独覆写时继承全局默认");
    if has_ws_override {
        trigger_btn = trigger_btn.outline();
    } else {
        trigger_btn = trigger_btn.secondary();
    }

    Popover::new("board-stage-routes-popover")
        .anchor(Anchor::TopLeft)
        .p_3()
        .w(px(560.))
        .open(app.board_stage_routes_popover_open)
        .on_open_change(move |open, window, cx| {
            let next = *open;
            if let Some(ent) = w_open.upgrade() {
                ent.update(cx, |this, cx| {
                    if next {
                        this.sync_ws_stage_model_inputs(ws_id, window, cx);
                    }
                    if this.board_stage_routes_popover_open != next {
                        this.board_stage_routes_popover_open = next;
                        cx.notify();
                    }
                });
            }
        })
        .trigger(trigger_btn)
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            let Some(ent) = w_content.upgrade() else {
                return div().into_any_element();
            };
            let app_ref = ent.read(cx);
            let ws_override_opt = app_ref.hub.workspace_flow_config(ws_id).stage_agent_routes;
            let effective_routes = app_ref.hub.effective_stage_agent_routes(ws_id);
            let ai_providers: Vec<_> = app_ref
                .plugin_host
                .available_providers()
                .into_iter()
                .filter(|p| p.id != "shell")
                .collect();
            let preferred_name = ai_providers
                .iter()
                .find(|p| p.id == app_ref.selected_provider_id)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| app_ref.selected_provider_id.clone());
            let ws_inputs = app_ref.ws_stage_model_inputs.clone();

            let w_global_btn = w_content.clone();
            let w_reset_btn = w_content.clone();
            let mut header_actions = h_flex().items_center().gap_1().child(
                Button::new("ws-stage-open-global-settings")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Settings)
                    .label("全局默认…")
                    .on_click(move |_, window, cx| {
                        if let Some(ent) = w_global_btn.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.board_stage_routes_popover_open = false;
                                this.open_cli_settings(window, cx);
                            });
                        }
                    }),
            );
            if ws_override_opt.is_some() {
                header_actions = header_actions.child(
                    Button::new("ws-stage-reset-global")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RotateCcw)
                        .label("恢复跟随全局默认")
                        .on_click(move |_, window, cx| {
                            if let Some(ent) = w_reset_btn.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.reset_ws_stage_routes_to_global(ws_id, window, cx);
                                });
                            }
                        }),
                );
            }

            let mut rows_col = v_flex().w_full().gap_2();
            for (idx, slot) in StageSlot::ALL.into_iter().enumerate() {
                let slot_cfg = effective_routes.slot(slot).clone();
                let slot_title = match slot {
                    StageSlot::Planning => "规划 (planning)",
                    StageSlot::Critic => "挑刺审查 (critic)",
                    StageSlot::Implement => "实施 (implement)",
                };
                let effective_provider = app_ref.resolve_stage_effective_provider_for_ui(Some(ws_id), slot);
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

                let w_follow = w_content.clone();
                let mut prov_row = h_flex().w_full().flex_wrap().gap_1();
                let follow_btn = Button::new(SharedString::from(format!(
                    "ws-stage-prov-follow-{}",
                    slot.as_tag()
                )))
                .with_size(Size::XSmall)
                .label(format!("跟随首选 ({preferred_name})"));
                let follow_btn = if slot_cfg.provider_id.is_none() {
                    follow_btn.primary()
                } else {
                    follow_btn.secondary()
                };
                prov_row = prov_row.child(follow_btn.on_click(move |_, window, cx| {
                    if let Some(ent) = w_follow.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.update_ws_stage_slot_provider(ws_id, slot, None, window, cx);
                        });
                    }
                }));

                for p in &ai_providers {
                    let pid = p.id.clone();
                    let pname = p.name.clone();
                    let selected = slot_cfg.provider_id.as_deref() == Some(pid.as_str());
                    let w_p = w_content.clone();
                    let pbtn = Button::new(SharedString::from(format!(
                        "ws-stage-prov-{}-{}",
                        slot.as_tag(),
                        pid
                    )))
                    .with_size(Size::XSmall)
                    .label(pname);
                    let pbtn = if selected {
                        pbtn.primary()
                    } else {
                        pbtn.secondary()
                    };
                    prov_row = prov_row.child(pbtn.on_click(move |_, window, cx| {
                        if let Some(ent) = w_p.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.update_ws_stage_slot_provider(
                                    ws_id,
                                    slot,
                                    Some(pid.clone()),
                                    window,
                                    cx,
                                );
                            });
                        }
                    }));
                }

                let model_control = if supports_model {
                    let hint_node = native_hint
                        .filter(|_| slot_cfg.model.as_deref().is_none_or(|s| s.trim().is_empty()))
                        .map(|h| {
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("默认 {h}"))
                        });
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .child(div().flex_1().child(Input::new(&ws_inputs[idx]).small()))
                        .when_some(hint_node, |this, n| this.child(n))
                        .into_any_element()
                } else {
                    h_flex()
                        .w_full()
                        .h(px(24.))
                        .px_2()
                        .items_center()
                        .rounded_md()
                        .bg(theme.secondary.opacity(0.35))
                        .border_1()
                        .border_color(theme.border.opacity(0.6))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("跟随 CLI 默认配置（未声明 model_flag）")
                        .into_any_element()
                };

                let w_policy = w_content.clone();
                rows_col = rows_col.child(
                    v_flex()
                        .w_full()
                        .p_2()
                        .gap_1p5()
                        .rounded_md()
                        .bg(theme.secondary.opacity(0.35))
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(slot_title),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ws-stage-policy-{}",
                                        slot.as_tag()
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .label(policy_label)
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w_policy.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                this.toggle_ws_stage_slot_policy(ws_id, slot, cx);
                                            });
                                        }
                                    }),
                                ),
                        )
                        .child(prov_row)
                        .child(model_control),
                );
            }

            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(if ws_override_opt.is_some() {
                                    "工作区阶段协同策略（已覆写）"
                                } else {
                                    "工作区阶段协同策略（跟随全局默认）"
                                }),
                        )
                        .child(header_actions),
                )
                .child(rows_col)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("修改任一阶段将自动创建当前工作区覆写并持久化；点击「恢复跟随全局默认」可清空覆写"),
                )
                .into_any_element()
        })
        .into_any_element()
}

/// 看板 AI 派发目标会话选择器（支持复用已有在线会话或新建指定 CLI 会话）
pub(crate) fn render_board_session_selector(
    id: &'static str,
    size: Size,
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    choice: &BoardSessionChoice,
    on_select: impl Fn(&mut ArbiterApp, BoardSessionChoice, &mut Context<ArbiterApp>) + Clone + 'static,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let ai_providers: Vec<(String, String)> = app
        .plugin_host
        .available_providers()
        .into_iter()
        .filter(|p| p.id != "shell")
        .map(|p| (p.id, p.name))
        .collect();
    let live_ai_terms: Vec<(String, String, String)> = app
        .hub
        .workspace_terminals(ws_id)
        .into_iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| (t.agent_name.clone(), t.provider_id.clone(), t.display_title()))
        .collect();

    let default_pid = ai_providers
        .iter()
        .find(|(id, _)| *id == app.selected_provider_id)
        .or_else(|| ai_providers.first())
        .map(|(id, _)| id.clone());

    let effective_choice = match choice {
        BoardSessionChoice::FollowRole => BoardSessionChoice::NewSession(None),
        other => other.clone(),
    };
    let is_new_session = matches!(effective_choice, BoardSessionChoice::NewSession(_));
    let matched_existing = match &effective_choice {
        BoardSessionChoice::Existing(name) => live_ai_terms.iter().find(|(n, _, _)| n == name),
        BoardSessionChoice::FollowRole | BoardSessionChoice::NewSession(_) => None,
    };

    let (btn_icon, btn_label, btn_tip, active_new_pid, active_existing) = match &effective_choice {
        BoardSessionChoice::Existing(name) => {
            if let Some((agent_name, _, display_title)) = matched_existing {
                (
                    LucideIcon::Terminal,
                    format_session_button_title(agent_name, display_title),
                    format!("发往已有会话：{display_title} (@{agent_name})"),
                    None,
                    Some(agent_name.clone()),
                )
            } else {
                (
                    LucideIcon::Terminal,
                    format!("@{name} (离线) ▾"),
                    "指定会话已退出，请改选已有在线会话或新建会话".to_string(),
                    None,
                    None,
                )
            }
        }
        BoardSessionChoice::NewSession(_) | BoardSessionChoice::FollowRole => {
            let pid_opt = match &effective_choice {
                BoardSessionChoice::NewSession(p) => p.as_ref(),
                _ => None,
            };
            let resolved_pid = pid_opt
                .filter(|pid| ai_providers.iter().any(|(id, _)| id == *pid))
                .cloned()
                .or_else(|| default_pid.clone());
            let pname = resolved_pid
                .as_deref()
                .and_then(|pid| ai_providers.iter().find(|(id, _)| id == pid))
                .map(|(_, name)| name.as_str());
            let label = match pname {
                Some(n) => format!("新建会话 ({n}) ▾"),
                None => "新建会话 ▾".to_string(),
            };
            (
                LucideIcon::Plus,
                label,
                "新建会话接收本次指令，不复用已有终端".to_string(),
                resolved_pid,
                None,
            )
        }
    };

    let app_weak = cx.weak_entity();
    Button::new(id)
        .secondary()
        .with_size(size)
        .icon(btn_icon)
        .label(btn_label)
        .tooltip(btn_tip)
        .dropdown_menu(move |mut menu, _, _| {
            for (agent_name, pid, display_title) in &live_ai_terms {
                let checked = active_existing.as_deref() == Some(agent_name.as_str());
                let label = format_session_menu_label(agent_name, pid, display_title);
                let ag_c = agent_name.clone();
                let w = app_weak.clone();
                let cb = on_select.clone();
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w.upgrade() {
                                ent.update(cx, |this, cx| {
                                    cb(this, BoardSessionChoice::Existing(ag_c.clone()), cx);
                                });
                            }
                        }),
                );
            }
            if !live_ai_terms.is_empty() && !ai_providers.is_empty() {
                menu = menu.separator();
            }
            for (pid, pname) in &ai_providers {
                let checked = is_new_session && active_new_pid.as_deref() == Some(pid.as_str());
                let pid_c = pid.clone();
                let w = app_weak.clone();
                let cb = on_select.clone();
                menu = menu.item(
                    PopupMenuItem::new(format!("新建 {pname} 会话"))
                        .checked(checked)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w.upgrade() {
                                ent.update(cx, |this, cx| {
                                    cb(
                                        this,
                                        BoardSessionChoice::NewSession(Some(pid_c.clone())),
                                        cx,
                                    );
                                });
                            }
                        }),
                );
            }
            menu
        })
}

fn bug_kind_label(kind: arbiter_swarm::BugKind) -> &'static str {
    match kind {
        arbiter_swarm::BugKind::Impl => "实现缺陷",
        arbiter_swarm::BugKind::Design => "方案缺陷",
        arbiter_swarm::BugKind::Requirement => "需求缺陷",
        arbiter_swarm::BugKind::Invalid => "非缺陷",
    }
}

/// ③ 任务底部 Bug 列表折叠区：未关闭 Bug 卡片（AI 归因 / 确认改判 / invalid 关闭 / 派发修复 / 验证通过·不通过）
fn render_tasks_bug_fold(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    use arbiter_swarm::BugKind;
    let (bugs, tasks) = app.hub.flow_bugs(ws_id);
    if bugs.is_empty() {
        return None;
    }
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let open_bugs: Vec<_> = bugs.iter().filter(|b| b.closed_at.is_none()).collect();
    let closed_cnt = bugs.len() - open_bugs.len();
    let expanded = app.bug_fold_expanded;
    let app_weak = cx.weak_entity();

    let header = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            Button::new("bug-fold-toggle")
                .ghost()
                .with_size(Size::XSmall)
                .icon(if expanded {
                    LucideIcon::ChevronDown
                } else {
                    LucideIcon::ChevronRight
                })
                .label(format!(
                    "Bug 列表（未关闭 {} · 已关闭 {closed_cnt}）",
                    open_bugs.len()
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.bug_fold_expanded = !this.bug_fold_expanded;
                    cx.notify();
                })),
        )
        .child(
            Button::new("bug-fold-report")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::TriangleAlert)
                .label("提 Bug")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_bug_modal(window, cx);
                })),
        );

    let mut list = v_flex()
        .id("bug-fold-scroll")
        .max_h(px(280.))
        .overflow_y_scroll()
        .gap_2();
    if open_bugs.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无未关闭 Bug"),
        );
    }
    for bug in open_bugs {
        let id = bug.id;
        let stage = arbiter_swarm::bug_stage(bug, &tasks);
        let confirmed = bug.triage.as_ref().is_some_and(|t| t.confirmed);
        let suggested_kind = bug.triage.as_ref().map(|t| t.kind);
        let fix_status = bug
            .fix_task_key
            .as_deref()
            .and_then(|k| tasks.iter().find(|t| t.key == k))
            .map(|t| t.status);
        let stage_tone = match stage {
            "待归因" | "修订中" => &tokens.warning,
            "待验证" => &tokens.success,
            _ => &tokens.info,
        };
        let triage_line = match bug.triage.as_ref() {
            Some(t) => format!(
                "归因：{}（{}）{}",
                bug_kind_label(t.kind),
                if t.confirmed {
                    "已确认"
                } else {
                    "AI 建议·待你确认"
                },
                if t.reason.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", t.reason)
                }
            ),
            None => "归因：尚未归因，可触发 AI 归因或直接手动判定".to_string(),
        };

        // 派发修复禁用原因（hub 同样会拒绝）
        let dispatch_block: Option<&str> = if !confirmed {
            Some("归因未经你确认，不能派发修复")
        } else if bug.revision_pending {
            Some("方案/需求文档修订完成并生成修复任务后才可派发")
        } else if bug.fix_task_key.is_none() {
            Some("尚无修复任务")
        } else if fix_status != Some(SwarmTaskStatus::Todo) {
            Some("修复任务已在进行或已完成")
        } else {
            None
        };

        let w_menu = app_weak.clone();
        let mut actions = h_flex().gap_1p5().items_center().flex_wrap();
        if !confirmed {
            actions = actions
                .child(
                    Button::new(SharedString::from(format!("bug-{id}-triage")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("触发 AI 归因")
                        .tooltip("交给规划槽位对照方案与代码给出归因建议（需你确认后生效）")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.bug_dispatch_triage(id, window, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("bug-{id}-judge")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("确认 / 改判归因 ▾")
                        .dropdown_menu(move |mut menu, _, _| {
                            if let Some(k) = suggested_kind {
                                let w = w_menu.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!(
                                        "确认 AI 建议：{}",
                                        bug_kind_label(k)
                                    ))
                                    .on_click(move |_, window, cx| {
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                if k == BugKind::Invalid {
                                                    this.bug_start_pending_action(
                                                        id,
                                                        BugPendingAction::CloseInvalid,
                                                        window,
                                                        cx,
                                                    );
                                                } else {
                                                    this.bug_confirm_triage(id, k, String::new(), cx);
                                                }
                                            });
                                        }
                                    }),
                                );
                            }
                            for k in [BugKind::Impl, BugKind::Design, BugKind::Requirement] {
                                if Some(k) == suggested_kind {
                                    continue;
                                }
                                let w = w_menu.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("改判为 {}", bug_kind_label(k)))
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.bug_confirm_triage(
                                                        id,
                                                        k,
                                                        format!("用户改判为 {}", bug_kind_label(k)),
                                                        cx,
                                                    );
                                                });
                                            }
                                        }),
                                );
                            }
                            if suggested_kind != Some(BugKind::Invalid) {
                                let w = w_menu.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("判定为非缺陷并关闭（须填原因）").on_click(
                                        move |_, window, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.bug_start_pending_action(
                                                        id,
                                                        BugPendingAction::CloseInvalid,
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
                );
        }
        actions = actions.child(
            Button::new(SharedString::from(format!("bug-{id}-dispatch")))
                .primary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::ArrowRight)
                .label("派发修复")
                .disabled(dispatch_block.is_some())
                .tooltip(dispatch_block.unwrap_or("将修复任务派发给执行终端").to_string())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.bug_dispatch_fix(id, window, cx);
                })),
        );
        if stage == "待验证" {
            actions = actions
                .child(
                    Button::new(SharedString::from(format!("bug-{id}-pass")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::CircleCheck)
                        .label("验证通过")
                        .tooltip("复用任务验收通过：勾选修复任务并关闭 Bug，追加回归用例")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bug_verify_pass(id, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("bug-{id}-fail")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Undo)
                        .label("验证不通过")
                        .tooltip("复用任务打回：须填写意见，修复任务返工")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.bug_start_pending_action(
                                id,
                                BugPendingAction::RejectFix,
                                window,
                                cx,
                            );
                        })),
                );
        }

        let mut card = v_flex()
            .p_2()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("BUG-{id}")),
                    )
                    .child(ui_tokens::status_pill(
                        bug.severity.as_str(),
                        if matches!(
                            bug.severity,
                            arbiter_swarm::BugSeverity::P0 | arbiter_swarm::BugSeverity::P1
                        ) {
                            &tokens.danger
                        } else {
                            &tokens.info
                        },
                    ))
                    .child(ui_tokens::status_pill(stage, stage_tone))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(bug.title.clone()),
                    )
                    .when_some(bug.related_task.clone(), |el, t| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("关联 #{t}")),
                        )
                    })
                    .when_some(bug.fix_task_key.clone(), |el, t| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("修复 #{t}")),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(triage_line),
            )
            .child(actions);
        if bug.revision_pending
            && let Some(t) = bug.triage.as_ref()
        {
            card = card.child(
                div()
                    .text_xs()
                    .text_color(tokens.warning.fg)
                    .child(match t.kind {
                        BugKind::Design => "方案缺陷待修订：请在「② 方案」点击「按 Bug 增量修订方案」",
                        _ => "需求缺陷待修订：请通过「发起需求变更」修订需求并增量重算",
                    }),
            );
            if t.kind != BugKind::Design {
                card = card.child(
                    h_flex().child(
                        Button::new(SharedString::from(format!("bug-{id}-amend-req")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("发起需求变更")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_amend_requirement_modal(window, cx);
                            })),
                    ),
                );
            }
        }
        if let Some((pid, action)) = app.bug_pending_action
            && pid == id
        {
            let (hint, ok_label) = match action {
                BugPendingAction::CloseInvalid => ("判定为非缺陷，填写关闭原因（必填）", "确认关闭"),
                BugPendingAction::RejectFix => ("验证不通过，填写具体打回意见（必填）", "确认打回"),
            };
            card = card.child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(Input::new(&app.bug_reason_input)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("bug-{id}-pending-ok")))
                            .primary()
                            .with_size(Size::XSmall)
                            .label(ok_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.bug_submit_pending_action(window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("bug-{id}-pending-cancel")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bug_pending_action = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        list = list.child(card);
    }

    Some(
        v_flex()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(header)
            .when(expanded, |el| el.child(list))
            .into_any_element(),
    )
}

fn render_tasks_subview(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    terminals: &[std::sync::Arc<ManagedTerminal>],
    snap: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    if cfg.mode != FlowMode::Scratch && cfg.active_change.is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::ListTodo,
                "当前未选择需求变更",
                "请在顶栏下拉框选择已有或分支中的变更，也可点击「+ 新建需求」或切换至「临时任务 (Scratch)」。",
                theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("tasks-nochange-new")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Plus)
                            .label("新建需求")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                            })),
                    )
                    .child(
                        Button::new("tasks-nochange-scratch")
                            .secondary()
                            .with_size(Size::Small)
                            .label("切换至临时任务 (Scratch)")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_flow_to_scratch(cx);
                            })),
                    ),
            )
            .into_any_element();
    }

    let mut groups: Vec<String> = Vec::new();
    for t in tasks {
        if !t.group.is_empty() && !groups.contains(&t.group) {
            groups.push(t.group.clone());
        }
    }
    let app_weak = cx.weak_entity();
    let ai_names: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| t.agent_name.clone())
        .collect();

    // 分组下拉筛选 + 整组派发 + 右侧固定操作区（单行永不溢出）
    let total_tasks_cnt = tasks.len();
    let total_done_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let active_group_filter = app.board_group_filter.clone();
    let group_trigger_label = match active_group_filter.as_deref() {
        Some(grp) => {
            let g_total = tasks.iter().filter(|t| t.group == grp).count();
            let g_done = tasks
                .iter()
                .filter(|t| t.group == grp && t.status == SwarmTaskStatus::Done)
                .count();
            let short = truncate_chars(grp, 18);
            format!("{short} ({g_done}/{g_total}) ▾")
        }
        None => format!("全部分组 ({total_done_cnt}/{total_tasks_cnt}) ▾"),
    };

    let group_rows: Vec<(String, usize, usize, bool)> = groups
        .iter()
        .map(|g| {
            let g_total = tasks.iter().filter(|t| t.group == *g).count();
            let g_done = tasks
                .iter()
                .filter(|t| t.group == *g && t.status == SwarmTaskStatus::Done)
                .count();
            let has_dispatchable = !ai_names.is_empty()
                && tasks.iter().any(|t| {
                    t.group == *g && t.status == SwarmTaskStatus::Todo && !is_task_blocked(t, tasks)
                });
            (g.clone(), g_done, g_total, has_dispatchable)
        })
        .collect();

    let w_grp_open = app_weak.clone();
    let w_grp_list = app_weak.clone();
    let ai_names_for_drop = ai_names.clone();
    let group_dropdown = Popover::new("kanban-group-filter-popover")
        .anchor(Anchor::TopLeft)
        .p_1p5()
        .w(px(460.))
        .open(app.board_tasks_group_dropdown_open)
        .on_open_change(move |open, _, cx| {
            let next = *open;
            if let Some(ent) = w_grp_open.upgrade() {
                ent.update(cx, |this, cx| {
                    if this.board_tasks_group_dropdown_open != next {
                        this.board_tasks_group_dropdown_open = next;
                        cx.notify();
                    }
                });
            }
        })
        .trigger(
            Button::new("kanban-group-filter-trigger")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Layers)
                .label(group_trigger_label)
                .tooltip(
                    active_group_filter
                        .clone()
                        .unwrap_or_else(|| "按分组筛选或整组派发任务".to_string()),
                ),
        )
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            let tokens = ui_tokens::UiTokens::from_theme(&theme);
            let mut list_col = v_flex()
                .id("kanban-group-dropdown-scroll")
                .w_full()
                .max_h(px(320.))
                .overflow_y_scroll()
                .gap(px(2.));

            let all_checked = active_group_filter.is_none();
            let w_all = w_grp_list.clone();
            list_col = list_col.child(
                h_flex()
                    .id("kanban-group-drop-all")
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .items_center()
                    .justify_between()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .bg(if all_checked {
                        tokens.row_active
                    } else {
                        theme.transparent
                    })
                    .hover(move |s| {
                        if all_checked {
                            s.bg(tokens.row_active)
                        } else {
                            s.bg(tokens.row_hover)
                        }
                    })
                    .on_click(cx.listener(move |state, _, window, cx| {
                        state.dismiss(window, cx);
                        if let Some(ent) = w_all.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.board_group_filter = None;
                                this.board_tasks_group_dropdown_open = false;
                                cx.notify();
                            });
                        }
                    }))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(all_checked, |el| {
                                        el.child(
                                            Icon::new(LucideIcon::Check)
                                                .size(px(12.))
                                                .text_color(theme.primary),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(if all_checked {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if all_checked {
                                        theme.primary
                                    } else {
                                        theme.foreground
                                    })
                                    .child(format!("全部分组（全部 {total_tasks_cnt} 项）")),
                            ),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{total_done_cnt}/{total_tasks_cnt}")),
                    ),
            );

            if !group_rows.is_empty() {
                list_col = list_col.child(div().h(px(1.)).my_1().bg(theme.border.opacity(0.6)));
            }

            for (idx, (g_name, g_done, g_total, has_dispatchable)) in
                group_rows.iter().enumerate()
            {
                let checked = active_group_filter.as_deref() == Some(g_name.as_str());
                let g_select = g_name.clone();
                let w_sel = w_grp_list.clone();

                let mut row = h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_1()
                    .py_0p5()
                    .rounded(px(4.))
                    .bg(if checked {
                        tokens.row_active
                    } else {
                        theme.transparent
                    })
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("kanban-group-drop-item-{idx}")))
                            .flex_1()
                            .min_w(px(0.))
                            .px_1()
                            .py_0p5()
                            .gap_1p5()
                            .items_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |s| {
                                if checked {
                                    s.bg(tokens.row_active)
                                } else {
                                    s.bg(tokens.row_hover)
                                }
                            })
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                if let Some(ent) = w_sel.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.board_group_filter = Some(g_select.clone());
                                        this.board_tasks_group_dropdown_open = false;
                                        cx.notify();
                                    });
                                }
                            }))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |el| {
                                        el.child(
                                            Icon::new(LucideIcon::Check)
                                                .size(px(12.))
                                                .text_color(theme.primary),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_xs()
                                    .font_weight(if checked {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(if checked {
                                        theme.primary
                                    } else {
                                        theme.foreground
                                    })
                                    .child(g_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(if *g_total > 0 && *g_done >= *g_total {
                                        tokens.success.fg
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(format!("{g_done}/{g_total}")),
                            ),
                    );

                if *has_dispatchable {
                    let mut dispatch_box = h_flex().flex_shrink_0().gap_1().items_center();
                    for (a_idx, agent) in ai_names_for_drop.iter().enumerate() {
                        let g_disp = g_name.clone();
                        let target = agent.clone();
                        let w_disp = w_grp_list.clone();
                        let btn_lbl = if ai_names_for_drop.len() == 1 {
                            format!("派发整组 -> @{agent}")
                        } else if a_idx == 0 {
                            format!("派发 -> @{agent}")
                        } else {
                            format!("@{agent}")
                        };
                        dispatch_box = dispatch_box.child(
                            Button::new(SharedString::from(format!(
                                "kanban-group-drop-dispatch-{idx}-{a_idx}"
                            )))
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::SendHorizontal)
                            .label(btn_lbl)
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                if let Some(ent) = w_disp.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.board_tasks_group_dropdown_open = false;
                                        this.board_dispatch_group(
                                            g_disp.clone(),
                                            target.clone(),
                                            cx,
                                        );
                                    });
                                }
                            })),
                        );
                    }
                    row = row.child(dispatch_box);
                }

                list_col = list_col.child(row);
            }

            list_col
        });

    let filter_bar = h_flex()
        .w_full()
        .px_3()
        .py_1p5()
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_center()
                .gap_2()
                .child(div().flex_shrink_0().child(group_dropdown)),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .items_center()
                .when(!ai_names.is_empty(), |el| {
                    let w_af = app_weak.clone();
                    let names_c = ai_names.clone();
                    let cur_af = app.board_assignee_filter.clone();
                    let lbl = cur_af
                        .as_deref()
                        .map(|a| format!("@{a}"))
                        .unwrap_or_else(|| "全部执行者".to_string());
                    el.child(
                        Button::new("kanban-assignee-filter")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label(format!("{lbl} ▾"))
                            .dropdown_menu(move |mut menu, _, _| {
                                let w0 = w_af.clone();
                                menu = menu.item(
                                    PopupMenuItem::new("全部执行者")
                                        .checked(cur_af.is_none())
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w0.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.board_assignee_filter = None;
                                                    cx.notify();
                                                });
                                            }
                                        }),
                                );
                                for n in &names_c {
                                    let nc = n.clone();
                                    let w = w_af.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(format!("@{n}"))
                                            .checked(cur_af.as_deref() == Some(n.as_str()))
                                            .on_click(move |_, _, cx| {
                                                if let Some(ent) = w.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.board_assignee_filter =
                                                            Some(nc.clone());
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
                .when(cfg.mode != FlowMode::Scratch, |el| {
                    el.child(
                        Button::new("kanban-report-bug")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::TriangleAlert)
                            .label("提 Bug")
                            .tooltip("提报测试缺陷（支持粘贴截图与文件）")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_bug_modal(window, cx);
                            })),
                    )
                })
                .child(
                    Button::new("kanban-new-task-toggle")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Plus)
                        .label("新建任务")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.board_show_new_task = !this.board_show_new_task;
                            if this.board_show_new_task {
                                this.board_new_task_input
                                    .update(cx, |i, cx| i.focus(window, cx));
                            }
                            cx.notify();
                        })),
                ),
        );

    let filter_area: AnyElement = if app.board_show_new_task {
        v_flex()
            .child(filter_bar)
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(ui_tokens::card_surface_bg(theme))
                    .child(
                        div()
                            .w(px(180.))
                            .child(Input::new(&app.board_new_task_group_input).small()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&app.board_new_task_input).small()),
                    )
                    .child(
                        Button::new("kanban-new-task-submit")
                            .primary()
                            .with_size(Size::Small)
                            .label("添加")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.board_add_task_from_ui(window, cx);
                            })),
                    )
                    .child(
                        Button::new("kanban-new-task-cancel")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.board_show_new_task = false;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    } else {
        filter_bar.into_any_element()
    };

    let filtered: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| {
            app.board_group_filter
                .as_deref()
                .is_none_or(|g| t.group == g)
                && app
                    .board_assignee_filter
                    .as_deref()
                    .is_none_or(|a| t.assignee.as_deref() == Some(a))
        })
        .collect();

    let columns = [
        (SwarmTaskStatus::Todo, "待办", theme.muted_foreground),
        (
            SwarmTaskStatus::Doing,
            "进行中",
            ui_tokens::semantic_info(theme),
        ),
        (
            SwarmTaskStatus::Review,
            "待审查",
            ui_tokens::semantic_warning(theme),
        ),
        (
            SwarmTaskStatus::Done,
            "已完成",
            ui_tokens::semantic_success(theme),
        ),
    ];

    let mut cols_row = h_flex()
        .id("kanban-cols-scroll")
        .size_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .gap_2p5()
        .p_3()
        .overflow_x_scroll();
    for (status, col_title, col_color) in columns {
        let col_tasks: Vec<&FlowTask> = filtered
            .iter()
            .copied()
            .filter(|t| t.status == status)
            .collect();
        let mut list = v_flex()
            .id(SharedString::from(format!("kanban-col-{col_title}")))
            .w_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .flex_1()
            .overflow_y_scroll()
            .gap_2()
            .p_1p5();

        if col_tasks.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("暂无任务"),
            );
        } else {
            for t in &col_tasks {
                let blocked = is_task_blocked(t, tasks);
                let is_sel = app.board_selected_task_key.as_deref() == Some(t.key.as_str());
                list = list.child(render_task_card(
                    app, t, blocked, is_sel, terminals, theme, cx,
                ));
            }
        }

        let col_box = v_flex()
            .flex_1()
            .h_full()
            .min_w(px(240.))
            .min_h(px(0.))
            .overflow_hidden()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(ui_tokens::card_surface_bg(theme))
            .child(
                h_flex()
                    .px_2p5()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(col_color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(col_title),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.))
                            .rounded_full()
                            .bg(col_color.opacity(0.14))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(col_color)
                            .child(col_tasks.len().to_string()),
                    ),
            )
            .child(list);

        cols_row = cols_row.child(col_box);
    }

    let selected_task = app
        .board_selected_task_key
        .as_deref()
        .and_then(|k| tasks.iter().find(|t| t.key == k))
        .cloned();

    let center_area: AnyElement = if let Some(detail_task) = selected_task {
        let detail =
            render_task_detail_drawer(app, cfg, &detail_task, tasks, terminals, snap, theme, cx);
        h_resizable("kanban-detail-split")
            .child(
                resizable_panel()
                    .size_range(px(460.)..Pixels::MAX)
                    .child(div().size_full().overflow_hidden().child(cols_row)),
            )
            .child(
                resizable_panel()
                    .size(px(360.))
                    .size_range(px(300.)..px(560.))
                    .child(
                        div()
                            .size_full()
                            .overflow_hidden()
                            .border_l_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .child(detail),
                    ),
            )
            .into_any_element()
    } else {
        div()
            .size_full()
            .overflow_hidden()
            .child(cols_row)
            .into_any_element()
    };

    let checks = app.hub.flow_checks(ws_id);
    let passed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Passed)
        .count();
    let failed_checks = checks
        .iter()
        .filter(|c| c.status == FlowCheckStatus::Failed)
        .count();
    let pending_checks = checks.len().saturating_sub(passed_checks + failed_checks);
    let repo_names_for_checks: Vec<String> =
        if let Some(spec) = app.active_workspace().and_then(|w| w.worktree_spec().cloned()) {
            let mut names: Vec<String> = spec
                .mounted_repos
                .iter()
                .map(|r| r.repo_name.clone())
                .collect();
            names.dedup();
            names
        } else {
            let mut names: Vec<String> = app
                .repo_git_statuses
                .iter()
                .map(|s| s.repo_name.clone())
                .collect();
            for g in &app.diff_groups {
                if !names.contains(&g.repo_name) {
                    names.push(g.repo_name.clone());
                }
            }
            names
        };
    let checks_fold = render_tasks_checks_fold(
        app,
        ws_id,
        &checks,
        passed_checks,
        failed_checks,
        pending_checks,
        &repo_names_for_checks,
        theme,
        cx,
    );

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(filter_area)
        .child(div().flex_1().min_h(px(0.)).overflow_hidden().child(center_area))
        .when_some(render_tasks_bug_fold(app, ws_id, theme, cx), |el, fold| {
            el.child(fold)
        })
        .child(
            div()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(checks_fold),
        )
        .into_any_element()
}

fn render_manual_complete_confirm_box(
    id_prefix: &str,
    key: &str,
    reasons: &[String],
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let key_confirm = key.to_string();
    let mut box_el = v_flex()
        .p_2()
        .gap_1p5()
        .rounded_sm()
        .border_1()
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
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.warning.fg)
                        .child("确认人工标记完成？"),
                ),
        );
    for reason in reasons {
        box_el = box_el.child(
            div()
                .text_xs()
                .text_color(theme.foreground)
                .child(format!("• {reason}")),
        );
    }
    box_el
        .child(
            h_flex()
                .gap_1p5()
                .justify_end()
                .child(
                    Button::new(SharedString::from(format!("{id_prefix}-cancel-{key}")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .label("取消")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.cancel_manual_complete_task(cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("{id_prefix}-confirm-{key}")))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("确认完成")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.board_manual_complete_task(key_confirm.clone(), cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_task_card(
    app: &ArbiterApp,
    task: &FlowTask,
    blocked: bool,
    is_selected: bool,
    terminals: &[std::sync::Arc<ManagedTerminal>],
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let key = task.key.clone();
    let key_click = key.clone();
    let key_act1 = key.clone();
    let key_act2 = key.clone();
    let key_hint = key.clone();

    let assignee_dot = task.assignee.as_deref().and_then(|name| {
        terminals
            .iter()
            .find(|t| t.agent_name == name && t.is_alive())
            .map(|t| ui_tokens::agent_state_color(t.agent_state(), theme))
    });

    let mut card = v_flex()
        .id(SharedString::from(format!("kanban-card-{key}")))
        .flex_shrink_0()
        .w_full()
        .min_w(px(0.))
        .overflow_hidden()
        .p_2p5()
        .gap_1p5()
        .rounded_md()
        .cursor_pointer()
        .border_1()
        .border_color(if is_selected {
            theme.primary
        } else {
            theme.border
        })
        .bg(if is_selected {
            ui_tokens::active_row_bg(theme)
        } else {
            theme.background
        })
        .hover(|s| s.border_color(theme.primary.opacity(0.6)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.board_selected_task_key = Some(key_click.clone());
            cx.notify();
        }))
        .child(
            h_flex()
                .w_full()
                .min_w(px(0.))
                .justify_between()
                .items_center()
                .gap_1()
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .min_w(px(0.))
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            div()
                                .min_w(px(0.))
                                .max_w_full()
                                .truncate()
                                .px_1p5()
                                .py(px(1.))
                                .rounded_sm()
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("#{key}")),
                        ),
                )
                .when(task.escalated, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded_sm()
                            .bg(ui_tokens::semantic_danger(theme).opacity(0.16))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui_tokens::semantic_danger(theme))
                            .child("需裁决"),
                    )
                })
                .when(!task.escalated && task.review_rounds > 0, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded_sm()
                            .bg(ui_tokens::semantic_warning(theme).opacity(0.16))
                            .text_xs()
                            .text_color(ui_tokens::semantic_warning(theme))
                            .child(format!("R{}", task.review_rounds)),
                    )
                }),
        )
        .when(!task.group.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(task.group.clone()),
            )
        })
        .child(
            div()
                .w_full()
                .min_w(px(0.))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(truncate_chars(&task.title, 96)),
        );

    if blocked {
        let deps_summary = if task.depends_on.len() > 2 {
            format!(
                "等待前置: {}, {} 等 {} 项",
                task.depends_on[0],
                task.depends_on[1],
                task.depends_on.len()
            )
        } else {
            format!("等待前置: {}", task.depends_on.join(", "))
        };
        card = card.child(
            div()
                .w_full()
                .min_w(px(0.))
                .truncate()
                .px_1p5()
                .py(px(1.))
                .rounded_sm()
                .bg(ui_tokens::semantic_warning(theme).opacity(0.14))
                .text_xs()
                .text_color(ui_tokens::semantic_warning(theme))
                .child(deps_summary),
        );
    }

    if !task.note.is_empty() {
        card = card.child(
            div()
                .w_full()
                .min_w(px(0.))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(truncate_chars(&task.note, 80)),
        );
    }

    if task.stop_hook_hint && task.status == SwarmTaskStatus::Doing {
        let assign_name = task.assignee.clone().unwrap_or_else(|| "终端".to_string());
        card = card.child(
            h_flex()
                .w_full()
                .min_w(px(0.))
                .flex_wrap()
                .p_1p5()
                .rounded_sm()
                .justify_between()
                .items_center()
                .gap_1p5()
                .bg(ui_tokens::banner_warning_bg(theme))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_xs()
                        .text_color(ui_tokens::semantic_warning(theme))
                        .child(format!("@{assign_name} 已停止输出")),
                )
                .child(
                    div().flex_shrink_0().child(
                        Button::new(SharedString::from(format!("card-hint-submit-{key_hint}")))
                            .primary()
                            .with_size(Size::XSmall)
                            .label("提交审查")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.board_submit_task(key_hint.clone(), cx);
                            })),
                    ),
                ),
        );
    }

    let mut footer = h_flex()
        .w_full()
        .min_w(px(0.))
        .flex_wrap()
        .justify_between()
        .items_center()
        .gap_1()
        .pt_0p5()
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .min_w(px(64.))
                .flex_1()
                .overflow_hidden()
                .when_some(assignee_dot, |el, dot| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(dot),
                    )
                })
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{}{}",
                            task.assignee
                                .as_deref()
                                .map(|a| format!("@{a}"))
                                .unwrap_or_else(|| "待分配".to_string()),
                            task.reviewer
                                .as_deref()
                                .map(|r| format!(" → @{r}"))
                                .unwrap_or_default()
                        )),
                ),
        );

    let key_done = key.clone();
    let act_btn: Option<AnyElement> = match task.status {
        SwarmTaskStatus::Todo => Some(
            h_flex()
                .flex_wrap()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("card-dispatch-{key_act1}")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Play)
                        .label("派发")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.board_dispatch_task(key_act1.clone(), None, window, cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("card-manual-done-{key_done}")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("标记完成")
                        .tooltip("人工标记任务为完成并勾选 tasks.md")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.request_manual_complete_task(key_done.clone(), cx);
                        })),
                )
                .into_any_element(),
        ),
        SwarmTaskStatus::Doing => {
            let mut row = h_flex().flex_wrap().items_center().flex_shrink_0().gap_1();
            if !task.stop_hook_hint {
                row = row.child(
                    Button::new(SharedString::from(format!("card-submit-{key_act1}")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("提交审查")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.board_submit_task(key_act1.clone(), cx);
                        })),
                );
            }
            row = row.child(
                Button::new(SharedString::from(format!("card-manual-done-{key_done}")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .label("标记完成")
                    .tooltip("人工标记任务为完成并勾选 tasks.md")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.request_manual_complete_task(key_done.clone(), cx);
                    })),
            );
            Some(row.into_any_element())
        }
        SwarmTaskStatus::Review => Some(
            h_flex()
                .flex_wrap()
                .items_center()
                .flex_shrink_0()
                .gap_1()
                .child(
                    Button::new(SharedString::from(format!("card-pass-{key_act1}")))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("通过")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.board_approve_task(key_act1.clone(), cx);
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("card-open-reject-{key_act2}")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Undo2)
                        .label("打回")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.board_selected_task_key = Some(key_act2.clone());
                            this.board_reject_input
                                .update(cx, |i, cx| i.focus(window, cx));
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("card-manual-done-{key_done}")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("标记完成")
                        .tooltip("人工标记任务为完成并勾选 tasks.md")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.request_manual_complete_task(key_done.clone(), cx);
                        })),
                )
                .into_any_element(),
        ),
        SwarmTaskStatus::Done => None,
    };

    if let Some((confirm_key, reasons)) = &app.confirming_manual_complete_task
        && confirm_key == &key
        && task.status != SwarmTaskStatus::Done
    {
        card = card.child(render_manual_complete_confirm_box(
            "card-manual-complete",
            &key,
            reasons,
            theme,
            cx,
        ));
    }

    if let Some(btn) = act_btn {
        footer = footer.child(btn);
    }
    card.child(footer)
}

#[allow(clippy::too_many_arguments)]
fn render_task_detail_drawer(
    app: &ArbiterApp,
    cfg: &WorkspaceFlowConfig,
    task: &FlowTask,
    all_tasks: &[FlowTask],
    terminals: &[std::sync::Arc<ManagedTerminal>],
    snap: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let key = task.key.clone();
    let key_edit = key.clone();
    let key_del = key.clone();
    let key_pass = key.clone();
    let key_reject = key.clone();
    let key_dispatch = key.clone();
    let key_submit = key.clone();
    let title_edit = task.title.clone();
    let is_editing = app.board_editing_task_key.as_deref() == Some(key.as_str());

    let app_weak = cx.weak_entity();
    let ai_names: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| t.agent_name.clone())
        .collect();

    let mut body = v_flex()
        .id("task-detail-scroll")
        .flex_1()
        .overflow_y_scroll()
        .p_3()
        .gap_3();

    // 标题与编辑
    if is_editing {
        body = body.child(
            v_flex()
                .gap_1p5()
                .child(Input::new(&app.board_edit_task_input).small())
                .child(
                    h_flex()
                        .gap_1()
                        .justify_end()
                        .child(
                            Button::new("detail-edit-cancel")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_editing_task_key = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("detail-edit-save")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("保存")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.board_save_edit_task(window, cx);
                                })),
                        ),
                ),
        );
    } else {
        body = body.child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(task.title.clone()),
                )
                .when(!task.group.is_empty(), |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("分组: {}", task.group)),
                    )
                }),
        );
    }

    // 指派与审查人选择 + 依赖设置
    let w_assign = app_weak.clone();
    let k_assign = key.clone();
    let names_a = ai_names.clone();
    let cur_assign = task.assignee.clone();

    let w_rev = app_weak.clone();
    let k_rev = key.clone();
    let names_r = ai_names.clone();
    let cur_rev = task.reviewer.clone();

    let meta_box = v_flex()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("执行者"),
                )
                .child(
                    Button::new("detail-assignee-picker")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(format!(
                            "{} ▾",
                            cur_assign
                                .as_deref()
                                .map(|a| format!("@{a}"))
                                .unwrap_or_else(|| "待分配".to_string())
                        ))
                        .dropdown_menu(move |mut menu, _, _| {
                            for n in &names_a {
                                let nc = n.clone();
                                let w = w_assign.clone();
                                let kc = k_assign.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("@{n}"))
                                        .checked(cur_assign.as_deref() == Some(n.as_str()))
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    if let Some(ws_id) = this.active_workspace_id {
                                                        let _ = this.hub.flow_update_task_meta(
                                                            ws_id,
                                                            &kc,
                                                            Some(nc.clone()),
                                                            None,
                                                            None,
                                                        );
                                                        cx.notify();
                                                    }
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
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("审查者"),
                )
                .child(
                    Button::new("detail-reviewer-picker")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label(format!(
                            "{} ▾",
                            cur_rev
                                .as_deref()
                                .map(|r| format!("@{r}"))
                                .unwrap_or_else(|| "无独立审查".to_string())
                        ))
                        .dropdown_menu(move |mut menu, _, _| {
                            let w0 = w_rev.clone();
                            let k0 = k_rev.clone();
                            menu = menu.item(
                                PopupMenuItem::new("无独立审查")
                                    .checked(cur_rev.is_none())
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w0.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                if let Some(ws_id) = this.active_workspace_id {
                                                    let _ = this.hub.flow_update_task_meta(
                                                        ws_id,
                                                        &k0,
                                                        None,
                                                        Some(String::new()),
                                                        None,
                                                    );
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    }),
                            );
                            for n in &names_r {
                                let nc = n.clone();
                                let w = w_rev.clone();
                                let kc = k_rev.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("@{n}"))
                                        .checked(cur_rev.as_deref() == Some(n.as_str()))
                                        .on_click(move |_, _, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    if let Some(ws_id) = this.active_workspace_id {
                                                        let _ = this.hub.flow_update_task_meta(
                                                            ws_id,
                                                            &kc,
                                                            None,
                                                            Some(nc.clone()),
                                                            None,
                                                        );
                                                        cx.notify();
                                                    }
                                                });
                                            }
                                        }),
                                );
                            }
                            menu
                        }),
                ),
        )
        .child({
            let other_keys: Vec<String> = all_tasks
                .iter()
                .filter(|t| t.key != key)
                .map(|t| t.key.clone())
                .take(10)
                .collect();
            let mut dep_row = h_flex().gap_1().flex_wrap().items_center().child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("前置依赖:"),
            );
            if other_keys.is_empty() {
                dep_row = dep_row.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("无"),
                );
            } else {
                for dk in other_keys {
                    let active = task.depends_on.contains(&dk);
                    let mut next_deps = task.depends_on.clone();
                    if active {
                        next_deps.retain(|x| x != &dk);
                    } else {
                        next_deps.push(dk.clone());
                    }
                    let k_dep = key.clone();
                    dep_row = dep_row.child(
                        Button::new(SharedString::from(format!("detail-dep-{dk}")))
                            .with_size(Size::XSmall)
                            .label(format!("#{dk}"))
                            .when(active, |b| b.primary())
                            .when(!active, |b| b.ghost())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ws_id) = this.active_workspace_id {
                                    let _ = this.hub.flow_update_task_meta(
                                        ws_id,
                                        &k_dep,
                                        None,
                                        None,
                                        Some(next_deps.clone()),
                                    );
                                    cx.notify();
                                }
                            })),
                    );
                }
            }
            dep_row
        });
    body = body.child(meta_box);

    // 关联规范参考（specs / design）
    if cfg.mode != FlowMode::Scratch
        && let Some(sp) = snap
    {
        let ref_arts: Vec<_> = sp
            .artifacts
            .iter()
            .filter(|a| (a.id == "specs" || a.id == "design") && a.exists)
            .collect();
        if !ref_arts.is_empty() {
            let mut ref_box = v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("关联规范摘要"),
                );
            for a in ref_arts {
                let p_opt = a.resolved_path.clone();
                ref_box =
                    ref_box.child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(a.label.clone()),
                            )
                            .when_some(p_opt, |el, p| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "detail-ref-open-{}",
                                        a.id
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ExternalLink)
                                    .label("打开")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.jump_to_file_location(&p, 1, 1, window, cx);
                                    })),
                                )
                            }),
                    );
                if let Some(ex) = &a.preview_text {
                    ref_box = ref_box.child(
                        div()
                            .p_1p5()
                            .rounded_sm()
                            .bg(ui_tokens::card_surface_bg(theme))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(ex.clone()),
                    );
                }
            }
            body = body.child(ref_box);
        }
    }

    // 工作区 Git 变动文件（直达 Diff 并绑定打回目标）
    let mut git_box = v_flex()
        .p_2p5()
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("工作区变动文件"),
                )
                .child(
                    Button::new("detail-refresh-diff")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_diffs(cx);
                        })),
                ),
        );
    if app.diff_groups.is_empty() {
        git_box = git_box.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无未提交变更（可点击右上刷新）"),
        );
    } else {
        for g in &app.diff_groups {
            for (fidx, f) in g.files.iter().take(12).enumerate() {
                let rn = g.repo_name.clone();
                let rp = g.repo_path.clone();
                let rel = f.rel_path.clone();
                let tk = key.clone();
                let is_rev = task.status == SwarmTaskStatus::Review;
                git_box = git_box.child(
                    h_flex()
                        .id(SharedString::from(format!("detail-diff-{rn}-{fidx}")))
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .justify_between()
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_rev {
                                this.diff_reject_task_key = Some(tk.clone());
                            }
                            this.code_sub_mode = CodeSubMode::Changes;
                            this.switch_main_tab(MainTab::Code, false, cx);
                            this.open_diff_file(rn.clone(), rp.clone(), rel.clone(), cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!("[{}] {}", f.kind.badge(), f.rel_path)),
                        )
                        .child(
                            Icon::new(LucideIcon::ExternalLink)
                                .size(px(11.))
                                .text_color(theme.muted_foreground),
                        ),
                );
            }
        }
    }
    body = body.child(git_box);

    if !task.findings.is_empty() {
        let mut f_box = v_flex()
            .p_2p5()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(format!("Review Findings ({})", task.findings.len())),
            );
        for (fidx, f) in task.findings.iter().enumerate() {
            let f_color = if f.resolved {
                ui_tokens::semantic_success(theme)
            } else {
                ui_tokens::semantic_warning(theme)
            };
            let loc = if f.repo.is_empty() {
                format!("{}:{}", f.file, f.line)
            } else {
                format!("{}/{}:{}", f.repo, f.file, f.line)
            };
            let comment = f.comment.clone();
            let repo_opt = (!f.repo.is_empty()).then_some(f.repo.clone());
            let file_str = f.file.clone();
            let line_num = f.line.max(1);
            f_box = f_box.child(
                v_flex()
                    .id(SharedString::from(format!("detail-finding-{fidx}")))
                    .p_1p5()
                    .gap_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(ui_tokens::card_surface_bg(theme))
                    .hover(|s| s.bg(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(ws) = this.active_workspace()
                            && let Some(proj) = this.active_project()
                        {
                            let base = repo_opt
                                .as_deref()
                                .and_then(|rn| {
                                    ws.worktree_spec()
                                        .and_then(|s| s.mounted_repos.iter().find(|r| r.repo_name == rn))
                                        .map(|r| r.worktree_path.clone())
                                        .or_else(|| proj.find_repo(rn).map(|r| r.abs_path.clone()))
                                })
                                .unwrap_or_else(|| ws.effective_dir(&proj).to_path_buf());
                            let target = base.join(&file_str);
                            if target.is_file() {
                                this.jump_to_file_location(&target, line_num, 1, window, cx);
                            }
                        }
                    }))
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(f_color)
                                    .child(format!("[{}] {loc}", f.severity)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(f_color)
                                    .child(if f.resolved { "已解决" } else { "待处理" }),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(comment),
                    ),
            );
        }
        body = body.child(f_box);
    }

    // 验收与打回操作区
    let mut action_box = v_flex()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("流程推进与审查验收"),
        );

    if task.escalated {
        let key_esc_pass = key.clone();
        let key_esc_cont = key.clone();
        action_box = action_box.child(
            v_flex()
                .p_2()
                .gap_1p5()
                .rounded_sm()
                .bg(ui_tokens::banner_danger_bg(theme))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui_tokens::semantic_danger(theme))
                        .child("自动审查已超轮次上限，请人工裁决"),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("detail-esc-pass")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("拍板通过")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(key_esc_pass.clone(), true, cx);
                                })),
                        )
                        .child(
                            Button::new("detail-esc-continue")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("重置轮次继续改")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(key_esc_cont.clone(), false, cx);
                                })),
                        ),
                ),
        );
    }

    let key_manual_done = key.clone();
    match task.status {
        SwarmTaskStatus::Todo => {
            action_box = action_box.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("detail-act-dispatch")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Play)
                            .label("派发给实现终端")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.board_dispatch_task(key_dispatch.clone(), None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("detail-act-manual-done")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Check)
                            .label("标记完成")
                            .tooltip("人工标记任务为完成并勾选 tasks.md")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_manual_complete_task(key_manual_done.clone(), cx);
                            })),
                    ),
            );
        }
        SwarmTaskStatus::Doing => {
            let w_swap = app_weak.clone();
            let k_swap = key.clone();
            let names_swap = ai_names.clone();
            let cur_asg = task.assignee.clone();
            action_box = action_box.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .flex_wrap()
                    .child(
                        Button::new("detail-act-submit")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::SendHorizontal)
                            .label("提交审查")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_submit_task(key_submit.clone(), cx);
                            })),
                    )
                    .when(names_swap.len() > 1, |el| {
                        el.child(
                            Button::new("detail-act-hotswap")
                                .secondary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::RotateCw)
                                .label("热转交 ▾")
                                .dropdown_menu(move |mut menu, _, _| {
                                    for n in &names_swap {
                                        if cur_asg.as_deref() == Some(n.as_str()) {
                                            continue;
                                        }
                                        let target = n.clone();
                                        let kc = k_swap.clone();
                                        let w = w_swap.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(format!("转交给 @{n} 接力"))
                                                .on_click(move |_, _, cx| {
                                                    if let Some(ent) = w.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.board_hot_swap_task(
                                                                kc.clone(),
                                                                target.clone(),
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
                    })
                    .child(
                        Button::new("detail-act-manual-done")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Check)
                            .label("标记完成")
                            .tooltip("人工标记任务为完成并勾选 tasks.md")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_manual_complete_task(key_manual_done.clone(), cx);
                            })),
                    ),
            );
        }
        SwarmTaskStatus::Review => {
            action_box = action_box
                .child(Input::new(&app.board_reject_input).small())
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("detail-act-approve")
                                .primary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Check)
                                .label("通过并勾选")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_approve_task(key_pass.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("detail-act-reject")
                                .secondary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Undo2)
                                .label("打回修改")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_reject_task_from_ui(key_reject.clone(), window, cx);
                                })),
                        )
                        .child(
                            Button::new("detail-act-manual-done")
                                .ghost()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Check)
                                .label("标记完成")
                                .tooltip("人工跳过常规验收阻断，直接标记任务为完成并勾选 tasks.md")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_manual_complete_task(key_manual_done.clone(), cx);
                                })),
                        ),
                );
        }
        SwarmTaskStatus::Done => {
            let key_reopen = key.clone();
            action_box = action_box
                .child(
                    div()
                        .text_xs()
                        .text_color(ui_tokens::semantic_success(theme))
                        .child("该任务已通过验收并完成"),
                )
                .child(Input::new(&app.board_reject_input).small())
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("detail-act-reopen-todo")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RotateCcw)
                                .label("重开回待办")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_reopen_task(key_reopen.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("detail-act-reopen")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Undo2)
                                .label("带意见打回")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_reject_task_from_ui(key_reject.clone(), window, cx);
                                })),
                        ),
                );
        }
    }
    if let Some((confirm_key, reasons)) = &app.confirming_manual_complete_task
        && confirm_key == &key
        && task.status != SwarmTaskStatus::Done
    {
        action_box = action_box.child(render_manual_complete_confirm_box(
            "detail-manual-complete",
            &key,
            reasons,
            theme,
            cx,
        ));
    }
    body = body.child(action_box);

    // 流转历史
    if !task.history.is_empty() {
        let mut hist_box = v_flex()
            .p_2p5()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(format!("流转历史 ({})", task.history.len())),
            );
        for ev in task.history.iter().rev().take(15) {
            hist_box = hist_box.child(
                h_flex()
                    .gap_1p5()
                    .items_start()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(format!("@{}", ev.actor)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("[{}] {}", ev.kind, ev.note)),
                    ),
            );
        }
        body = body.child(hist_box);
    }

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(
            h_flex()
                .px_3()
                .py_2()
                .justify_between()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(format!("任务详情 #{key}")),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .child(
                            Button::new("detail-edit-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Pencil)
                                .tooltip("编辑任务文案")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_begin_edit_task(
                                        key_edit.clone(),
                                        title_edit.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("detail-delete-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Trash)
                                .tooltip("删除任务")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_delete_task(key_del.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("detail-close-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_selected_task_key = None;
                                    this.board_editing_task_key = None;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(body)
}

fn render_unpromoted_discovery_banner(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let rec = app.board_discovery_history.get(&ws_id).and_then(|list| {
        list.iter()
            .find(|r| r.promoted_change.is_none() && r.status == "ready")
            .or_else(|| list.iter().find(|r| r.promoted_change.is_none()))
    })?;
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let rid = rec.id.clone();
    let title = rec
        .final_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if rec.title.trim().is_empty() {
                "最近只读孵化需求".to_string()
            } else {
                rec.title.clone()
            }
        });
    let doc_path = rec
        .result_file
        .as_ref()
        .filter(|p| p.is_file())
        .cloned()
        .or_else(|| rec.prompt_file.clone());
    let status_lbl = if rec.status == "ready" {
        "已定型待转正"
    } else {
        "最近孵化记录"
    };
    let slug_hint = rec
        .suggested_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" · {s}"))
        .unwrap_or_default();

    Some(
        h_flex()
            .flex_shrink_0()
            .px_3()
            .py_2()
            .gap_2()
            .items_center()
            .justify_between()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(ui_tokens::card_surface_bg(theme))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_2()
                    .items_center()
                    .child(ui_tokens::status_pill(
                        status_lbl,
                        if rec.status == "ready" {
                            &tokens.info
                        } else {
                            &tokens.purple
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .truncate()
                            .child(format!("{title}{slug_hint}")),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1p5()
                    .items_center()
                    .when_some(doc_path, |el, p| {
                        el.child(
                            Button::new("req-banner-view-discovery")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::FileText)
                                .label("查看结果")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_file_for_editing(&p, 1, 1, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("req-banner-quick-promote")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ArrowRight)
                            .label("一键转正")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.quick_promote_discovery_now(&rid, window, cx);
                            })),
                    ),
            )
            .into_any_element(),
    )
}

/// ① 需求工作台（产品 / 业务 / 开发共用）：版本与历史变更简述、外部漂移提示、需求变/拍板与 proposal.md 只读预览
fn render_requirement_subview(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    snap_opt: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let discovery_banner = render_unpromoted_discovery_banner(app, ws_id, theme, cx);
    if cfg.mode == FlowMode::Scratch || cfg.active_change.is_none() {
        return v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .when_some(discovery_banner, |el, b| el.child(b))
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(ui_tokens::empty_state_view(
                        LucideIcon::FileText,
                        "当前未选择需求变更",
                        "请在顶栏下拉框选择已有变更或分支中的变更，也可以点击「+ 新建需求」发起孵化与创建。",
                        theme,
                    ))
                    .child(
                        Button::new("req-nochange-new")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Plus)
                            .label("新建需求")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                            })),
                    ),
            )
            .into_any_element();
    }
    let Some(snap) = snap_opt else {
        if app.openspec_loading {
            return v_flex()
                .size_full()
                .p_4()
                .gap_3()
                .when_some(discovery_banner, |el, b| el.child(b))
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .child(ui_tokens::empty_state_view(
                            LucideIcon::RefreshCw,
                            "正在加载 OpenSpec 规范目录…",
                            "正在异步读取工作区 OpenSpec 规范与变更快照，请稍候。",
                            theme,
                        )),
                )
                .into_any_element();
        }
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "尚未加载 OpenSpec 规范目录",
                "可初始化工作区 OpenSpec 目录，或点击「+ 新建需求」进行需求孵化与变更创建。",
                theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("req-empty-new")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Plus)
                            .label("新建需求")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                            })),
                    )
                    .child(
                        Button::new("req-empty-init")
                            .secondary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::FolderPlus)
                            .label("在工作区初始化 OpenSpec")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.init_openspec_in_workspace(cx);
                            })),
                    ),
            )
            .into_any_element();
    };

    let (Some(spec_root), Some(slug)) = (snap.spec_root.as_ref(), snap.selected_change.as_ref())
    else {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "暂无活跃需求变更",
                "点击「+ 新建需求」发起只读孵化或直接创建变更，也可在顶栏下拉框切换已有变更。",
                theme,
            ))
            .child(
                Button::new("req-nochange-new")
                    .primary()
                    .with_size(Size::Small)
                    .icon(LucideIcon::Plus)
                    .label("+ 新建需求")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_req_modal(NewRequirementMode::Incubate, window, cx);
                    })),
            )
            .into_any_element();
    };

    let prop_path = resolve_proposal_path(spec_root, slug, Some(snap));
    let prop_exists = prop_path.is_file();
    let proposal_content = if prop_exists {
        fs::read_to_string(&prop_path).unwrap_or_default()
    } else {
        String::new()
    };
    let vinfo = parse_proposal_version_header(&proposal_content);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let display_version = overlay.proposal_version.max(vinfo.version).max(1);
    let display_title = app.resolve_change_display_title(Some(spec_root.as_path()), slug);
    let tokens = ui_tokens::UiTokens::from_theme(theme);

    let page = v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .p_4()
        .gap_3();

    let mut header_col = v_flex().flex_shrink_0().gap_3();
    if let Some(banner) = discovery_banner {
        header_col = header_col.child(banner);
    }

    // 1. 版本与变更简述卡片
    let mut ver_card = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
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
                        .flex_wrap()
                        .child(
                            Icon::new(LucideIcon::BookOpen)
                                .size(px(14.))
                                .text_color(theme.primary),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(display_title.clone()),
                        )
                        .when(display_title != *slug, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(theme.secondary)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(slug.clone()),
                            )
                        })
                        .child(ui_tokens::status_pill(
                            format!("当前版本 v{display_version}"),
                            &tokens.info,
                        )),
                )
                .child(
                    Button::new("req-drift-refresh")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .label(if app.external_drift_probing {
                            "探测中..."
                        } else {
                            "刷新规范漂移"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check_external_proposal_drift(true, cx);
                        })),
                ),
        );

    let mut merged_history: Vec<(String, String)> = Vec::new();
    let mut covered_versions = std::collections::HashSet::new();
    for amend in &cfg.amendments {
        let badge = if amend.proposal_version > 0 {
            covered_versions.insert(amend.proposal_version);
            format!("v{}", amend.proposal_version)
        } else {
            format!("Rev {}", amend.revision)
        };
        let summary = crate::state::extract_amend_short_summary(&amend.reason);
        merged_history.push((badge, summary));
    }
    for (ver, desc) in &vinfo.history {
        if !covered_versions.contains(ver) {
            merged_history.push((format!("v{ver}"), desc.clone()));
        }
    }

    if !merged_history.is_empty() {
        let mut hist_col = v_flex()
            .id("req-ver-history-scroll")
            .max_h(px(110.))
            .overflow_y_scroll()
            .gap_1();
        for (badge, desc) in &merged_history {
            hist_col = hist_col.child(
                h_flex()
                    .gap_1p5()
                    .items_start()
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .py(px(1.))
                            .rounded_sm()
                            .bg(theme.secondary)
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(badge.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(desc.clone()),
                    ),
            );
        }
        ver_card = ver_card.child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child("历史变更简述"),
                )
                .child(hist_col),
        );
    }
    header_col = header_col.child(ver_card);

    // 3. 需求工作台动作条（探索进行态与需求漂移提示已统一收口至顶部 4 步流程条）
    let open_prop_path = prop_path.clone();
    let action_bar = h_flex()
        .px_3()
        .py_2()
        .gap_2()
        .items_center()
        .justify_between()
        .flex_wrap()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    Button::new("req-amend-btn")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::GitBranch)
                        .label("发起需求变更")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_amend_requirement_modal(window, cx);
                        })),
                )
                .child(
                    Button::new("req-finalize-proposal-btn")
                        .secondary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::FileCheck)
                        .label("拍板生成/更新完整需求文档")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.finalize_discovery_to_proposal(None, window, cx);
                        })),
                ),
        )
        .when(prop_exists, |el| {
            el.child(
                Button::new("req-open-editor-btn")
                    .ghost()
                    .with_size(Size::Small)
                    .icon(LucideIcon::ExternalLink)
                    .label("编辑器中打开 proposal.md")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump_to_file_location(&open_prop_path, 1, 1, window, cx);
                    })),
            )
        });
    header_col = header_col.child(action_bar);

    // 4. proposal.md 只读 Markdown 预览卡片（固定头部 + 弹性铺满底部，内部 TextView 原生滚动与划选复制）
    let preview_card = v_flex()
        .flex_1()
        .min_h(px(0.))
        .min_w(px(0.))
        .w_full()
        .rounded_lg()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .overflow_hidden()
        .child(
            h_flex()
                .flex_shrink_0()
                .px_3p5()
                .py_2()
                .justify_between()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("需求文档预览 (proposal.md)"),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(prop_path.display().to_string()),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .w_full()
                .overflow_hidden()
                .child(if proposal_content.trim().is_empty() {
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("当前变更尚未生成 proposal.md，可点击上方「拍板生成/更新完整需求文档」或「发起需求变更」。")
                        .into_any_element()
                } else {
                    crate::code_view::render_rich_doc_preview(
                        SharedString::from(format!("board-req-proposal-md-{}", prop_path.display())),
                        &prop_path,
                        proposal_content,
                        theme,
                        cx,
                    )
                    .into_any_element()
                }),
        );

    page.child(header_col).child(preview_card).into_any_element()
}

fn artifact_file_metas(art: &OpenSpecArtifactItem) -> Vec<OpenSpecArtifactFileMeta> {
    if !art.file_metas.is_empty() {
        return art.file_metas.clone();
    }
    let fallback_rel = |p: &std::path::Path| -> String {
        p.file_name()
            .and_then(|s| s.to_str())
            .map(ToString::to_string)
            .unwrap_or_else(|| p.display().to_string())
    };
    if !art.all_files.is_empty() {
        art.all_files
            .iter()
            .map(|p| OpenSpecArtifactFileMeta {
                path: p.clone(),
                repo_name: None,
                rel_path: fallback_rel(p),
            })
            .collect()
    } else if let Some(p) = &art.resolved_path {
        vec![OpenSpecArtifactFileMeta {
            path: p.clone(),
            repo_name: None,
            rel_path: fallback_rel(p),
        }]
    } else {
        Vec::new()
    }
}

fn resolve_active_artifact_file(
    art: &OpenSpecArtifactItem,
    selected: Option<&PathBuf>,
) -> Option<PathBuf> {
    selected
        .filter(|p| {
            art.all_files.contains(*p)
                || art.file_metas.iter().any(|m| &m.path == *p)
                || art.resolved_path.as_ref() == Some(*p)
        })
        .cloned()
        .or_else(|| art.all_files.first().cloned())
        .or_else(|| art.file_metas.first().map(|m| m.path.clone()))
        .or_else(|| art.resolved_path.clone())
}

/// ② 技术方案工作台（仅开发角色）：版本漂移提醒、外部漂移同步、多仓主仓选择、方案/协议/任务/自测生成与校验报告
fn render_design_subview(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    snap_opt: Option<&OpenSpecWorkspaceSnapshot>,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    if cfg.mode == FlowMode::Scratch || cfg.active_change.is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("请先在顶栏选择一个 OpenSpec 变更，或点击「+ 新建需求」发起规划"),
            )
            .into_any_element();
    }
    let Some(snap) = snap_opt else {
        if app.openspec_loading {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(ui_tokens::empty_state_view(
                    LucideIcon::RefreshCw,
                    "正在加载 OpenSpec 规范目录…",
                    "正在异步读取工作区 OpenSpec 规范与变更快照，请稍候。",
                    theme,
                ))
                .into_any_element();
        }
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("尚未加载 OpenSpec 规范目录"),
            )
            .child(
                Button::new("art-empty-init")
                    .primary()
                    .with_size(Size::Small)
                    .icon(LucideIcon::FolderPlus)
                    .label("在工作区初始化 OpenSpec")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.init_openspec_in_workspace(cx);
                    })),
            )
            .into_any_element();
    };

    if snap.spec_root.is_none() || snap.selected_change.is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("请先在顶栏选择一个 OpenSpec 变更，或点击「+ 新建需求」发起规划"),
            )
            .into_any_element();
    }

    let selected_id = app
        .board_selected_artifact_id
        .clone()
        .filter(|id| id != "proposal")
        .or_else(|| {
            snap.artifacts
                .iter()
                .find(|a| a.id != "proposal" && a.exists)
                .map(|a| a.id.clone())
        })
        .or_else(|| {
            snap.artifacts
                .iter()
                .find(|a| a.id != "proposal")
                .map(|a| a.id.clone())
        })
        .or_else(|| snap.artifacts.first().map(|a| a.id.clone()));

    let sel_art = selected_id
        .as_deref()
        .and_then(|id| snap.artifacts.iter().find(|a| a.id == id));
    let active_art_file = sel_art.and_then(|art| {
        resolve_active_artifact_file(art, app.board_selected_artifact_file.as_ref())
    });

    let mut left_list = v_flex()
        .id("board-artifacts-list")
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .gap_2();

    // Worktree 工作区：② 方案左侧常驻「涉及仓库」紧凑卡片 + AI 仓库范围诊断建议卡片
    let ws_opt = app.active_workspace();
    if let Some(ws) = ws_opt.as_ref().filter(|w| w.is_worktree())
        && let Some(wt_spec) = ws.worktree_spec().cloned()
    {
        let tokens = ui_tokens::UiTokens::from_theme(theme);
        let biz_entries = wt_spec.business_repos();
        let biz_names: Vec<String> = biz_entries.iter().map(|r| r.repo_name.clone()).collect();
        let ref_names = wt_spec.ref_repos.clone();
        let cur_primary = wt_spec
            .resolved_primary_repo()
            .or_else(|| biz_names.first().cloned());

        let mut scope_card = v_flex()
            .p_2()
            .gap_1p5()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(ui_tokens::card_surface_bg(theme))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                Icon::new(LucideIcon::Layers)
                                    .size(px(12.))
                                    .text_color(theme.primary),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "涉及仓库 ({} 业务 · {} 参考)",
                                        biz_names.len(),
                                        ref_names.len()
                                    )),
                            ),
                    )
                    .child(
                        Button::new("design-toggle-repo-adjust")
                            .secondary()
                            .with_size(Size::XSmall)
                            .label(if app.show_design_repo_adjust_popover {
                                "收起调整"
                            } else {
                                "调整子仓"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_design_repo_adjust_popover =
                                    !this.show_design_repo_adjust_popover;
                                cx.notify();
                            })),
                    ),
            );

        if biz_names.is_empty() {
            scope_card = scope_card.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(tokens.warning.border)
                    .bg(tokens.warning.bg)
                    .text_xs()
                    .text_color(tokens.warning.fg)
                    .child("当前未挂载任何业务子仓，请点击「调整子仓」挂载后再规划"),
            );
        } else {
            let mut tags_row = h_flex().flex_wrap().gap_1();
            for rname in &biz_names {
                let is_prim = cur_primary.as_deref() == Some(rname.as_str());
                tags_row = tags_row.child(
                    h_flex()
                        .px_1p5()
                        .py_0p5()
                        .gap_1()
                        .items_center()
                        .rounded_sm()
                        .border_1()
                        .border_color(if is_prim {
                            theme.primary.opacity(0.5)
                        } else {
                            theme.border
                        })
                        .bg(if is_prim {
                            theme.primary.opacity(0.1)
                        } else {
                            theme.secondary
                        })
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if is_prim {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_prim {
                                    theme.primary
                                } else {
                                    theme.foreground
                                })
                                .child(if is_prim && biz_names.len() >= 2 {
                                    format!("★ {rname}")
                                } else {
                                    rname.clone()
                                }),
                        ),
                );
            }
            for rref in &ref_names {
                tags_row = tags_row.child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("参考: {rref}")),
                );
            }
            scope_card = scope_card.child(tags_row);

            if biz_names.len() >= 2 {
                let prim_label = cur_primary
                    .clone()
                    .unwrap_or_else(|| biz_names[0].clone());
                let cur_p_cmp = prim_label.clone();
                let w_prim = cx.weak_entity();
                let prim_choices = biz_names.clone();
                scope_card = scope_card.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("全局方案主仓"),
                        )
                        .child(
                            Button::new("board-primary-repo-select")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Star)
                                .label(format!("主仓: {prim_label} ▾"))
                                .tooltip("多业务子仓时选定主仓，全局技术方案 overall-design.md 将落盘在主仓下")
                                .dropdown_menu(move |mut menu, _, _| {
                                    for rname in &prim_choices {
                                        let checked = rname == &cur_p_cmp;
                                        let r_c = rname.clone();
                                        let w = w_prim.clone();
                                        menu = menu.item(
                                            PopupMenuItem::new(rname.clone())
                                                .checked(checked)
                                                .on_click(move |_, _, cx| {
                                                    if let Some(ent) = w.upgrade() {
                                                        ent.update(cx, |this, cx| {
                                                            this.set_active_worktree_primary_repo(
                                                                r_c.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        ),
                );
            }
        }

        if app.show_design_repo_adjust_popover
            && let Some(project) = app.active_project()
        {
            let spec_hub_name = project
                .spec_hub
                .as_ref()
                .and_then(|h| h.repo_name.as_deref());
            let mut adjust_box = v_flex()
                .p_1p5()
                .gap_1()
                .rounded_sm()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background);

            for repo in &project.discovered_repos {
                if spec_hub_name == Some(repo.name.as_str())
                    || wt_spec
                        .mounted_repos
                        .iter()
                        .any(|m| m.is_spec_hub && m.origin_repo_path == repo.abs_path)
                {
                    continue;
                }
                let rname = repo.name.clone();
                let is_biz = biz_names.contains(&rname);
                let is_ref = ref_names.contains(&rname);
                let is_busy = app.is_repo_op_busy(ws_id, &rname);
                let mut row = h_flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(if is_busy {
                                format!("{rname} (处理中)")
                            } else if is_biz {
                                format!("{rname} [业务]")
                            } else if is_ref {
                                format!("{rname} [参考]")
                            } else {
                                rname.clone()
                            }),
                    );
                if is_biz {
                    let r_ref = rname.clone();
                    let r_un = rname.clone();
                    row = row
                        .child(
                            Button::new(SharedString::from(format!("adj-to-ref-{rname}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("转参考")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.convert_sub_repo_to_ref(
                                        ws_id,
                                        r_ref.clone(),
                                        None,
                                        None,
                                        false,
                                        None,
                                        Some(window.window_handle()),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("adj-unmount-{rname}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("卸载")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.unmount_sub_repo_ex(
                                        ws_id,
                                        r_un.clone(),
                                        false,
                                        false,
                                        None,
                                        None,
                                        false,
                                        None,
                                        Some(window.window_handle()),
                                        cx,
                                    );
                                })),
                        );
                } else if is_ref {
                    let r_m = rname.clone();
                    let r_ur = rname.clone();
                    row = row
                        .child(
                            Button::new(SharedString::from(format!("adj-ref-mount-{rname}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("挂载")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.mount_sub_repos_batch(
                                        ws_id,
                                        vec![r_m.clone()],
                                        None,
                                        false,
                                        None,
                                        None,
                                        Some(window.window_handle()),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("adj-rm-ref-{rname}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("取消参考")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_worktree_ref_repo_action(ws_id, r_ur.clone(), cx);
                                })),
                        );
                } else {
                    let r_m = rname.clone();
                    let r_ar = rname.clone();
                    row = row
                        .child(
                            Button::new(SharedString::from(format!("adj-mount-{rname}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("挂载")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.mount_sub_repos_batch(
                                        ws_id,
                                        vec![r_m.clone()],
                                        None,
                                        false,
                                        None,
                                        None,
                                        Some(window.window_handle()),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("adj-set-ref-{rname}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(is_busy)
                                .label("设为参考")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.add_worktree_ref_repo_action(
                                        ws_id,
                                        r_ar.clone(),
                                        None,
                                        false,
                                        None,
                                        window,
                                        cx,
                                    );
                                })),
                        );
                }
                adjust_box = adjust_box.child(row);
            }
            scope_card = scope_card.child(adjust_box);
        }

        scope_card = scope_card.child(
            h_flex()
                .pt_1()
                .border_t_1()
                .border_color(theme.border)
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    Switch::new("design-auto-mount-missing-switch")
                        .checked(cfg.auto_mount_missing_repos)
                        .label("自动补充漏选仓")
                        .on_change(cx.listener(move |this, next: &bool, _, cx| {
                            this.toggle_auto_mount_missing_repos(ws_id, *next, cx);
                        })),
                )
                .child(
                    div()
                        .id("design-auto-mount-hint")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .tooltip(|window, cx| {
                            Tooltip::new("开启后 AI 若确认漏选必须改代码的业务仓，将自动挂载并继续一次出齐方案；关闭则暂停等您确认")
                                .build(window, cx)
                        })
                        .child(if cfg.auto_mount_missing_repos {
                            "自动挂载"
                        } else {
                            "手动确认"
                        }),
                ),
        );
        left_list = left_list.child(scope_card);

        let overlay_sug = app.hub.flow_get_overlay(ws_id);
        let visible_sugs = visible_repo_scope_suggestions(&overlay_sug.repo_scope_suggestions);
        if !visible_sugs.is_empty() {
            let pending_paused_count = overlay_sug
                .repo_scope_suggestions
                .iter()
                .filter(|s| s.status == RepoScopeSuggestionStatus::Pending && s.paused_planning)
                .count();
            let mut sug_card = v_flex()
                .p_2()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(if pending_paused_count > 0 {
                    tokens.warning.border
                } else {
                    theme.border
                })
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(if pending_paused_count > 0 {
                                    format!("仓库范围建议 (待确认 {pending_paused_count})")
                                } else {
                                    "仓库范围建议".to_string()
                                }),
                        )
                        .when(pending_paused_count > 0, |el| {
                            el.child(
                                Button::new("design-resume-paused-planning")
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .disabled(app.is_ws_repo_op_busy(ws_id))
                                    .icon(LucideIcon::Play)
                                    .label("立即按当前范围续跑")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.resume_paused_planning_now(ws_id, window, cx);
                                    })),
                            )
                        }),
                );

            for sug in visible_sugs {
                let sid = sug.id.clone();
                let rname = sug.repo_name.clone();
                let paused = sug.paused_planning;
                let src_agent = sug.source_agent.clone();
                let is_pending = sug.status == RepoScopeSuggestionStatus::Pending;
                let busy = app.is_repo_op_busy(ws_id, &rname);
                let kind_label = match sug.kind {
                    RepoScopeSuggestionKind::Missing => "漏选业务仓",
                    RepoScopeSuggestionKind::AutoMounted => "已自动补充",
                    RepoScopeSuggestionKind::Reference => "参考仓建议",
                    RepoScopeSuggestionKind::Redundant => "冗余子仓",
                };
                let status_label = match sug.status {
                    RepoScopeSuggestionStatus::Pending if paused => "待确认·已暂停",
                    RepoScopeSuggestionStatus::Pending => "待处理",
                    RepoScopeSuggestionStatus::Applied => "已挂载应用",
                    RepoScopeSuggestionStatus::ConvertedToRef => "已设为参考仓",
                    RepoScopeSuggestionStatus::Reverted => "已撤销",
                    RepoScopeSuggestionStatus::Dismissed => "已忽略",
                };

                let mut item_box = v_flex()
                    .p_1p5()
                    .gap_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(format!("{rname} · {kind_label}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if is_pending && paused {
                                        tokens.warning.fg
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(status_label),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(sug.reason.clone()),
                    );

                if is_pending {
                    let mut btn_row = h_flex().flex_wrap().gap_1();
                    match sug.kind {
                        RepoScopeSuggestionKind::Missing => {
                            let sid1 = sid.clone();
                            let rn1 = rname.clone();
                            let sa1 = src_agent.clone();
                            let sid2 = sid.clone();
                            let rn2 = rname.clone();
                            let sa2 = src_agent.clone();
                            let sid3 = sid.clone();
                            let sa3 = src_agent.clone();
                            btn_row = btn_row
                                .child(
                                    Button::new(SharedString::from(format!("sug-mount-{sid}")))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label(if busy { "处理中" } else { "挂载" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_repo_scope_suggestion_mount(
                                                ws_id,
                                                sid1.clone(),
                                                rn1.clone(),
                                                paused,
                                                sa1.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-ref-{sid}")))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("设为参考")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_repo_scope_suggestion_ref(
                                                ws_id,
                                                sid2.clone(),
                                                rn2.clone(),
                                                paused,
                                                sa2.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-dismiss-{sid}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("忽略")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.dismiss_repo_scope_suggestion(
                                                ws_id,
                                                sid3.clone(),
                                                paused,
                                                sa3.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                );
                        }
                        RepoScopeSuggestionKind::AutoMounted => {
                            let sid1 = sid.clone();
                            let sid2 = sid.clone();
                            let rn2 = rname.clone();
                            btn_row = btn_row
                                .child(
                                    Button::new(SharedString::from(format!("sug-keep-{sid}")))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("保留")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.acknowledge_repo_scope_suggestion(
                                                ws_id,
                                                sid1.clone(),
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-revert-{sid}")))
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label(if busy { "处理中" } else { "撤销卸载" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.revert_auto_mounted_suggestion(
                                                ws_id,
                                                sid2.clone(),
                                                rn2.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                );
                        }
                        RepoScopeSuggestionKind::Reference => {
                            let sid1 = sid.clone();
                            let rn1 = rname.clone();
                            let sa1 = src_agent.clone();
                            let sid2 = sid.clone();
                            let rn2 = rname.clone();
                            let sa2 = src_agent.clone();
                            let sid3 = sid.clone();
                            let sa3 = src_agent.clone();
                            btn_row = btn_row
                                .child(
                                    Button::new(SharedString::from(format!("sug-setref-{sid}")))
                                        .primary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("设为参考")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_repo_scope_suggestion_ref(
                                                ws_id,
                                                sid1.clone(),
                                                rn1.clone(),
                                                paused,
                                                sa1.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-tomount-{sid}")))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label(if busy { "处理中" } else { "改为挂载" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_repo_scope_suggestion_mount(
                                                ws_id,
                                                sid2.clone(),
                                                rn2.clone(),
                                                paused,
                                                sa2.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-refdim-{sid}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("忽略")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.dismiss_repo_scope_suggestion(
                                                ws_id,
                                                sid3.clone(),
                                                paused,
                                                sa3.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                );
                        }
                        RepoScopeSuggestionKind::Redundant => {
                            let sid1 = sid.clone();
                            let rn1 = rname.clone();
                            let sa1 = src_agent.clone();
                            let sid2 = sid.clone();
                            let rn2 = rname.clone();
                            let sa2 = src_agent.clone();
                            let sid3 = sid.clone();
                            let sa3 = src_agent.clone();
                            btn_row = btn_row
                                .child(
                                    Button::new(SharedString::from(format!("sug-rm-{sid}")))
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label(if busy { "处理中" } else { "移出 Worktree" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.remove_redundant_repo_suggestion(
                                                ws_id,
                                                sid1.clone(),
                                                rn1.clone(),
                                                false,
                                                paused,
                                                sa1.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-tref-{sid}")))
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("转为参考")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.remove_redundant_repo_suggestion(
                                                ws_id,
                                                sid2.clone(),
                                                rn2.clone(),
                                                true,
                                                paused,
                                                sa2.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("sug-redkeep-{sid}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .disabled(busy)
                                        .label("保留")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.dismiss_repo_scope_suggestion(
                                                ws_id,
                                                sid3.clone(),
                                                paused,
                                                sa3.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                );
                        }
                    }
                    item_box = item_box.child(btn_row);
                }

                sug_card = sug_card.child(item_box);
            }

            left_list = left_list.child(sug_card);
        }
    }

    let has_existing_plan = snap.artifacts.iter().any(|a| a.id != "proposal" && a.exists);
    if has_existing_plan {
        let w_regen = cx.weak_entity();
        let w_regen_act = cx.weak_entity();
        let regen_popover = Popover::new("board-design-regen-popover")
            .anchor(Anchor::TopRight)
            .p_1p5()
            .w(px(230.))
            .open(app.board_design_regen_menu_open)
            .on_open_change(move |open, _, cx| {
                let next = *open;
                if let Some(ent) = w_regen.upgrade() {
                    ent.update(cx, |this, cx| {
                        if this.board_design_regen_menu_open != next {
                            this.board_design_regen_menu_open = next;
                            cx.notify();
                        }
                    });
                }
            })
            .trigger(
                Button::new("art-bundle-regen-menu")
                    .secondary()
                    .w_full()
                    .with_size(Size::Small)
                    .icon(LucideIcon::Ellipsis)
                    .label("方案生成选项（含全量重生成）")
                    .tooltip("更多方案生成选项（含全量覆盖重新生成）"),
            )
            .content(move |_, _, cx| {
                let theme = cx.theme().clone();
                let w_act = w_regen_act.clone();
                v_flex()
                    .gap_1()
                    .child(
                        Button::new("art-bundle-full-regen")
                            .ghost()
                            .with_size(Size::XSmall)
                            .w_full()
                            .icon(LucideIcon::RotateCw)
                            .label("全量重新生成（需二次确认）")
                            .on_click(cx.listener(move |state, _, window, cx| {
                                state.dismiss(window, cx);
                                if let Some(ent) = w_act.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.board_design_regen_menu_open = false;
                                        this.show_full_regenerate_confirm_modal = true;
                                        cx.notify();
                                    });
                                }
                            })),
                    )
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("将覆写现有 design/specs/tasks/test-plan"),
                    )
            });

        left_list = left_list.child(regen_popover);
    }

    for art in &snap.artifacts {
        if art.id == "proposal" {
            continue;
        }
        let color = if art.skipped {
            theme.muted_foreground
        } else {
            match art.status {
                OpenSpecArtifactStatus::Done => ui_tokens::semantic_success(theme),
                OpenSpecArtifactStatus::Ready => ui_tokens::semantic_info(theme),
                OpenSpecArtifactStatus::Blocked => theme.muted_foreground,
            }
        };
        let aid = art.id.clone();
        let aid_card = art.id.clone();
        let aid_ai = art.id.clone();
        let is_sel = selected_id.as_deref() == Some(art.id.as_str());
        let art_metas = artifact_file_metas(art);
        let art_valid_files: Vec<PathBuf> = art_metas.iter().map(|m| m.path.clone()).collect();
        let art_first_file = art_valid_files
            .first()
            .cloned()
            .or_else(|| art.resolved_path.clone());
        let art_open_target = if is_sel {
            active_art_file.clone().or_else(|| art_first_file.clone())
        } else {
            art_first_file.clone()
        };
        let mut node = v_flex()
            .id(SharedString::from(format!("board-art-node-{aid}")))
            .min_w(px(0.))
            .p_2p5()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .border_1()
            .border_color(if is_sel { theme.primary } else { theme.border })
            .bg(if is_sel {
                ui_tokens::active_row_bg(theme)
            } else {
                theme.background
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.board_selected_artifact_id = Some(aid_card.clone());
                let keep_cur = this
                    .board_selected_artifact_file
                    .as_ref()
                    .is_some_and(|p| art_valid_files.contains(p));
                if !keep_cur {
                    this.board_selected_artifact_file = art_first_file.clone();
                }
                cx.notify();
            }))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(art.label.clone()),
                            ),
                    )
                    .child(div().text_xs().text_color(color).child(if art.skipped {
                        "已跳过"
                    } else {
                        art.status.label()
                    })),
            )
            .when(!art.requires.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("前置依赖: {}", art.requires.join(", "))),
                )
            });

        if !art.skipped {
            let mut row_btns = h_flex().gap_1();
            if art.exists
                && let Some(p) = art_open_target.filter(|p| p.is_file())
            {
                row_btns = row_btns.child(
                    Button::new(SharedString::from(format!("board-art-edit-{}", art.id)))
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("编辑器打开")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.jump_to_file_location(&p, 1, 1, window, cx);
                        })),
                );
            }
            row_btns = row_btns.child(
                Button::new(SharedString::from(format!("board-art-ai-{}", art.id)))
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Sparkles)
                    .label(if art.exists { "AI 修订" } else { "AI 撰写" })
                    .when(!art.exists, |b| b.primary())
                    .when(art.exists, |b| b.ghost())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.dispatch_openspec_phase_to_ai(aid_ai.clone(), window, cx);
                    })),
            );
            node = node.child(row_btns);
        }

        if !art_metas.is_empty() {
            let tokens = ui_tokens::UiTokens::from_theme(theme);
            let mut file_col = v_flex().min_w(px(0.)).gap_1();
            for (i, meta) in art_metas.iter().enumerate() {
                let fp_c = meta.path.clone();
                let aid_file = aid.clone();
                let is_file_sel = is_sel && active_art_file.as_ref() == Some(&meta.path);
                let rel_label = if meta.rel_path.is_empty() {
                    meta.path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| meta.path.display().to_string())
                } else {
                    meta.rel_path.clone()
                };
                let full_tip = meta.path.display().to_string();
                file_col = file_col.child(
                    h_flex()
                        .id(SharedString::from(format!("board-art-sub-{}-{i}", art.id)))
                        .px_1p5()
                        .py_1()
                        .gap_1()
                        .items_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if is_file_sel {
                            theme.primary
                        } else {
                            theme.border.opacity(0.6)
                        })
                        .bg(if is_file_sel {
                            tokens.row_active
                        } else {
                            theme.background
                        })
                        .hover(move |s| {
                            if is_file_sel {
                                s.bg(tokens.row_active)
                            } else {
                                s.bg(tokens.row_hover)
                            }
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(full_tip.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.board_selected_artifact_id = Some(aid_file.clone());
                            this.board_selected_artifact_file = Some(fp_c.clone());
                            cx.notify();
                        }))
                        .when_some(meta.repo_name.clone(), |el, rn| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1()
                                    .py(px(1.))
                                    .rounded_sm()
                                    .bg(theme.primary.opacity(0.12))
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .child(format!("[{rn}]")),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if is_file_sel {
                                    theme.primary
                                } else {
                                    theme.foreground
                                })
                                .child(rel_label),
                        ),
                );
            }
            node = node.child(file_col);
        }

        left_list = left_list.child(node);
    }

    let is_validating = app.busy_validate_ws.contains(&ws_id);
    if let Some(val_rep) = app.active_validate_report() {
        let rep_color = if val_rep.ok {
            ui_tokens::semantic_success(theme)
        } else {
            ui_tokens::semantic_danger(theme)
        };
        let warn_c = ui_tokens::semantic_warning(theme);
        left_list = left_list.child(
            v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(rep_color.opacity(0.38))
                .bg(if val_rep.ok {
                    ui_tokens::card_surface_bg(theme)
                } else {
                    ui_tokens::banner_danger_bg(theme)
                })
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_1p5()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    Icon::new(if val_rep.ok {
                                        LucideIcon::CircleCheck
                                    } else {
                                        LucideIcon::CircleAlert
                                    })
                                    .size(px(13.))
                                    .text_color(rep_color),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rep_color)
                                        .child(if val_rep.ok {
                                            "校验通过"
                                        } else {
                                            "校验未通过"
                                        }),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("board-validate-rerun")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::RefreshCw)
                                        .label(if is_validating { "校验中..." } else { "重新校验" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !is_validating {
                                                this.validate_openspec_action(cx);
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("board-validate-fix")
                                        .with_size(Size::XSmall)
                                        .when(!val_rep.ok, |b| b.primary())
                                        .when(val_rep.ok, |b| b.ghost())
                                        .icon(LucideIcon::Sparkles)
                                        .label("派给规划修复")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let Some(ws_id) = this.active_workspace_id else {
                                                return;
                                            };
                                            let Some(rep) = this
                                                .active_validate_report()
                                                .map(|r| r.report.clone())
                                            else {
                                                this.set_notice(true, "暂无可用的校验报告", cx);
                                                return;
                                            };
                                            let msg = format!(
                                                "[OpenSpec 校验报告，请根据问题修复规范]\n{rep}\n修复后请执行 `arbiter-ctl spec validate` 验证。"
                                            );
                                            let captured_override = this
                                                .stage_dispatch_override(
                                                    ws_id,
                                                    StageSlot::Planning,
                                                )
                                                .cloned();
                                            let Some((planner, newly_spawned)) = this
                                                .resolve_stage_dispatch_terminal(
                                                    ws_id,
                                                    StageSlot::Planning,
                                                    captured_override.as_ref(),
                                                    window,
                                                    cx,
                                                )
                                            else {
                                                return;
                                            };
                                            match this
                                                .hub
                                                .dispatch_human_message(ws_id, &planner, msg)
                                            {
                                                Ok(()) => {
                                                    this.clear_stage_dispatch_override(
                                                        ws_id,
                                                        StageSlot::Planning,
                                                        cx,
                                                    );
                                                    if newly_spawned {
                                                        this.active_tab = MainTab::Swarm;
                                                        this.activate_workspace_terminal(
                                                            ws_id,
                                                            Some(planner.clone()),
                                                        );
                                                        let fh = this.ensure_terminal_focus_handle(
                                                            ws_id, &planner, cx,
                                                        );
                                                        fh.focus(window, cx);
                                                        this.set_notice(
                                                            false,
                                                            format!("已自动启动 @{planner} 并排队派发校验修复任务（CLI 就绪后自动开始）"),
                                                            cx,
                                                        );
                                                    } else {
                                                        this.set_notice(
                                                            false,
                                                            format!("已派发校验修复任务给 @{planner}"),
                                                            cx,
                                                        );
                                                    }
                                                }
                                                Err(e) => this.set_notice(
                                                    true,
                                                    format!("派发失败: {e:#}"),
                                                    cx,
                                                ),
                                            }
                                        })),
                                ),
                        ),
                )
                .when(val_rep.stale, |el| {
                    el.child(
                        h_flex()
                            .px_2()
                            .py_1()
                            .gap_1()
                            .items_center()
                            .rounded_sm()
                            .border_1()
                            .border_color(warn_c.opacity(0.4))
                            .bg(ui_tokens::banner_warning_bg(theme))
                            .child(
                                Icon::new(LucideIcon::TriangleAlert)
                                    .size(px(12.))
                                    .text_color(warn_c),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(warn_c)
                                    .child("规范内容已变更，需重新校验"),
                            ),
                    )
                })
                .child(
                    div()
                        .p_2()
                        .rounded_sm()
                        .bg(theme.background)
                        .border_1()
                        .border_color(theme.border)
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(val_rep.report.clone()),
                ),
        );
    } else {
        left_list = left_list.child(
            h_flex()
                .p_2p5()
                .justify_between()
                .items_center()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("OpenSpec 规范校验"),
                )
                .child(
                    Button::new("board-validate-run")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::FileCheck)
                        .label(if is_validating { "校验中..." } else { "立即校验" })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !is_validating {
                                this.validate_openspec_action(cx);
                            }
                        })),
                ),
        );
    }

    let right_preview: AnyElement = if let Some(art) = sel_art {
        let metas = artifact_file_metas(art);
        let active_file = active_art_file.clone();
        let active_meta = active_file
            .as_ref()
            .and_then(|af| metas.iter().find(|m| &m.path == af));
        let active_repo = active_meta.and_then(|m| m.repo_name.clone());
        let active_rel = active_file.as_ref().map(|af| {
            active_meta
                .map(|m| m.rel_path.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    af.file_name()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| af.display().to_string())
                })
        });
        let active_full_tip = active_file.as_ref().map(|af| af.display().to_string());
        let file_content = active_file
            .as_ref()
            .filter(|p| p.is_file())
            .and_then(|p| fs::read_to_string(p).ok());
        let open_path = active_file.clone();

        let mut pane = v_flex()
            .size_full()
            .min_w(px(0.))
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px_4()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(art.label.clone()),
                            )
                            .when_some(active_repo, |el, rn| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded_sm()
                                        .bg(theme.primary.opacity(0.12))
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .child(format!("[{rn}]")),
                                )
                            })
                            .when_some(active_rel, |el, rel| {
                                let tip = active_full_tip.clone().unwrap_or_else(|| rel.clone());
                                el.child(
                                    div()
                                        .id("board-art-active-file-path")
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                        .child(rel),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1p5()
                            .items_center()
                            .when_some(open_path.filter(|p| p.is_file()), |el, p| {
                                el.child(
                                    Button::new("board-art-preview-open")
                                        .secondary()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::ExternalLink)
                                        .label("在编辑器中打开")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.jump_to_file_location(&p, 1, 1, window, cx);
                                        })),
                                )
                            }),
                    ),
            );

        if metas.len() > 1 {
            let tokens = ui_tokens::UiTokens::from_theme(theme);
            let mut tabs_bar = h_flex()
                .flex_shrink_0()
                .px_4()
                .py_1p5()
                .gap_1p5()
                .flex_wrap()
                .items_center()
                .border_b_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme));
            for (idx, meta) in metas.iter().enumerate() {
                let is_tab_sel = active_file.as_ref() == Some(&meta.path);
                let fp_tab = meta.path.clone();
                let aid_tab = art.id.clone();
                let tip_tab = meta.path.display().to_string();
                let rel_txt = if meta.rel_path.is_empty() {
                    meta.path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| meta.path.display().to_string())
                } else {
                    meta.rel_path.clone()
                };
                tabs_bar = tabs_bar.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "board-art-file-tab-{}-{idx}",
                            art.id
                        )))
                        .px_2()
                        .py_0p5()
                        .gap_1()
                        .items_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if is_tab_sel {
                            theme.primary
                        } else {
                            theme.border.opacity(0.7)
                        })
                        .bg(if is_tab_sel {
                            tokens.row_active
                        } else {
                            theme.background
                        })
                        .hover(move |s| {
                            if is_tab_sel {
                                s.bg(tokens.row_active)
                            } else {
                                s.bg(tokens.row_hover)
                            }
                        })
                        .tooltip(move |window, cx| {
                            Tooltip::new(tip_tab.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_selected_artifact_id = Some(aid_tab.clone());
                            this.board_selected_artifact_file = Some(fp_tab.clone());
                            cx.notify();
                        }))
                        .when_some(meta.repo_name.clone(), |el, rn| {
                            el.child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .child(format!("[{rn}]")),
                            )
                        })
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(if is_tab_sel {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_tab_sel {
                                    theme.primary
                                } else {
                                    theme.foreground
                                })
                                .child(rel_txt),
                        ),
                );
            }
            pane = pane.child(tabs_bar);
        }

        let preview_body: AnyElement = match (active_file.as_ref(), file_content) {
            (Some(af), Some(txt)) if !txt.trim().is_empty() => {
                crate::code_view::render_rich_doc_preview(
                    SharedString::from(format!("board-art-preview-{}", af.display())),
                    af,
                    txt,
                    theme,
                    cx,
                )
                .into_any_element()
            }
            (Some(_), Some(_)) => div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前文件暂无内容。")
                .into_any_element(),
            _ => div()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if art.skipped {
                    "当前为轻量变更模式，已声明跳过 specs 编写。"
                } else {
                    "该工件尚未生成，可点击左侧「AI 撰写」自动生成。"
                })
                .into_any_element(),
        };

        pane.child(
            div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .w_full()
                .overflow_hidden()
                .child(preview_body),
        )
        .into_any_element()
    } else {
        div().into_any_element()
    };

    let split = h_resizable("board-artifacts-split")
        .child(
            resizable_panel()
                .size(px(320.))
                .size_range(px(260.)..px(480.))
                .child(
                    div()
                        .size_full()
                        .overflow_hidden()
                        .border_r_1()
                        .border_color(theme.border)
                        .bg(theme.sidebar)
                        .child(left_list),
                ),
        )
        .child(
            resizable_panel()
                .size_range(px(360.)..Pixels::MAX)
                .child(right_preview),
        );

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let mut page = v_flex().size_full();

    if let Some(confirm) = app
        .pending_repo_remove_confirm
        .as_ref()
        .filter(|c| c.ws_id == ws_id)
    {
        let files_preview = if confirm.files.is_empty() {
            confirm.change_rel_dir.clone()
        } else {
            confirm.files.join("、")
        };
        page = page.child(
            h_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.warning.fg)
                                .child(format!(
                                    "子仓库 {} 下仅含已生成 OpenSpec 方案文档，是否清理并移除？",
                                    confirm.repo_name
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("待清理内容: {files_preview}")),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .child(
                            Button::new("design-confirm-repo-remove")
                                .danger()
                                .with_size(Size::XSmall)
                                .label("确认清理并移除")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_pending_repo_remove(window, cx);
                                })),
                        )
                        .child(
                            Button::new("design-cancel-repo-remove")
                                .outline()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_pending_repo_remove(cx);
                                })),
                        ),
                ),
        );
    }

    if let Some(prompt) = app
        .plan_precheck_prompt
        .as_ref()
        .filter(|p| p.ws_id == ws_id)
    {
        let any_busy = app.is_ws_repo_op_busy(ws_id);
        let mut cands_row = h_flex().flex_wrap().gap_1p5().items_center();
        for cand in &prompt.candidates {
            let cname = cand.name.clone();
            let checked = prompt.selected_repos.contains(&cname);
            let cname_act = cname.clone();
            cands_row = cands_row.child(
                Button::new(SharedString::from(format!("precheck-cand-{cname}")))
                    .with_size(Size::XSmall)
                    .when(checked, |b| b.primary().icon(LucideIcon::Check))
                    .when(!checked, |b| b.outline())
                    .label(cname)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_plan_precheck_candidate(ws_id, cname_act.clone(), cx);
                    })),
            );
        }
        page = page.child(
            h_flex()
                .w_full()
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(tokens.info.border)
                .bg(tokens.info.bg)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.info.fg)
                                .child("规划前仓库范围检查：需求正文提到以下未挂载的候选仓库，是否一键补挂后继续？"),
                        )
                        .child(cands_row),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .child(
                            Button::new("precheck-mount-continue")
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(any_busy)
                                .label(if any_busy {
                                    "补挂中..."
                                } else {
                                    "一键补挂并继续"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_plan_precheck_mount_and_continue(window, cx);
                                })),
                        )
                        .child(
                            Button::new("precheck-ignore-continue")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(any_busy)
                                .label("忽略继续")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ignore_plan_precheck_and_continue(window, cx);
                                })),
                        )
                        .child(
                            Button::new("precheck-cancel")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_plan_precheck(cx);
                                })),
                        ),
                ),
        );
    }

    page.child(div().flex_1().min_h(px(0.)).w_full().child(split))
        .into_any_element()
}

/// ③ 任务工作台内嵌折叠「本地自检（命令检查 / 等待门禁 / 人工验收）」区
fn render_tasks_checks_fold(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    checks: &[FlowCheckItem],
    passed_checks: usize,
    failed_checks: usize,
    pending_checks: usize,
    repo_names: &[String],
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let app_weak = cx.weak_entity();
    let expanded = app.tasks_checks_expanded;
    let is_validating = app.busy_validate_ws.contains(&ws_id);
    let cur_kind = app.check_new_kind;
    let cur_repo = app.check_new_repo.clone();

    let header = h_flex()
        .id("tasks-checks-fold-toggle")
        .px_3()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| {
            this.tasks_checks_expanded = !this.tasks_checks_expanded;
            cx.notify();
        }))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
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
                            ui_tokens::semantic_danger(theme)
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!(
                            "通过 {passed_checks} · 失败 {failed_checks} · 待运行 {pending_checks}"
                        )),
                ),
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
            Button::new("verify-kind-picker")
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
                Button::new("verify-repo-picker")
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
        .child(div().w(px(190.)).child(Input::new(&app.check_new_name_input).small()))
        .when(cur_kind == FlowCheckKind::Command, |el| {
            el.child(
                div()
                    .flex_1()
                    .min_w(px(200.))
                    .child(Input::new(&app.check_new_cmd_input).small()),
            )
        })
        .child(
            Button::new("verify-add-btn")
                .primary()
                .with_size(Size::Small)
                .icon(LucideIcon::Plus)
                .label("添加检查项")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.board_add_check_from_ui(window, cx);
                })),
        )
        .child(
            Button::new("verify-run-openspec-val")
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
    if checks.is_empty() {
        list = list.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无检查项；可按需添加各子仓编译/单测命令（如 cargo test / mvn test）、人工等待门禁或人工验收项。"),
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
                FlowCheckStatus::Passed => ui_tokens::semantic_success(theme),
                FlowCheckStatus::Failed => ui_tokens::semantic_danger(theme),
                FlowCheckStatus::Running => ui_tokens::semantic_info(theme),
                FlowCheckStatus::Stale => ui_tokens::semantic_warning(theme),
                FlowCheckStatus::Pending => theme.muted_foreground,
            };
            let is_running = app.running_check_ids.contains(&ck.id);
            let mut card = v_flex()
                .p_2p5()
                .gap_1p5()
                .rounded_md()
                .border_1()
                .border_color(if ck.status == FlowCheckStatus::Failed {
                    ui_tokens::semantic_danger(theme).opacity(0.45)
                } else {
                    theme.border
                })
                .bg(theme.background)
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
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
                                            "ck-run-{cid_run}"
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
                                            "ck-pass-{cid_pass}"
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
                                            "ck-fail-{cid_fail}"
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
                                            "ck-fix-{cid_fix}"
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
                                    Button::new(SharedString::from(format!("ck-del-{cid_del}")))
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

    box_col
        .child(
            v_flex()
                .id("tasks-checks-list-scroll")
                .max_h(px(220.))
                .overflow_y_scroll()
                .child(list),
        )
        .into_any_element()
}

#[cfg(test)]
mod stepper_tests {
    use super::*;
    use arbiter_swarm::CriticOutcome::{Block, Pass};

    fn input(
        running: bool,
        verdict: Option<(arbiter_swarm::CriticOutcome, u32)>,
        skip: bool,
        dispatched: Option<u32>,
    ) -> CriticStepInput {
        CriticStepInput {
            running,
            verdict,
            skip_marked: skip,
            dispatched_version: dispatched,
            cur_ver: 2,
        }
    }

    #[::core::prelude::v1::test]
    fn critic_badge_priority_and_done() {
        assert_eq!(input(true, Some((Pass, 2)), true, None).badge(), None);
        assert_eq!(input(false, Some((Block, 2)), true, None).badge(), Some("已跳过"));
        assert!(input(false, None, true, None).step_done());
        let blocked = input(false, Some((Block, 2)), false, Some(2));
        assert_eq!(blocked.badge(), Some("挑刺阻塞"));
        assert!(!blocked.step_done());
        let passed = input(false, Some((Pass, 2)), false, Some(2));
        assert_eq!(passed.badge(), Some("已通过"));
        assert!(passed.step_done());
        // 版本不对齐：结论失效，按派发版本回落
        let stale_pass = input(false, Some((Pass, 1)), false, Some(2));
        assert_eq!(stale_pass.badge(), Some("已挑刺·待确认"));
        assert!(!stale_pass.step_done());
        assert_eq!(input(false, Some((Block, 1)), false, None).badge(), Some("未审查"));
        assert_eq!(input(false, None, false, Some(1)).badge(), Some("未审查"));
    }

    #[::core::prelude::v1::test]
    fn validate_badge_priority() {
        assert_eq!(validate_sub_badge(None), None);
        assert_eq!(validate_sub_badge(Some((true, false))), Some("校验通过"));
        assert_eq!(validate_sub_badge(Some((false, false))), Some("校验失败"));
        assert_eq!(validate_sub_badge(Some((false, true))), Some("校验失败"));
        assert_eq!(validate_sub_badge(Some((true, true))), Some("已过期"));
    }

    fn task(key: &str, title: &str, status: SwarmTaskStatus) -> FlowTask {
        serde_json::from_value(serde_json::json!({
            "key": key, "title": title, "status": status,
        }))
        .unwrap()
    }

    #[::core::prelude::v1::test]
    fn tasks_flags_exclude_manual_and_review_queue() {
        let tasks = vec![
            task("1.1", "a", SwarmTaskStatus::Done),
            task("1.2", "b", SwarmTaskStatus::Review),
            task("9.1", "[人工验收] x", SwarmTaskStatus::Todo),
        ];
        let f = tasks_step_flags(&tasks, &[], 0, false);
        assert!(f.step2_done);
        assert!(!f.step3_done);
        assert_eq!(f.manual_doing, 1);
        let tasks = vec![
            task("1.1", "a", SwarmTaskStatus::Done),
            task("9.1", "[人工验收] x", SwarmTaskStatus::Doing),
        ];
        let f = tasks_step_flags(&tasks, &[], 0, false);
        assert!(f.step2_done && f.step3_done && f.step4_done);
        assert_eq!(f.manual_doing, 1);
        assert!(!tasks_step_flags(&tasks, &[], 2, false).step4_done);
        assert!(!tasks_step_flags(&[], &[], 0, false).step2_done);
        assert!(tasks_step_flags(&[], &[], 0, true).step4_done);
    }
}
