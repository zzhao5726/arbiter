use std::fs;
use std::path::PathBuf;

use arbiter_plugin::{
    OpenSpecArtifactFileMeta, OpenSpecArtifactItem, OpenSpecArtifactStatus,
    OpenSpecWorkspaceSnapshot, dir_has_openspec, find_subrepo_change_dir,
    parse_proposal_version_header,
};
use arbiter_swarm::{
    AdvanceMode, FlowCheckItem, FlowCheckKind, FlowCheckStatus, FlowMode, FlowTask,
    ManagedTerminal, SwarmTaskStatus, TeamPreset, WorkspaceFlowConfig, is_proposal_design_drifted,
    is_task_blocked,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    ArbiterApp, BoardDispatchRole, BoardSessionChoice, BoardSubView, CodeSubMode, MainTab,
    NewRequirementMode,
};
use crate::ui_tokens;

/// 全宽 SpecFlow 编排与四列任务看板主视图
pub fn render_board_view(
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

    let cfg = app.hub.workspace_flow_config(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let terminals = app.hub.workspace_terminals(ws_id);
    let snap = app.openspec_snapshot.clone();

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
        &terminals,
        snap.as_ref(),
        &theme,
        cx,
    ));

    let body: AnyElement = match app.board_sub_view {
        BoardSubView::Requirement => {
            render_requirement_subview(app, ws_id, &cfg, snap.as_ref(), &theme, cx)
        }
        BoardSubView::Design => render_design_subview(app, ws_id, &cfg, snap.as_ref(), &theme, cx),
        BoardSubView::Tasks => {
            render_tasks_subview(app, ws_id, &cfg, &tasks, &terminals, snap.as_ref(), &theme, cx)
        }
        BoardSubView::Ship => render_ship_subview(app, ws_id, &cfg, &tasks, window, &theme, cx),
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

fn render_unified_drift_banner(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    snap: &OpenSpecWorkspaceSnapshot,
    is_design_view: bool,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let overlay = app.hub.flow_get_overlay(ws_id);
    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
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

    if !sync_in_progress && !version_drifted && !ext_drifted {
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
    let tone = if sync_in_progress {
        &tokens.info
    } else {
        &tokens.warning
    };
    let title = if sync_in_progress {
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
    if sync_in_progress {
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
    let cur_explore_choice = app.amend_explore_session_choice_for(ws_id);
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
    .tooltip("选择目标 AI 会话（跟随角色 / 已有会话 / 新建会话）发起只读影响探索并跳转至会话页")
    .dropdown_menu(move |mut menu, _, _| {
        let w_role = app_weak_explore.clone();
        menu = menu.item(
            PopupMenuItem::new("跟随角色 (推荐)")
                .checked(matches!(cur_explore_choice, BoardSessionChoice::FollowRole))
                .on_click(move |_, window, cx| {
                    if let Some(ent) = w_role.upgrade() {
                        ent.update(cx, |this, cx| {
                            this.trigger_external_drift_explore_with_choice(
                                BoardSessionChoice::FollowRole,
                                window,
                                cx,
                            );
                        });
                    }
                }),
        );
        if !live_ai_terms.is_empty() {
            menu = menu.separator();
            for (agent_name, pid, display_title) in &live_ai_terms {
                let checked = matches!(
                    &cur_explore_choice,
                    BoardSessionChoice::Existing(n) if n == agent_name
                );
                let label = if display_title != agent_name && !display_title.trim().is_empty() {
                    let short: String = display_title.chars().take(24).collect();
                    let ellipsis = if display_title.chars().count() > 24 {
                        "..."
                    } else {
                        ""
                    };
                    format!("{short}{ellipsis} (@{agent_name})")
                } else {
                    format!("@{agent_name} ({pid})")
                };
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
        }
        if !ai_providers.is_empty() {
            menu = menu.separator();
            for (pid, pname) in &ai_providers {
                let checked = matches!(
                    &cur_explore_choice,
                    BoardSessionChoice::NewSession(Some(p)) if p == pid
                );
                let pid_c = pid.clone();
                let w = app_weak_explore.clone();
                menu = menu.item(
                    PopupMenuItem::new(format!("新建会话 ({pname})"))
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
        if !sync_in_progress {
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
                .child(
                    Button::new("unified-drift-recompute-design")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("增量更新方案")
                        .tooltip("同步最新 proposal.md 至业务仓，并基于基线 Diff 增量修订方案、协议、任务与自测")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trigger_incremental_design_recompute(window, cx);
                        })),
                );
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
                .child(
                    Button::new("unified-drift-mark-done-design")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("标记已同步")
                        .tooltip("确认规划端已完成方案与任务增量同步，刷新基线并解除 stale")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_mark_design_synced(cx);
                        })),
                );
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
            .child(
                Button::new("unified-drift-goto-design")
                    .primary()
                    .with_size(Size::XSmall)
                    .label("去 ② 方案同步 →")
                    .tooltip("前往「② 方案」工作台同步更新技术方案、协议与任务")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.board_sub_view = BoardSubView::Design;
                        this.check_external_proposal_drift(false, cx);
                        cx.notify();
                    })),
            );
    }

    Some(
        h_flex()
            .px_3()
            .py_2()
            .justify_between()
            .items_center()
            .gap_2()
            .flex_wrap()
            .rounded_lg()
            .border_1()
            .border_color(tone.border)
            .bg(tone.bg)
            .child(left)
            .child(actions)
            .into_any_element(),
    )
}

fn dispatch_phase_badge_label(phase: &str, agent: Option<&str>) -> String {
    let base = match phase {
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
    };
    match agent {
        Some(ag) if !ag.is_empty() => format!("{base} · @{ag}"),
        _ => base.to_string(),
    }
}

fn render_board_top_bar(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    terminals: &[std::sync::Arc<ManagedTerminal>],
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

    left = left.child(render_collab_config_popover(
        app, ws_id, cfg, terminals, cx,
    ));
    let cur_dispatch_choice = app.board_dispatch_session_for(ws_id);
    left = left.child(render_board_session_selector(
        "board-toolbar-session",
        Size::XSmall,
        app,
        ws_id,
        &cur_dispatch_choice,
        move |this, c, cx| {
            this.set_board_dispatch_session(ws_id, c, cx);
        },
        cx,
    ));

    if let Some(ds) = app.active_board_dispatch_state()
        && let Some(phase) = ds.active_phase.as_deref()
    {
        let info_c = ui_tokens::semantic_info(theme);
        left = left.child(
            h_flex()
                .flex_shrink_0()
                .px_2()
                .py(px(2.))
                .gap_1()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(info_c.opacity(0.35))
                .bg(info_c.opacity(0.12))
                .child(Icon::new(LucideIcon::Sparkles).size(px(11.)).text_color(info_c))
                .child(
                    div()
                        .text_xs()
                        .whitespace_nowrap()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(info_c)
                        .child(dispatch_phase_badge_label(
                            phase,
                            ds.target_agent.as_deref(),
                        )),
                ),
        );
    }

    if let Some(apply_ds) = app.active_board_apply_dispatch_state()
        && let Some(phase) = apply_ds.active_phase.as_deref()
    {
        let purple_c = ui_tokens::semantic_purple(theme);
        left = left.child(
            h_flex()
                .flex_shrink_0()
                .px_2()
                .py(px(2.))
                .gap_1()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(purple_c.opacity(0.35))
                .bg(purple_c.opacity(0.12))
                .child(Icon::new(LucideIcon::Zap).size(px(11.)).text_color(purple_c))
                .child(
                    div()
                        .text_xs()
                        .whitespace_nowrap()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(purple_c)
                        .child(dispatch_phase_badge_label(
                            phase,
                            apply_ds.target_agent.as_deref(),
                        )),
                ),
        );
    }

    let overlay = app.hub.flow_get_overlay(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let design_drifted = has_active_change
        && (is_proposal_design_drifted(&overlay) || has_external_proposal_drift(app));
    let top_menu_show_sync = design_drifted || overlay.design_sync_in_progress;
    let has_existing_plan = snap
        .is_some_and(|s| s.artifacts.iter().any(|a| a.id != "proposal" && a.exists));

    if cfg.mode != FlowMode::Scratch && cfg.active_change.is_some() {
        let rev = cfg.revision.max(1);
        let w_more = cx.weak_entity();
        let more_btn = Button::new("board-change-actions-more")
            .with_size(Size::XSmall)
            .when(rev > 1, |b| b.secondary().label(format!("Rev {rev} ▾")))
            .when(rev <= 1, |b| b.ghost())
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
                                        this.board_sub_view = BoardSubView::Design;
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
                    .item(PopupMenuItem::new("归档当前变更").on_click(move |_, _, cx| {
                        if let Some(ent) = w3.upgrade() {
                            ent.update(cx, |this, cx| this.archive_openspec_action(cx));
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
    let sub_tabs = ui_tokens::segmented_bar(&theme)
        .flex_shrink_0()
        .children(
            [
                (BoardSubView::Requirement, "① 需求"),
                (BoardSubView::Design, "② 方案"),
                (BoardSubView::Tasks, "③ 任务"),
                (BoardSubView::Ship, "④ 交付"),
            ]
            .into_iter()
            .map(|(view, lbl)| {
                let active = app.board_sub_view == view;
                let show_drift_dot = view == BoardSubView::Design && design_drifted;
                ui_tokens::segmented_item(
                    SharedString::from(format!("board-subview-{lbl}")),
                    lbl,
                    active,
                    &theme,
                )
                .when(show_drift_dot, |el| {
                    el.tooltip(|window, cx| {
                        Tooltip::new("需求版本已更新或存在外部漂移，请同步更新技术方案")
                            .build(window, cx)
                    })
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(warn_dot_color))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.board_sub_view = view;
                    if matches!(view, BoardSubView::Requirement | BoardSubView::Design) {
                        this.check_external_proposal_drift(false, cx);
                    }
                    if view == BoardSubView::Ship {
                        this.refresh_diffs(cx);
                    }
                    cx.notify();
                }))
            }),
        );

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
        .child(sub_tabs)
}

/// 看板 AI 派发目标会话选择器（默认跟随角色绑定；支持复用已有存活终端或新建指定 CLI 会话）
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

    let is_follow_role = matches!(choice, BoardSessionChoice::FollowRole);
    let is_new_session = matches!(choice, BoardSessionChoice::NewSession(_));
    let matched_existing = match choice {
        BoardSessionChoice::Existing(name) => live_ai_terms.iter().find(|(n, _, _)| n == name),
        BoardSessionChoice::FollowRole | BoardSessionChoice::NewSession(_) => None,
    };

    let (btn_icon, btn_label, btn_tip, active_new_pid, active_existing) = match choice {
        BoardSessionChoice::FollowRole => (
            LucideIcon::Users,
            "跟随角色 (推荐) ▾".to_string(),
            "优先复用协作设置中对应角色已绑定的存活终端；仅无可用终端时懒建 1 个并自动绑定"
                .to_string(),
            None,
            None,
        ),
        BoardSessionChoice::Existing(name) => {
            if let Some((agent_name, _, display_title)) = matched_existing {
                (
                    LucideIcon::Terminal,
                    format!("@{agent_name} ▾"),
                    format!("发往已有会话：{display_title} (@{agent_name})"),
                    None,
                    Some(agent_name.clone()),
                )
            } else {
                (
                    LucideIcon::Terminal,
                    format!("@{name} (离线) ▾"),
                    format!("指定终端 @{name} 当前未运行，请重新选择终端或切回「跟随角色 (推荐)」"),
                    None,
                    None,
                )
            }
        }
        BoardSessionChoice::NewSession(pid_opt) => {
            let resolved_pid = pid_opt
                .as_ref()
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
                "强制新建干净会话接收本次指令，不复用已有终端".to_string(),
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
            let w_role = app_weak.clone();
            let cb_role = on_select.clone();
            menu = menu.item(
                PopupMenuItem::new("跟随角色 (推荐)")
                    .checked(is_follow_role)
                    .on_click(move |_, _, cx| {
                        if let Some(ent) = w_role.upgrade() {
                            ent.update(cx, |this, cx| {
                                cb_role(this, BoardSessionChoice::FollowRole, cx);
                            });
                        }
                    }),
            );
            if !live_ai_terms.is_empty() {
                menu = menu.separator();
                for (agent_name, pid, display_title) in &live_ai_terms {
                    let checked = active_existing.as_deref() == Some(agent_name.as_str());
                    let label = if display_title != agent_name && !display_title.trim().is_empty() {
                        let short: String = display_title.chars().take(24).collect();
                        let ellipsis = if display_title.chars().count() > 24 {
                            "..."
                        } else {
                            ""
                        };
                        format!("{short}{ellipsis} (@{agent_name})")
                    } else {
                        format!("@{agent_name} ({pid})")
                    };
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
            }
            if !ai_providers.is_empty() {
                menu = menu.separator();
                for (pid, pname) in &ai_providers {
                    let checked =
                        is_new_session && active_new_pid.as_deref() == Some(pid.as_str());
                    let pid_c = pid.clone();
                    let w = app_weak.clone();
                    let cb = on_select.clone();
                    menu = menu.item(
                        PopupMenuItem::new(format!("新建 {pname} 会话（干净上下文）"))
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
            }
            menu
        })
}

fn render_collab_config_popover(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    terminals: &[std::sync::Arc<ManagedTerminal>],
    cx: &mut Context<ArbiterApp>,
) -> impl IntoElement {
    let app_weak = cx.weak_entity();
    let ai_terms: Vec<(String, String)> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| (t.agent_name.clone(), t.provider_id.clone()))
        .collect();
    let default_provider = {
        let ai_provs: Vec<_> = app
            .plugin_host
            .available_providers()
            .into_iter()
            .filter(|p| p.id != "shell")
            .collect();
        ai_provs
            .iter()
            .find(|p| p.id == app.selected_provider_id)
            .or_else(|| ai_provs.first())
            .map(|p| (p.id.clone(), p.name.clone()))
    };

    let planner_tip = cfg
        .role_bindings
        .planner
        .as_deref()
        .map(|a| format!("@{a}"))
        .unwrap_or_else(|| "自动".to_string());
    let impl_tip = if cfg.role_bindings.implementers.is_empty() {
        "自动".to_string()
    } else {
        cfg.role_bindings
            .implementers
            .iter()
            .map(|a| format!("@{a}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let reviewer_tip = cfg
        .role_bindings
        .reviewer
        .as_deref()
        .map(|a| format!("@{a}"))
        .unwrap_or_else(|| "无/自审".to_string());
    let summary_tip = format!(
        "协作配置：{} · {} | 规划:{planner_tip} 实现:{impl_tip} 审查:{reviewer_tip}",
        cfg.team_preset.label(),
        cfg.advance_mode.label()
    );

    let w_open = app_weak.clone();
    Popover::new("board-collab-config-popover")
        .anchor(Anchor::TopLeft)
        .p_3()
        .w(px(360.))
        .open(app.board_collab_popover_open)
        .on_open_change(move |open, _, cx| {
            let next = *open;
            if let Some(ent) = w_open.upgrade() {
                ent.update(cx, |this, cx| {
                    if this.board_collab_popover_open != next {
                        this.board_collab_popover_open = next;
                        cx.notify();
                    }
                });
            }
        })
        .trigger(
            Button::new("board-collab-config-btn")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Users)
                .label(format!("协作设置 · {} ▾", cfg.team_preset.label()))
                .tooltip(summary_tip),
        )
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            let live_cfg = app_weak
                .upgrade()
                .map(|ent| ent.read(cx).hub.workspace_flow_config(ws_id))
                .unwrap_or_default();

            let mut preset_row = h_flex().gap_1().flex_wrap();
            for (preset, lbl) in [
                (TeamPreset::Solo, "单兵极速"),
                (TeamPreset::Dual, "双核互审"),
                (TeamPreset::Triad, "三权并行"),
            ] {
                let active = live_cfg.team_preset == preset;
                let w = app_weak.clone();
                preset_row = preset_row.child(
                    Button::new(SharedString::from(format!("collab-preset-{lbl}")))
                        .with_size(Size::XSmall)
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.secondary())
                        .label(lbl)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w.upgrade() {
                                ent.update(cx, |this, cx| this.set_flow_team_preset(preset, cx));
                            }
                        }),
                );
            }

            let mut adv_row = h_flex().gap_1().flex_wrap();
            for (adv, lbl) in [
                (AdvanceMode::Gate, "半自动门禁"),
                (AdvanceMode::Auto, "自动推进"),
            ] {
                let active = live_cfg.advance_mode == adv;
                let w = app_weak.clone();
                adv_row = adv_row.child(
                    Button::new(SharedString::from(format!("collab-adv-{lbl}")))
                        .with_size(Size::XSmall)
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.secondary())
                        .label(lbl)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w.upgrade() {
                                ent.update(cx, |this, cx| this.set_flow_advance_mode(adv, cx));
                            }
                        }),
                );
            }

            let render_single_role = |role_key: &'static str,
                                      title: &'static str,
                                      auto_lbl: &'static str,
                                      cur_val: Option<String>| {
                let mut pills = h_flex().gap_1().flex_wrap().items_center();
                let w0 = app_weak.clone();
                pills = pills.child(
                    Button::new(SharedString::from(format!("collab-{role_key}-auto")))
                        .with_size(Size::XSmall)
                        .when(cur_val.is_none(), |b| b.primary())
                        .when(cur_val.is_some(), |b| b.secondary())
                        .label(auto_lbl)
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = w0.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.bind_flow_role_agent(role_key, None, cx);
                                });
                            }
                        }),
                );
                for (name, _) in &ai_terms {
                    let active = cur_val.as_deref() == Some(name.as_str());
                    let n = name.clone();
                    let wt = app_weak.clone();
                    pills = pills.child(
                        Button::new(SharedString::from(format!("collab-{role_key}-{name}")))
                            .with_size(Size::XSmall)
                            .when(active, |b| b.primary())
                            .when(!active, |b| b.secondary())
                            .label(format!("@{name}"))
                            .on_click(move |_, _, cx| {
                                if let Some(ent) = wt.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.bind_flow_role_agent(role_key, Some(n.clone()), cx);
                                    });
                                }
                            }),
                    );
                }
                if let Some((pid, pname)) = &default_provider {
                    let pid_c = pid.clone();
                    let wp = app_weak.clone();
                    pills = pills.child(
                        Button::new(SharedString::from(format!("collab-{role_key}-spawn")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Plus)
                            .label("新建")
                            .tooltip(format!("使用 {pname} 新建并绑定终端"))
                            .on_click(move |_, window, cx| {
                                if let Some(ent) = wp.upgrade() {
                                    ent.update(cx, |this, cx| {
                                        this.spawn_and_bind_role_terminal(
                                            role_key,
                                            pid_c.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            }),
                    );
                }
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(title),
                    )
                    .child(pills)
            };

            let impl_bound = &live_cfg.role_bindings.implementers;
            let mut impl_pills = h_flex().gap_1().flex_wrap().items_center();
            let w_impl_auto = app_weak.clone();
            impl_pills = impl_pills.child(
                Button::new("collab-impl-auto")
                    .with_size(Size::XSmall)
                    .when(impl_bound.is_empty(), |b| b.primary())
                    .when(!impl_bound.is_empty(), |b| b.secondary())
                    .label("自动")
                    .on_click(move |_, _, cx| {
                        if let Some(ent) = w_impl_auto.upgrade() {
                            ent.update(cx, |this, cx| {
                                this.bind_flow_role_agent("implementer", None, cx);
                            });
                        }
                    }),
            );
            for (name, _) in &ai_terms {
                let active = impl_bound.iter().any(|x| x == name);
                let n = name.clone();
                let wt = app_weak.clone();
                impl_pills = impl_pills.child(
                    Button::new(SharedString::from(format!("collab-impl-{name}")))
                        .with_size(Size::XSmall)
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.secondary())
                        .label(format!("@{name}"))
                        .on_click(move |_, _, cx| {
                            if let Some(ent) = wt.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.toggle_flow_implementer(n.clone(), cx);
                                });
                            }
                        }),
                );
            }
            if let Some((pid, pname)) = &default_provider {
                let pid_c = pid.clone();
                let wp = app_weak.clone();
                impl_pills = impl_pills.child(
                    Button::new("collab-impl-spawn")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Plus)
                        .label("新建")
                        .tooltip(format!("使用 {pname} 新建并加入实现终端"))
                        .on_click(move |_, window, cx| {
                            if let Some(ent) = wp.upgrade() {
                                ent.update(cx, |this, cx| {
                                    this.spawn_and_bind_role_terminal(
                                        "implementer",
                                        pid_c.clone(),
                                        window,
                                        cx,
                                    );
                                });
                            }
                        }),
                );
            }

            v_flex()
                .w_full()
                .gap_2p5()
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("协同队形"),
                        )
                        .child(preset_row),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child("推进节奏"),
                        )
                        .child(adv_row),
                )
                .child(div().h(px(1.)).bg(theme.border))
                .child(render_single_role(
                    "planner",
                    "规划 (Planner)",
                    "自动",
                    live_cfg.role_bindings.planner.clone(),
                ))
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("实现 (可多选)"),
                        )
                        .child(impl_pills),
                )
                .child(render_single_role(
                    "reviewer",
                    "审查 (Reviewer)",
                    "无/自审",
                    live_cfg.role_bindings.reviewer.clone(),
                ))
        })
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

    let kanban_ready_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Todo && !is_task_blocked(t, tasks))
        .count();
    let kanban_multi_biz = app
        .active_workspace()
        .and_then(|w| w.worktree_spec().cloned())
        .is_some_and(|s| s.business_repos().len() >= 2);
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
                .when(cfg.mode != FlowMode::Scratch && kanban_ready_cnt > 0, |el| {
                    let lbl = if kanban_multi_biz {
                        format!("多仓一键并行 ({kanban_ready_cnt})")
                    } else {
                        format!("一键并行开发 ({kanban_ready_cnt})")
                    };
                    el.child(
                        Button::new("kanban-parallel-apply")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Zap)
                            .label(lbl)
                            .tooltip("主 Agent 拉起内置 Subagent 并行开发就绪任务并在完成后统一验证审查")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.board_dispatch_parallel_apply(window, cx);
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

    let parallel_dev_banner: Option<AnyElement> = if app.has_active_parallel_dev(ws_id) {
        let tokens = ui_tokens::UiTokens::from_theme(theme);
        let apply_agent = app
            .active_board_apply_dispatch_state()
            .and_then(|d| d.target_agent.as_deref())
            .map(|a| format!("（@{a}）"))
            .unwrap_or_default();
        Some(
            h_flex()
                .w_full()
                .px_3()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .border_b_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(13.))
                        .text_color(tokens.warning.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(tokens.warning.fg)
                        .child(format!(
                            "当前有并行开发正在进行{apply_agent}：若同时触发增量重算将仅追加新任务以保护已勾选进度，触发并发操作前请注意协同。"
                        )),
                )
                .into_any_element(),
        )
    } else {
        None
    };

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(filter_area)
        .when_some(parallel_dev_banner, |el, banner| el.child(banner))
        .child(div().flex_1().overflow_hidden().child(center_area))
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
                            format!("当前版本 v{}", vinfo.version),
                            &tokens.info,
                        ))
                        .when(!vinfo.has_header && prop_exists, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("（存量需求默认视作 v1）"),
                            )
                        }),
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

    if vinfo.history.is_empty() {
        ver_card = ver_card.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("变更简述: 暂无版本变更记录（初始需求）"),
        );
    } else {
        let mut hist_col = v_flex()
            .id("req-ver-history-scroll")
            .max_h(px(110.))
            .overflow_y_scroll()
            .gap_1();
        for (ver, desc) in &vinfo.history {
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
                            .child(format!("v{ver}")),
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

    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
    let exploring_amend = active_phase == Some("amend_explore");

    // 1.5 只读变更探索承接条（保持 4 步角色分离，探索后可快捷拍板修订 proposal.md）
    if exploring_amend {
        let agent_txt = ds
            .and_then(|d| d.target_agent.as_deref())
            .map(|a| format!("（@{a}）"))
            .unwrap_or_default();
        header_col = header_col.child(
            h_flex()
                .px_3()
                .py_2()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .rounded_lg()
                .border_1()
                .border_color(tokens.info.border)
                .bg(tokens.info.bg)
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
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
                                .child(format!(
                                    "正在执行只读变更影响探索{agent_txt} — 梳理完成后可拍板修订 proposal.md（仅更新需求与版本号，不改写方案）"
                                )),
                        ),
                )
                .child(
                    Button::new("req-amend-explore-commit")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::FileCheck)
                        .label("拍板修订 proposal.md（v+1）")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_amend_requirement_modal(window, cx);
                        })),
                ),
        );
    }

    // 1.6 统一需求漂移/同步状态条（站内版本/同步态与外部规范仓漂移合并为至多 1 条）
    if let Some(drift_banner) = render_unified_drift_banner(app, ws_id, snap, false, theme, cx) {
        header_col = header_col.child(drift_banner);
    }

    // 3. 需求工作台动作条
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
                        .primary()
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

    if let Some(ds) = app.active_board_dispatch_state()
        && let Some(phase) = ds.active_phase.as_deref()
    {
        let info_c = ui_tokens::semantic_info(theme);
        left_list = left_list.child(
            h_flex()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(info_c.opacity(0.35))
                .bg(info_c.opacity(0.1))
                .child(Icon::new(LucideIcon::Sparkles).size(px(12.)).text_color(info_c))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(info_c)
                        .child(dispatch_phase_badge_label(
                            phase,
                            ds.target_agent.as_deref(),
                        )),
                ),
        );
    }

    if let Some(apply_ds) = app.active_board_apply_dispatch_state()
        && let Some(phase) = apply_ds.active_phase.as_deref()
    {
        let purple_c = ui_tokens::semantic_purple(theme);
        left_list = left_list.child(
            h_flex()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(purple_c.opacity(0.35))
                .bg(purple_c.opacity(0.1))
                .child(Icon::new(LucideIcon::Zap).size(px(12.)).text_color(purple_c))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(purple_c)
                        .child(dispatch_phase_badge_label(
                            phase,
                            apply_ds.target_agent.as_deref(),
                        )),
                ),
        );
    }

    // 多仓「主仓选择器」（从顶栏迁入 ② 方案）
    if let Some(wt_spec) = app.active_workspace().and_then(|w| w.worktree_spec().cloned()) {
        let biz_repos: Vec<String> = wt_spec
            .business_repos()
            .into_iter()
            .map(|r| r.repo_name.clone())
            .collect();
        if biz_repos.len() >= 2 {
            let cur_primary = wt_spec
                .resolved_primary_repo()
                .unwrap_or_else(|| biz_repos[0].clone());
            let w_prim = cx.weak_entity();
            let cur_p_cmp = cur_primary.clone();
            left_list = left_list.child(
                h_flex()
                    .p_2()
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
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted_foreground)
                            .child("全局方案主仓"),
                    )
                    .child(
                        Button::new("board-primary-repo-select")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Star)
                            .label(format!("主仓: {cur_primary} ▾"))
                            .tooltip("多业务子仓时选定主仓，全局技术方案 overall-design.md 将落盘在主仓下")
                            .dropdown_menu(move |mut menu, _, _| {
                                for rname in &biz_repos {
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

    let has_proposal = snap
        .artifacts
        .iter()
        .any(|a| a.id == "proposal" && a.status == OpenSpecArtifactStatus::Done);
    let has_existing_plan = snap.artifacts.iter().any(|a| a.id != "proposal" && a.exists);
    if app.has_active_parallel_dev(ws_id) {
        let tokens = ui_tokens::UiTokens::from_theme(theme);
        left_list = left_list.child(
            h_flex()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .items_start()
                .rounded_md()
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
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
                        .text_color(tokens.warning.fg)
                        .child("当前有并行开发正在进行：增量更新仅追加新任务以保护已勾选进度，触发全量重生成或并发写操作前请注意。"),
                ),
        );
    }
    if has_existing_plan {
        let w_regen = cx.weak_entity();
        let w_regen_act = cx.weak_entity();
        left_list = left_list.child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div().flex_1().min_w(px(0.)).child(
                        Button::new("art-bundle-incremental")
                            .primary()
                            .w_full()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Sparkles)
                            .label("增量更新方案·协议·任务·自测")
                            .tooltip("同步最新 proposal.md 至业务仓，并基于基线 Diff 增量修订方案、协议、任务与自测")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.trigger_incremental_design_recompute(window, cx);
                            })),
                    ),
                )
                .child(
                    Popover::new("board-design-regen-popover")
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
                                .with_size(Size::Small)
                                .icon(LucideIcon::Ellipsis)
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
                        }),
                ),
        );
    } else if has_proposal {
        left_list = left_list.child(
            Button::new("art-bundle-generate")
                .primary()
                .with_size(Size::Small)
                .icon(LucideIcon::Sparkles)
                .label("一键生成方案·协议·任务·自测")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dispatch_openspec_plan_bundle(window, cx);
                })),
        );
    }

    for art in &snap.artifacts {
        if art.id == "proposal" {
            let prop_color = match art.status {
                OpenSpecArtifactStatus::Done => ui_tokens::semantic_success(theme),
                OpenSpecArtifactStatus::Ready => ui_tokens::semantic_info(theme),
                OpenSpecArtifactStatus::Blocked => theme.muted_foreground,
            };
            left_list = left_list.child(
                h_flex()
                    .p_2()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .min_w(px(0.))
                            .child(div().w(px(7.)).h(px(7.)).rounded_full().bg(prop_color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(format!("{} · 已在 ① 需求 维护", art.label)),
                            ),
                    )
                    .child(
                        Button::new("board-art-goto-req")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("查看需求")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.board_sub_view = BoardSubView::Requirement;
                                this.check_external_proposal_drift(false, cx);
                                cx.notify();
                            })),
                    ),
            );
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
                                            let dispatch_choice =
                                                this.board_dispatch_session_for(ws_id);
                                            let Some((planner, newly_spawned)) = this
                                                .resolve_board_dispatch_terminal(
                                                    ws_id,
                                                    BoardDispatchRole::Planner,
                                                    &dispatch_choice,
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
                            .child(
                                Button::new("board-art-critic-btn")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Sparkles)
                                    .label("派给审查做方案挑刺")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.board_dispatch_design_critic(window, cx);
                                    })),
                            )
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

    let Some(drift_banner) = render_unified_drift_banner(app, ws_id, snap, true, theme, cx) else {
        return split.into_any_element();
    };

    let top_banners = v_flex()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(drift_banner);

    v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .child(top_banners)
        .child(div().flex_1().min_h(px(0.)).min_w(px(0.)).overflow_hidden().child(split))
        .into_any_element()
}

/// ④ 交付工作台内嵌默认折叠的「本地自检（可选）」条
fn render_ship_verify_fold(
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
    let expanded = app.board_verify_expanded;
    let is_validating = app.busy_validate_ws.contains(&ws_id);
    let cur_kind = app.check_new_kind;
    let cur_repo = app.check_new_repo.clone();

    let header = h_flex()
        .id("ship-verify-fold-toggle")
        .px_3()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| {
            this.board_verify_expanded = !this.board_verify_expanded;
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
                        .child("本地自检（可选）"),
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

    box_col.child(list).into_any_element()
}

/// ④ 完全无阻断交付工作台：折叠自检 + 分仓提交推送/手动合并 + 多仓/单仓归档 + 安全清理 Worktree
fn render_ship_subview(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    tasks: &[FlowTask],
    window: &mut Window,
    theme: &gpui_kit::component::Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let Some(ws) = app.active_workspace() else {
        return div().into_any_element();
    };
    let Some(proj) = app.active_project() else {
        return div().into_any_element();
    };
    let ws_is_wt = ws.is_worktree();
    let pid_del = proj.id;
    let wid_del = ws.id;

    let total_tasks = tasks.len();
    let done_cnt = tasks
        .iter()
        .filter(|t| t.status == SwarmTaskStatus::Done)
        .count();
    let unfinished_cnt = total_tasks.saturating_sub(done_cnt);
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

    struct ShipRepoRow {
        name: String,
        path: PathBuf,
        branch: String,
        is_spec_hub: bool,
        dirty_cnt: usize,
        ahead: usize,
        behind: usize,
        spec_change_dir_name: Option<String>,
    }

    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let slug = if has_active_change {
        cfg.active_change
            .clone()
            .or_else(|| ws.worktree_spec().and_then(|s| s.change_slug.clone()))
    } else {
        None
    };
    let change_id = ws
        .worktree_spec()
        .and_then(|s| s.change_id.clone())
        .or_else(|| cfg.change_id.clone());

    let resolve_repo_change_dir = |repo_path: &PathBuf| -> Option<String> {
        slug.as_deref().and_then(|s| {
            if dir_has_openspec(repo_path) {
                find_subrepo_change_dir(repo_path, s, change_id.as_deref())
                    .and_then(|d| d.file_name().and_then(|n| n.to_str()).map(|n| n.to_string()))
            } else {
                None
            }
        })
    };

    let mut rows: Vec<ShipRepoRow> = Vec::new();
    if let Some(spec) = ws.worktree_spec() {
        for r in &spec.mounted_repos {
            let st = app
                .repo_git_statuses
                .iter()
                .find(|s| s.repo_name == r.repo_name);
            let dirty_cnt = app
                .diff_groups
                .iter()
                .find(|g| g.repo_name == r.repo_name)
                .map(|g| g.files.len())
                .unwrap_or(0);
            rows.push(ShipRepoRow {
                name: r.repo_name.clone(),
                path: r.worktree_path.clone(),
                branch: r.branch.clone(),
                is_spec_hub: r.is_spec_hub,
                dirty_cnt,
                ahead: st.map(|x| x.ahead).unwrap_or(0),
                behind: st.map(|x| x.behind).unwrap_or(0),
                spec_change_dir_name: resolve_repo_change_dir(&r.worktree_path),
            });
        }
        rows.sort_by_key(|r| r.is_spec_hub);
    } else {
        for st in &app.repo_git_statuses {
            let dirty_cnt = app
                .diff_groups
                .iter()
                .find(|g| g.repo_name == st.repo_name)
                .map(|g| g.files.len())
                .unwrap_or_else(|| st.files.len());
            rows.push(ShipRepoRow {
                name: st.repo_name.clone(),
                path: st.repo_path.clone(),
                branch: st.branch.clone(),
                is_spec_hub: false,
                dirty_cnt,
                ahead: st.ahead,
                behind: st.behind,
                spec_change_dir_name: resolve_repo_change_dir(&st.repo_path),
            });
        }
        for g in &app.diff_groups {
            if rows.iter().any(|r| r.name == g.repo_name) {
                continue;
            }
            rows.push(ShipRepoRow {
                name: g.repo_name.clone(),
                path: g.repo_path.clone(),
                branch: g.branch.clone(),
                is_spec_hub: false,
                dirty_cnt: g.files.len(),
                ahead: 0,
                behind: 0,
                spec_change_dir_name: resolve_repo_change_dir(&g.repo_path),
            });
        }
    }

    let repo_names_for_verify: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    let verify_fold = render_ship_verify_fold(
        app,
        ws_id,
        &checks,
        passed_checks,
        failed_checks,
        pending_checks,
        &repo_names_for_verify,
        theme,
        cx,
    );

    let is_multi_spec_archive = has_active_change
        && (rows
            .iter()
            .filter(|r| r.spec_change_dir_name.is_some())
            .count()
            > 1
            || ws.worktree_spec().is_some_and(|s| {
                !s.business_repos().is_empty() && s.mounted_repos.iter().any(|r| r.is_spec_hub)
            }));
    let busy_git_repos = app.busy_git_repos.clone();
    let busy_arch = app.busy_archive_ws.contains(&ws_id);
    let busy_del = app.busy_delete_ws.contains(&ws_id);
    let last_archive_report = app.last_archive_report.clone();

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let mut scroll = v_flex()
        .id("ship-repos-scroll")
        .flex_1()
        .overflow_y_scroll()
        .p_4()
        .gap_3();

    let tasks_tone = if unfinished_cnt > 0 {
        &tokens.warning
    } else {
        &tokens.success
    };
    let summary_bar = h_flex()
        .px_3()
        .py_2()
        .justify_between()
        .items_center()
        .gap_2()
        .flex_wrap()
        .border_b_1()
        .border_color(theme.border)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(
            h_flex()
                .gap_2p5()
                .items_center()
                .flex_wrap()
                .child(
                    div()
                        .id("ship-goto-tasks")
                        .cursor_pointer()
                        .rounded(px(999.))
                        .tooltip(|window, cx| {
                            Tooltip::new("点击前往「③ 任务」查看未完成项").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.board_sub_view = BoardSubView::Tasks;
                            cx.notify();
                        }))
                        .child(ui_tokens::status_pill(
                            format!("未完成任务: {unfinished_cnt} ({done_cnt}/{total_tasks})"),
                            tasks_tone,
                        )),
                )
                .child(if let Some(ref chg) = slug {
                    ui_tokens::status_pill(format!("变更: {chg}"), &tokens.info)
                } else {
                    div()
                        .px_2()
                        .py(px(1.))
                        .rounded(px(999.))
                        .bg(theme.secondary)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("无活跃变更")
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(if failed_checks > 0 {
                            ui_tokens::semantic_danger(theme)
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!(
                            "自检: {passed_checks} 通过 / {failed_checks} 失败 / {pending_checks} 待运行"
                        )),
                )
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
                    Button::new("ship-open-branches")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::GitBranch)
                        .label("分支管理…")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_git_ops_modal(None, cx);
                        })),
                )
                .child(
                    Button::new("ship-refresh-git")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .label("刷新仓库状态")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_diffs(cx);
                        })),
                ),
        );

    scroll = scroll.child(verify_fold);

    // 步骤 ① · OpenSpec 归档（先归档再提交，避免改动 openspec/ 后重复提交）
    if has_active_change || last_archive_report.is_some() {
        let archive_targets: Vec<(String, String, bool)> = rows
            .iter()
            .filter_map(|r| {
                r.spec_change_dir_name
                    .as_ref()
                    .map(|dir_name| (r.name.clone(), dir_name.clone(), r.is_spec_hub))
            })
            .collect();

        let mut arch_card = v_flex()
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
                        v_flex()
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
                                            .child("① OpenSpec 归档"),
                                    )
                                    .when_some(slug.clone(), |el, chg| {
                                        el.child(ui_tokens::status_pill(chg, &tokens.info))
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if is_multi_spec_archive {
                                        "按「业务子仓 → 需求总仓 (SpecHub)」顺序拉取合并主分支，创建 openspec-archive/<原分支>、沉淀本仓 openspec/knowledge/ 知识文档并推送创建 MR（待开发确认合并）"
                                    } else {
                                        "自动拉取合并主分支，创建 openspec-archive/<原分支>、沉淀本仓 openspec/knowledge/ 知识文档并推送创建 MR（待开发确认合并）"
                                    }),
                            )
                            .when(!archive_targets.is_empty(), |el| {
                                let mut pills = h_flex().gap_1p5().items_center().flex_wrap().child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("归档目标:"),
                                );
                                for (rname, dir_name, is_hub) in &archive_targets {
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
                            Button::new("ship-archive-workspace")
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
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_arch {
                                        this.ship_archive_workspace_specs(cx);
                                    }
                                })),
                        )
                    }),
            );

        if let Some(rep) = &last_archive_report {
            let overall_color = if rep.all_ok {
                ui_tokens::semantic_success(theme)
            } else {
                ui_tokens::semantic_danger(theme)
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
                    ui_tokens::banner_danger_bg(theme)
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
                    ui_tokens::semantic_success(theme)
                } else {
                    ui_tokens::semantic_danger(theme)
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
                                            let mr_id = format!("ship-open-mr-{}", item.repo_name);
                                            el.child(
                                                Button::new(SharedString::from(mr_id))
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
                                        ui_tokens::semantic_danger(theme)
                                    })
                                    .child(item.message.clone()),
                            )
                        }),
                );
            }

            if !rep.all_ok {
                for r in &rows {
                    if let Some(dir_name) = &r.spec_change_dir_name
                        && !rep.results.iter().any(|res| res.repo_name == r.name)
                    {
                        let warn_c = ui_tokens::semantic_warning(theme);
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
                                                .bg(warn_c.opacity(0.14))
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(warn_c)
                                                .child("已跳过"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(if r.is_spec_hub {
                                                    format!("{} (总仓)", r.name)
                                                } else {
                                                    r.name.clone()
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
                            Button::new("ship-archive-skip-specs")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Archive)
                                .label(if busy_arch {
                                    "归档中..."
                                } else {
                                    "跳过 Specs 归档 (--skip-specs)"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !busy_arch {
                                        this.ship_archive_workspace_specs_ex(true, cx);
                                    }
                                })),
                        ),
                );
            }

            arch_card = arch_card.child(rep_list);
        }

        scroll = scroll.child(arch_card);
    }

    // 步骤 ② · 仓库提交、推送与合并
    if rows.is_empty() {
        scroll = scroll.child(ui_tokens::empty_state_view(
            LucideIcon::GitCommitHorizontal,
            "② 当前工作区无待交付仓库变动",
            "当工作区或挂载子仓存在代码与文档改动时，可在此按仓生成说明、后台提交推送与合并分支。",
            theme,
        ));
    } else {
        scroll = scroll.child(
            h_flex()
                .pt_1()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(format!("② 仓库提交、推送与合并（共 {} 仓）", rows.len())),
                ),
        );

        for r in &rows {
            let rname_gen = r.name.clone();
            let rname_commit = r.name.clone();
            let rpath_commit = r.path.clone();
            let rname_push = r.name.clone();
            let rpath_push = r.path.clone();
            let rname_push_only = r.name.clone();
            let rname_pull = r.name.clone();
            let rname_merge = r.name.clone();
            let busy_this = busy_git_repos.contains(&r.name);
            let is_clean_synced = r.dirty_cnt == 0 && r.ahead == 0;

            let mut header_badges = h_flex().gap_1p5().items_center().flex_wrap();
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
                Button::new(SharedString::from(format!("ship-view-diff-{}", r.name)))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::FileDiff)
                    .label("查看 Diff")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.code_sub_mode = CodeSubMode::Changes;
                        this.switch_main_tab(MainTab::Code, false, cx);
                        cx.notify();
                    })),
            );

            let mut repo_card = v_flex()
                .p_3()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(if r.is_spec_hub {
                    theme.primary.opacity(0.35)
                } else {
                    theme.border
                })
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
                                            format!("{}（需求总仓收尾）", r.name)
                                        } else {
                                            r.name.clone()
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

            if r.dirty_cnt > 0 {
                let input = app.ensure_ship_commit_input(&r.name, window, cx);
                repo_card = repo_card.child(Input::new(&input).small()).child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new(SharedString::from(format!("ship-gen-{}", r.name)))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label("生成提交说明")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.generate_ship_commit_msg(&rname_gen, window, cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ship-merge-{}",
                                        r.name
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
                                        "ship-commit-{}",
                                        r.name
                                    )))
                                    .secondary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitCommitHorizontal)
                                    .label(if busy_this { "处理中..." } else { "提交" })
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
                                        "ship-push-{}",
                                        r.name
                                    )))
                                    .primary()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUpFromLine)
                                    .label(if busy_this {
                                        "处理中..."
                                    } else {
                                        "提交并推送分支"
                                    })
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
            } else if r.ahead > 0 {
                repo_card = repo_card.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "工作树无未提交改动，有 {} 个本地提交待推送至远端分支",
                                    r.ahead
                                )),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ship-merge-{}",
                                        r.name
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitMerge)
                                    .label("合并/分支…")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_git_ops_modal(Some(rname_merge.clone()), cx);
                                    })),
                                )
                                .when(r.behind > 0, |el| {
                                    let rn_pull = rname_pull.clone();
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "ship-pull-{}",
                                            r.name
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
                                        "ship-push-only-{}",
                                        r.name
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
                                ),
                        ),
                );
            } else if is_clean_synced {
                repo_card = repo_card.child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("工作树已干净，无待提交/待推送变更"),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .when(r.behind > 0, |el| {
                                    let rn_pull = rname_pull.clone();
                                    el.child(
                                        Button::new(SharedString::from(format!(
                                            "ship-pull-clean-{}",
                                            r.name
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
                                        "ship-merge-clean-{}",
                                        r.name
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::GitMerge)
                                    .label("合并/分支…")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_git_ops_modal(Some(rname_merge.clone()), cx);
                                    })),
                                ),
                        ),
                );
            }

            scroll = scroll.child(repo_card);
        }
    }

    // 步骤 ③ · Worktree 安全清理（含本地分支）
    if ws_is_wt {
        let pending_repo_cnt = rows
            .iter()
            .filter(|r| r.dirty_cnt > 0 || r.ahead > 0)
            .count();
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
                format!("{} ({}、openspec-archive/{})", r.name, orig, orig)
            })
            .collect();

        scroll = scroll.child(
            h_flex()
                .p_3()
                .justify_between()
                .items_center()
                .gap_3()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(ui_tokens::card_surface_bg(theme))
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
                                        .child("③ Worktree 安全清理（含本地分支）"),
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
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("安全校验未提交修改、未追踪文件与未推送提交后移除工作区，并一并清理已合并/已推送的本地业务分支与 openspec-archive/ 归档分支（不删远端分支）。"),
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
                )
                .child(
                    Button::new("ship-cleanup-wt")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Trash)
                        .label(if busy_del {
                            "清理中..."
                        } else {
                            "安全清理 Worktree 及分支"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !busy_del {
                                this.delete_workspace_by_id(pid_del, wid_del, false, cx);
                            }
                        })),
                ),
        );
    }

    v_flex()
        .size_full()
        .overflow_hidden()
        .bg(theme.background)
        .child(summary_bar)
        .child(scroll)
        .into_any_element()
}
