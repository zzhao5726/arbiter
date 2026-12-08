use std::sync::Arc;

use arbiter_swarm::{
    FlowCheckItem, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask, ManagedTerminal,
    SwarmTaskStatus, is_code_review_phase_tag, is_task_blocked, overlay_storage_key,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::{self, SubbarItem};
use crate::state::{
    ArbiterApp, BoardSubView, TaskFilterTab, is_human_actor, is_manual_acceptance_task,
};
use crate::ui_tokens::{self, SemanticTone, UiTokens};

/// 任务阶段进度与完成率判定结果（排除纯 `[人工验收]` 任务）
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TasksStepFlags {
    /// 非人工验收任务无 Todo/Doing
    #[allow(dead_code)]
    pub step2_done: bool,
    /// 非人工验收任务全部 Done、审查队列为空、必选本地自检项全部通过或未配置
    #[allow(dead_code)]
    pub step3_done: bool,
    /// 全部任务完成且无待交付仓库，或已执行归档
    #[allow(dead_code)]
    pub step4_done: bool,
    /// 未完成的人工验收任务数
    pub manual_doing: usize,
    pub real_total: usize,
    pub real_done: usize,
    #[allow(dead_code)]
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
        .filter(|t| !is_manual_acceptance_task(t))
        .collect();
    let manual_doing = tasks
        .iter()
        .filter(|t| is_manual_acceptance_task(t) && t.status != SwarmTaskStatus::Done)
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

fn task_matches_filter(task: &FlowTask, filter: TaskFilterTab) -> bool {
    match filter {
        TaskFilterTab::All => true,
        TaskFilterTab::Todo => task.status == SwarmTaskStatus::Todo,
        TaskFilterTab::Doing => task.status == SwarmTaskStatus::Doing,
        TaskFilterTab::Review => task.status == SwarmTaskStatus::Review,
        TaskFilterTab::Done => task.status == SwarmTaskStatus::Done,
    }
}

fn task_status_tone(status: SwarmTaskStatus, tokens: &UiTokens) -> SemanticTone {
    match status {
        SwarmTaskStatus::Todo => SemanticTone {
            fg: tokens.text_secondary,
            bg: tokens.row_hover,
            border: tokens.border_default,
        },
        SwarmTaskStatus::Doing => tokens.info,
        SwarmTaskStatus::Review => tokens.warning,
        SwarmTaskStatus::Done => tokens.success,
    }
}

fn task_event_kind_label(kind: &str) -> &str {
    match kind {
        "created" => "创建",
        "dispatched" => "派发",
        "claimed" => "认领",
        "submitted" => "提审",
        "review_pending_undelivered" => "待审未投递",
        "review_delivered" => "已投递审查",
        "md_checked_pending_review" => "勾选待审",
        "approved" => "通过",
        "rejected" => "打回",
        "review_escalated" => "审查升级",
        "parallel_dispatched" => "并行派发",
        "reopened" => "重开",
        "manual_complete" | "manual_completed" => "标记完成",
        "hot_swap" => "转交",
        "session_released" => "会话释放",
        "escalated" => "升级裁决",
        "escalation_resolved" => "裁决完成",
        _ => kind,
    }
}

fn clean_assignee(assignee: Option<&str>) -> Option<&str> {
    assignee
        .map(|s| s.trim().trim_start_matches('@'))
        .filter(|s| !s.is_empty())
}

fn is_task_assignee_alive_entries<'a>(
    assignee: Option<&str>,
    entries: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
) -> bool {
    let Some(clean) = clean_assignee(assignee) else {
        return false;
    };
    entries
        .into_iter()
        .any(|(name, provider_id, is_alive)| is_alive && provider_id != "shell" && name == clean)
}

#[cfg(test)]
pub(crate) fn is_task_assignee_alive_in(
    assignee: Option<&str>,
    terminals: &[(&str, &str, bool)],
) -> bool {
    is_task_assignee_alive_entries(assignee, terminals.iter().copied())
}

pub(crate) fn is_task_assignee_alive(
    assignee: Option<&str>,
    terminals: &[Arc<ManagedTerminal>],
) -> bool {
    is_task_assignee_alive_entries(
        assignee,
        terminals
            .iter()
            .map(|t| (t.agent_name.as_str(), t.provider_id.as_str(), t.is_alive())),
    )
}

fn is_ai_doing_task(task: &FlowTask) -> bool {
    task.status == SwarmTaskStatus::Doing
        && !is_manual_acceptance_task(task)
        && !task.assignee.as_deref().is_some_and(is_human_actor)
}

pub(crate) fn should_show_stop_hook_hint(task: &FlowTask, target_alive: bool) -> bool {
    target_alive && task.stop_hook_hint && is_ai_doing_task(task)
}

pub(crate) fn should_show_offline_doing_banner(task: &FlowTask, target_alive: bool) -> bool {
    !target_alive && is_ai_doing_task(task)
}

pub(crate) fn should_show_review_undelivered_banner(task: &FlowTask) -> bool {
    task.status == SwarmTaskStatus::Review
        && !is_manual_acceptance_task(task)
        && !task.escalated
        && !task.review_delivered
}

fn eligible_code_review_candidates_entries<'a>(
    change_key: &str,
    assignee: Option<&str>,
    entries: impl IntoIterator<Item = (&'a str, &'a str, bool, Option<String>)>,
) -> Vec<String> {
    let exclude = clean_assignee(assignee);
    entries
        .into_iter()
        .filter(|(name, provider_id, is_alive, phase_tag)| {
            *is_alive
                && *provider_id != "shell"
                && is_code_review_phase_tag(phase_tag.as_deref(), change_key)
                && exclude.is_none_or(|ex| *name != ex)
        })
        .map(|(name, _, _, _)| name.to_string())
        .collect()
}

#[cfg(test)]
pub(crate) fn eligible_code_review_candidates_in(
    change_key: &str,
    assignee: Option<&str>,
    terminals: &[(&str, &str, bool, Option<&str>)],
) -> Vec<String> {
    eligible_code_review_candidates_entries(
        change_key,
        assignee,
        terminals
            .iter()
            .map(|(name, provider_id, is_alive, phase_tag)| {
                (*name, *provider_id, *is_alive, phase_tag.map(str::to_string))
            }),
    )
}

pub(crate) fn eligible_code_review_candidates(
    change_key: &str,
    assignee: Option<&str>,
    terminals: &[Arc<ManagedTerminal>],
) -> Vec<String> {
    eligible_code_review_candidates_entries(
        change_key,
        assignee,
        terminals.iter().map(|t| {
            (
                t.agent_name.as_str(),
                t.provider_id.as_str(),
                t.is_alive(),
                t.phase_tag(),
            )
        }),
    )
}

fn stop_hook_hint_message(agent_name: &str) -> String {
    let clean = clean_assignee(Some(agent_name)).unwrap_or(agent_name);
    format!("@{clean} 已空闲，任务仍在进行中")
}

fn offline_doing_banner_message(assignee: Option<&str>) -> String {
    match clean_assignee(assignee) {
        Some(clean) => format!("执行会话 @{clean} 已离线或已删除，任务无法继续自动推进"),
        None => "未绑定在线执行会话，任务无法继续自动推进".to_string(),
    }
}

fn format_task_ts(ts: i64) -> String {
    if ts <= 0 {
        return "--:--".to_string();
    }
    let local = ts + 8 * 3600;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let hh = secs / 3600;
    let mm = (secs % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let dd = doy - (153 * mp + 2) / 5 + 1;
    let mm_cal = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{mm_cal:02}-{dd:02} {hh:02}:{mm:02}")
}

fn render_tasks_subbar(
    ws_id: uuid::Uuid,
    active_filter: TaskFilterTab,
    tasks: &[FlowTask],
    checks: &[FlowCheckItem],
    external_code_review: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let tabs = [
        (TaskFilterTab::All, "tasks-filter-all", "全部"),
        (TaskFilterTab::Todo, "tasks-filter-todo", "待办"),
        (TaskFilterTab::Doing, "tasks-filter-doing", "进行中"),
        (TaskFilterTab::Review, "tasks-filter-review", "待审查"),
        (TaskFilterTab::Done, "tasks-filter-done", "已完成"),
    ];
    let items: Vec<SubbarItem> = tabs
        .into_iter()
        .map(|(tab, id, label)| {
            SubbarItem::new(id, label, active_filter == tab, move |this, _, cx| {
                if this.board_task_filter.get(&ws_id).copied() != Some(tab) {
                    this.board_task_filter.insert(ws_id, tab);
                    cx.notify();
                }
            })
        })
        .collect();

    let flags = tasks_step_flags(tasks, checks, 0, false);
    let progress_summary = if tasks.is_empty() {
        None
    } else if flags.real_total > 0 {
        if flags.manual_doing > 0 {
            Some(format!(
                "已完成 {}/{} · 人工验收 {} 项",
                flags.real_done, flags.real_total, flags.manual_doing
            ))
        } else {
            Some(format!("已完成 {}/{}", flags.real_done, flags.real_total))
        }
    } else {
        let total = tasks.len();
        let done = tasks
            .iter()
            .filter(|t| t.status == SwarmTaskStatus::Done)
            .count();
        Some(format!("人工验收 {done}/{total}"))
    };

    let right_slot = Some(
        h_flex()
            .items_center()
            .gap_3()
            .child(
                Switch::new("tasks-subbar-external-code-review-switch")
                    .with_size(Size::XSmall)
                    .checked(external_code_review)
                    .label("外部代码交叉互审")
                    .on_change(cx.listener(|this, _, _, cx| {
                        this.toggle_external_code_review(cx);
                    })),
            )
            .when_some(progress_summary, |el, summary| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(summary),
                )
            })
            .into_any_element(),
    );

    subbar::render_board_subbar(items, right_slot, theme, cx)
}

fn render_task_list_pane(
    filtered: &[&FlowTask],
    all_tasks: &[FlowTask],
    selected_key: Option<&str>,
    terminals: &[Arc<ManagedTerminal>],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    if filtered.is_empty() {
        return v_flex()
            .w_full()
            .py_8()
            .px_4()
            .items_center()
            .justify_center()
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(if all_tasks.is_empty() {
                        "暂无任务"
                    } else {
                        "当前筛选无匹配任务"
                    }),
            )
            .into_any_element();
    }

    let mut list = v_flex().w_full();
    for task in filtered {
        let key = task.key.clone();
        let key_click = key.clone();
        let is_selected = selected_key == Some(key.as_str());
        let dot_color = task_status_tone(task.status, &tokens).fg;
        let blocked = task.status != SwarmTaskStatus::Done && is_task_blocked(task, all_tasks);

        let assignee_live_dot = task.assignee.as_deref().and_then(|name| {
            terminals
                .iter()
                .find(|t| t.agent_name == name && t.is_alive())
                .map(|t| ui_tokens::agent_state_color(t.agent_state(), theme))
        });

        let trailing: Option<AnyElement> =
            if blocked || task.assignee.is_some() || task.escalated {
                let mut row = h_flex().items_center().gap(px(4.0));
                if blocked {
                    row = row.child(
                        Icon::new(LucideIcon::Lock)
                            .size(px(11.0))
                            .text_color(tokens.warning.fg),
                    );
                }
                if task.escalated {
                    row = row.child(
                        Icon::new(LucideIcon::TriangleAlert)
                            .size(px(11.0))
                            .text_color(tokens.danger.fg),
                    );
                }
                if let Some(assignee) = task.assignee.as_deref() {
                    row = row
                        .when_some(assignee_live_dot, |el, dot| {
                            el.child(div().w(px(5.)).h(px(5.)).rounded_full().bg(dot))
                        })
                        .child(
                            div()
                                .max_w(px(76.))
                                .truncate()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(format!("@{assignee}")),
                        );
                } else if blocked {
                    row = row.child(
                        div()
                            .text_xs()
                            .text_color(tokens.warning.fg)
                            .child("阻塞"),
                    );
                }
                Some(row.into_any_element())
            } else {
                None
            };

        list = list.child(subbar::render_compact_list_row(
            SharedString::from(format!("tasks-list-row-{key}")),
            is_selected,
            Some(dot_color),
            Some(SharedString::from(key)),
            task.title.clone(),
            trailing,
            theme,
            move |this, _, cx| {
                if this.board_selected_task_key.as_deref() != Some(key_click.as_str()) {
                    this.pending_manual_accept_note_clear = true;
                    this.confirming_manual_complete_task = None;
                }
                this.board_selected_task_key = Some(key_click.clone());
                this.board_editing_task_key = None;
                cx.notify();
            },
            cx,
        ));
    }
    list.into_any_element()
}

fn render_manual_complete_confirm(
    key: &str,
    reasons: &[String],
    note: Option<String>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let key_confirm = key.to_string();
    let note_confirm = note;
    let mut card = v_flex()
        .w_full()
        .p_2p5()
        .gap_1p5()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.warning.border)
        .bg(tokens.warning.bg)
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(13.))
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
        card = card.child(
            div()
                .text_xs()
                .text_color(tokens.text_primary)
                .child(format!("• {reason}")),
        );
    }
    card.child(
        h_flex()
            .gap_1p5()
            .justify_end()
            .child(
                Button::new(SharedString::from(format!("task-manual-cancel-{key}")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .label("取消")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_manual_complete_task(cx);
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("task-manual-confirm-{key}")))
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .label("确认完成")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.board_manual_complete_task_with_note(
                            key_confirm.clone(),
                            note_confirm.clone(),
                            window,
                            cx,
                        );
                    })),
            ),
    )
    .into_any_element()
}

fn render_task_detail_header(
    ws_id: uuid::Uuid,
    task: &FlowTask,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let status_tone = task_status_tone(task.status, &tokens);
    let key = task.key.clone();
    let key_edit = key.clone();
    let key_del = key.clone();
    let key_fb = key.clone();
    let key_adv = key.clone();
    let key_claim = key.clone();
    let key_manual = key.clone();
    let title_edit = task.title.clone();
    let is_manual = is_manual_acceptance_task(task);

    let mut left = h_flex()
        .flex_1()
        .min_w(px(0.))
        .gap_2()
        .items_center()
        .flex_wrap()
        .child(
            div()
                .px_1p5()
                .py(px(2.))
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(theme.secondary)
                .font_family("Menlo")
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(key.clone()),
        )
        .child(ui_tokens::status_pill(task.status.label(), &status_tone));

    if task.escalated {
        left = left.child(ui_tokens::status_pill("需裁决", &tokens.danger));
    } else if task.review_rounds > 0 {
        left = left.child(ui_tokens::status_pill(
            format!("返工 {} 轮", task.review_rounds),
            &tokens.warning,
        ));
    }
    if task.stale {
        left = left.child(ui_tokens::status_pill("待核对", &tokens.warning));
    }

    let mut right = h_flex()
        .flex_shrink_0()
        .gap_1p5()
        .items_center()
        .child(
            Button::new("task-detail-edit-btn")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Pencil)
                .tooltip("编辑任务")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.board_begin_edit_task(key_edit.clone(), title_edit.clone(), window, cx);
                })),
        )
        .child(
            Button::new("task-detail-delete-btn")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Trash)
                .tooltip("删除任务")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.board_delete_task(key_del.clone(), cx);
                })),
        )
        .child(
            Button::new("task-detail-feedback-design")
                .secondary()
                .with_size(Size::XSmall)
                .label("反馈方案不足")
                .tooltip("携带当前任务背景前往方案阶段修订")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.feedback_task_to_design(&key_fb, cx);
                })),
        );

    match task.status {
        SwarmTaskStatus::Todo => {
            if is_manual {
                right = right.child(
                    Button::new("task-detail-advance")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Play)
                        .label("开始验收")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            match this.hub.flow_claim_task(ws_id, &key_claim, "user") {
                                Ok(t) => this.set_notice(
                                    false,
                                    format!("已开始人工验收任务 {}", t.key),
                                    cx,
                                ),
                                Err(e) => this.set_notice(true, format!("认领失败: {e:#}"), cx),
                            }
                            cx.notify();
                        })),
                );
            } else {
                right = right
                    .child(
                        Button::new("task-detail-advance")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Play)
                            .label("推进状态")
                            .tooltip("派发该任务给执行终端开始实施")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.board_dispatch_task(key_adv.clone(), None, window, cx);
                            })),
                    )
                    .child(
                        Button::new("task-detail-claim")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("认领")
                            .tooltip("由当前人工直接认领进入进行中")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                match this.hub.flow_claim_task(ws_id, &key_claim, "user") {
                                    Ok(t) => this.set_notice(
                                        false,
                                        format!("已认领任务 {}", t.key),
                                        cx,
                                    ),
                                    Err(e) => {
                                        this.set_notice(true, format!("认领失败: {e:#}"), cx)
                                    }
                                }
                                cx.notify();
                            })),
                    );
            }
            right = right.child(
                Button::new("task-detail-manual-done")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .label("标记完成")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.request_manual_complete_task(key_manual.clone(), cx);
                    })),
            );
        }
        SwarmTaskStatus::Doing => {
            if is_manual {
                let key_bug = key.clone();
                let title_bug = task.title.clone();
                let key_reopen = key.clone();
                right = right
                    .child(
                        Button::new("task-detail-manual-accept")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("验收通过")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let note_raw = this
                                    .board_manual_accept_note_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let note = (!note_raw.is_empty()).then_some(note_raw);
                                this.request_manual_complete_task_with_note(
                                    key_manual.clone(),
                                    note,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("task-detail-manual-bug")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Bug)
                            .label("提 Bug")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_bug_modal_for_task(
                                    key_bug.clone(),
                                    title_bug.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("task-detail-manual-reopen")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RotateCcw)
                            .label("退回待办")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_reopen_task(key_reopen.clone(), cx);
                            })),
                    );
            } else {
                let key_reopen = key.clone();
                right = right
                    .child(
                        Button::new("task-detail-advance")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::SendHorizontal)
                            .label("提交审查")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_submit_task(key_adv.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("task-detail-doing-reopen")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RotateCcw)
                            .label("退回待办")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_reopen_task(key_reopen.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("task-detail-manual-done")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("标记完成")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_manual_complete_task(key_manual.clone(), cx);
                            })),
                    );
            }
        }
        SwarmTaskStatus::Review => {
            right = right.child(
                Button::new("task-detail-advance")
                    .primary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .label("通过勾选")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.board_approve_task(key_adv.clone(), cx);
                    })),
            );
            if is_manual {
                let key_reopen = key.clone();
                right = right.child(
                    Button::new("task-detail-review-reopen")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RotateCcw)
                        .label("重开待办")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_reopen_task(key_reopen.clone(), cx);
                        })),
                );
            } else {
                let key_review = key.clone();
                right = right.child(
                    Button::new("task-detail-dispatch-code-review")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::SearchCheck)
                        .label("派发独立审查")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_dispatch_code_review(key_review.clone(), cx);
                        })),
                );
            }
        }
        SwarmTaskStatus::Done => {
            right = right.child(
                Button::new("task-detail-advance")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::RotateCcw)
                    .label("重开待办")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.board_reopen_task(key_adv.clone(), cx);
                    })),
            );
        }
    }

    h_flex()
        .w_full()
        .min_h(px(48.))
        .flex_shrink_0()
        .px_5()
        .py_2()
        .gap_3()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(left)
        .child(right)
        .into_any_element()
}

fn render_task_detail_attrs(
    task: &FlowTask,
    all_tasks: &[FlowTask],
    ai_names: &[String],
    external_code_review: bool,
    review_candidates: &[String],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let key = task.key.clone();
    let is_manual = is_manual_acceptance_task(task);

    let cur_assign = task.assignee.clone();
    let cur_rev = task.reviewer.clone();

    let mut deps_row = h_flex().flex_1().min_w(px(0.)).gap_1p5().flex_wrap().items_center();
    if task.depends_on.is_empty() {
        deps_row = deps_row.child(
            div()
                .text_xs()
                .text_color(tokens.text_muted)
                .child("无前置依赖"),
        );
    } else {
        for dep_key in &task.depends_on {
            let dep_done = all_tasks
                .iter()
                .find(|t| &t.key == dep_key)
                .is_some_and(|t| t.status == SwarmTaskStatus::Done);
            let tone = if dep_done {
                &tokens.success
            } else {
                &tokens.warning
            };
            deps_row = deps_row.child(ui_tokens::status_pill(
                format!("{dep_key}{}", if dep_done { " · 已完成" } else { " · 未完成" }),
                tone,
            ));
        }
    }

    let other_keys: Vec<String> = all_tasks
        .iter()
        .filter(|t| t.key != key)
        .map(|t| t.key.clone())
        .take(8)
        .collect();
    if !other_keys.is_empty() {
        let k_dep_menu = key.clone();
        let cur_deps = task.depends_on.clone();
        let w_dep = cx.weak_entity();
        deps_row = deps_row.child(
            Button::new("task-attr-deps-edit")
                .ghost()
                .with_size(Size::XSmall)
                .label("调整 ▾")
                .dropdown_menu(move |mut menu, _, _| {
                    for dk in &other_keys {
                        let active = cur_deps.contains(dk);
                        let mut next_deps = cur_deps.clone();
                        if active {
                            next_deps.retain(|x| x != dk);
                        } else {
                            next_deps.push(dk.clone());
                        }
                        let kc = k_dep_menu.clone();
                        let w = w_dep.clone();
                        menu = menu.item(
                            PopupMenuItem::new(dk.clone())
                                .checked(active)
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = w.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            if let Some(ws_id) = this.active_workspace_id {
                                                let _ = this.hub.flow_update_task_meta(
                                                    ws_id,
                                                    &kc,
                                                    None,
                                                    None,
                                                    Some(next_deps.clone()),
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
        );
    }

    let acceptance_el = if is_manual {
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(ui_tokens::status_pill("人工验收", &tokens.purple))
    } else if external_code_review {
        let k_rev = key.clone();
        let w_rev = cx.weak_entity();
        let names_r = review_candidates.to_vec();
        let cur_rev_menu = cur_rev.clone();
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(ui_tokens::status_pill("自动检查", &tokens.info))
            .child(
                Button::new("task-attr-reviewer-picker")
                    .ghost()
                    .with_size(Size::XSmall)
                    .label(format!(
                        "{} ▾",
                        cur_rev
                            .as_deref()
                            .map(|r| format!("审查 @{r}"))
                            .unwrap_or_else(|| "默认审查".to_string())
                    ))
                    .dropdown_menu(move |mut menu, _, _| {
                        let w0 = w_rev.clone();
                        let k0 = k_rev.clone();
                        menu = menu.item(
                            PopupMenuItem::new("无独立审查")
                                .checked(cur_rev_menu.is_none())
                                .on_click(move |_, _, cx| {
                                    if let Some(ent) = w0.upgrade() {
                                        ent.update(cx, |this, cx| {
                                            if let Some(ws_id) = this.active_workspace_id {
                                                if let Err(e) = this.hub.flow_update_task_meta(
                                                    ws_id,
                                                    &k0,
                                                    None,
                                                    Some(String::new()),
                                                    None,
                                                ) {
                                                    this.set_notice(
                                                        true,
                                                        format!("更新审查人失败: {e:#}"),
                                                        cx,
                                                    );
                                                }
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
                                    .checked(cur_rev_menu.as_deref() == Some(n.as_str()))
                                    .on_click(move |_, _, cx| {
                                        if let Some(ent) = w.upgrade() {
                                            ent.update(cx, |this, cx| {
                                                if let Some(ws_id) = this.active_workspace_id {
                                                    if let Err(e) = this.hub.flow_update_task_meta(
                                                        ws_id,
                                                        &kc,
                                                        None,
                                                        Some(nc.clone()),
                                                        None,
                                                    ) {
                                                        this.set_notice(
                                                            true,
                                                            format!("更新审查人失败: {e:#}"),
                                                            cx,
                                                        );
                                                    }
                                                    cx.notify();
                                                }
                                            });
                                        }
                                    }),
                            );
                        }
                        menu
                    }),
            )
    } else {
        let label = cur_rev
            .as_deref()
            .map(|r| format!("自动检查 · 审查 @{r}"))
            .unwrap_or_else(|| "自动检查 · 内部自审".to_string());
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(ui_tokens::status_pill(label, &tokens.info))
    };

    v_flex()
        .w_full()
        .p_3()
        .gap_2p5()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_sidebar(theme))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child("执行者"),
                )
                .child(h_flex().flex_1().min_w(px(0.)).child(if is_manual {
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(if cur_assign.is_some() {
                            "@user"
                        } else {
                            "待人工认领"
                        })
                        .into_any_element()
                } else {
                    let k_assign = key.clone();
                    let w_assign = cx.weak_entity();
                    let names_a = ai_names.to_vec();
                    Button::new("task-attr-assignee-picker")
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
                            if names_a.is_empty() {
                                menu = menu.item(PopupMenuItem::new("暂无在线 AI 终端"));
                            } else {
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
                                                        if let Some(ws_id) =
                                                            this.active_workspace_id
                                                        {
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
                            }
                            menu
                        })
                        .into_any_element()
                })),
        )
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .pt(px(2.))
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child("前置依赖"),
                )
                .child(deps_row),
        )
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(72.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child("验收方式"),
                )
                .child(h_flex().flex_1().min_w(px(0.)).child(acceptance_el)),
        )
        .into_any_element()
}

fn render_task_detail_findings(
    task: &FlowTask,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    if task.findings.is_empty() {
        return None;
    }
    let tokens = UiTokens::from_theme(theme);
    let mut box_el = v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(format!("审查意见 ({})", task.findings.len())),
        );

    for (idx, f) in task.findings.iter().enumerate() {
        let tone = if f.resolved {
            &tokens.success
        } else {
            &tokens.warning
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
        let row_hover = tokens.row_hover;

        box_el = box_el.child(
            v_flex()
                .id(SharedString::from(format!("task-detail-finding-{idx}")))
                .w_full()
                .p_2()
                .gap_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .cursor_pointer()
                .bg(ui_tokens::surface_sidebar(theme))
                .hover(move |s| s.bg(row_hover))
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
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tone.fg)
                                .child(format!("[{}] {loc}", f.severity)),
                        )
                        .child(ui_tokens::status_pill(
                            if f.resolved { "已解决" } else { "待处理" },
                            tone,
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_primary)
                        .child(comment),
                ),
        );
    }

    Some(box_el.into_any_element())
}

fn render_task_detail_timeline(
    ws_id: uuid::Uuid,
    task: &FlowTask,
    overlay: &FlowRuntimeOverlay,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let linked_bugs: Vec<(u32, String)> = overlay
        .bugs
        .iter()
        .filter(|b| {
            b.related_task.as_deref() == Some(task.key.as_str())
                || b.fix_task_key.as_deref() == Some(task.key.as_str())
        })
        .map(|b| (b.id, b.title.clone()))
        .collect();

    let mut meta_chips = h_flex().gap_1p5().flex_wrap().items_center();
    let mut ver_parts = Vec::new();
    let mut ver_tip_parts = Vec::new();
    if overlay.proposal_version > 0 {
        ver_parts.push(format!("v{}", overlay.proposal_version));
        ver_tip_parts.push(format!("需求版本 v{}", overlay.proposal_version));
    }
    if overlay.design_revision > 0 {
        ver_parts.push(format!("r{}", overlay.design_revision));
        ver_tip_parts.push(format!("方案修订 r{}", overlay.design_revision));
    }
    if task.revision > 1 {
        ver_parts.push(format!("任务 r{}", task.revision));
        ver_tip_parts.push(format!("任务修订 r{}", task.revision));
    }
    if !ver_parts.is_empty() {
        let ver_summary = ver_parts.join(" · ");
        let ver_tip = ver_tip_parts.join(" · ");
        meta_chips = meta_chips.child(
            div()
                .id("task-timeline-version-summary")
                .px_1p5()
                .py(px(1.5))
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(tokens.surface_elevated)
                .border_1()
                .border_color(tokens.border_subtle)
                .font_family("Menlo")
                .text_xs()
                .text_color(tokens.text_secondary)
                .tooltip(move |window, cx| Tooltip::new(ver_tip.clone()).build(window, cx))
                .child(ver_summary),
        );
    }
    for (bug_id, bug_title) in linked_bugs {
        meta_chips = meta_chips.child(
            Button::new(SharedString::from(format!("task-timeline-bug-{bug_id}")))
                .secondary()
                .with_size(Size::XSmall)
                .label(format!("BUG-{bug_id}"))
                .tooltip(bug_title)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.board_selected_bug_id.insert(ws_id, bug_id);
                    this.set_board_sub_view_for(ws_id, BoardSubView::Bugs);
                    cx.notify();
                })),
        );
    }

    let mut card = v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::card_surface_bg(theme))
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(format!("变更记录时间轴 ({})", task.history.len())),
                )
                .child(meta_chips),
        );

    if task.history.is_empty() {
        card = card.child(
            div()
                .text_xs()
                .text_color(tokens.text_muted)
                .child("暂无流转记录"),
        );
    } else {
        for ev in task.history.iter().rev().take(20) {
            card = card.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_start()
                    .py_0p5()
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(tokens.text_muted)
                            .child(format_task_ts(ev.timestamp)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui_tokens::accent_primary(theme))
                            .child(format!("@{}", ev.actor)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1()
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .child(task_event_kind_label(&ev.kind).to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(tokens.text_primary)
                            .child(ev.note.clone()),
                    ),
            );
        }
    }

    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_task_detail_pane(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    task: &FlowTask,
    all_tasks: &[FlowTask],
    overlay: &FlowRuntimeOverlay,
    terminals: &[Arc<ManagedTerminal>],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let key = task.key.clone();
    let is_manual = is_manual_acceptance_task(task);
    let is_editing = app.board_editing_task_key.as_deref() == Some(key.as_str());
    let ai_names: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.provider_id != "shell")
        .map(|t| t.agent_name.clone())
        .collect();
    let cfg = app.hub.workspace_flow_config(ws_id);
    let skey = if cfg.mode == FlowMode::Scratch {
        "_scratch".to_string()
    } else {
        overlay_storage_key(cfg.active_change.as_deref())
    };
    let review_candidates =
        eligible_code_review_candidates(&skey, task.assignee.as_deref(), terminals);

    let mut body = v_flex()
        .id("tasks-detail-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_y_scroll()
        .p_5()
        .gap_4();

    // 1. 按需状态告警（超轮次升级 / 终端停止提示 / 人工完成二次确认）
    if task.escalated {
        let key_esc_pass = key.clone();
        let key_esc_cont = key.clone();
        body = body.child(
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.danger.border)
                .bg(tokens.danger.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.danger.fg)
                        .child("自动审查已超轮次上限，请人工裁决"),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("task-detail-esc-pass")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("拍板通过")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(key_esc_pass.clone(), true, cx);
                                })),
                        )
                        .child(
                            Button::new("task-detail-esc-continue")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("重置轮次")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(
                                        key_esc_cont.clone(),
                                        false,
                                        cx,
                                    );
                                })),
                        ),
                ),
        );
    }

    let target_alive = is_task_assignee_alive(task.assignee.as_deref(), terminals);
    if should_show_stop_hook_hint(task, target_alive) {
        let assign_name = clean_assignee(task.assignee.as_deref())
            .unwrap_or("终端")
            .to_string();
        let hint_msg = stop_hook_hint_message(&assign_name);
        let assign_focus = assign_name.clone();
        let focus_tooltip = format!("跳转并聚焦 @{assign_name} 终端");
        let key_hint = key.clone();
        let key_dismiss = key.clone();
        body = body.child(
            h_flex()
                .w_full()
                .p_2p5()
                .gap_2()
                .items_center()
                .justify_between()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.warning.fg)
                        .child(hint_msg),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            Button::new("task-detail-stop-hint-focus")
                                .secondary()
                                .with_size(Size::XSmall)
                                .tooltip(focus_tooltip)
                                .label("查看终端")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.focus_workspace_terminal(
                                        ws_id,
                                        &assign_focus,
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("task-detail-stop-hint-submit")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("提交审查")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_submit_task(key_hint.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("task-detail-stop-hint-dismiss")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("× 忽略")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_dismiss_stop_hook_hint(key_dismiss.clone(), cx);
                                })),
                        ),
                ),
        );
    } else if should_show_offline_doing_banner(task, target_alive) {
        let key_offline_reopen = key.clone();
        let key_offline_redispatch = key.clone();
        let offline_msg = offline_doing_banner_message(task.assignee.as_deref());
        body = body.child(
            h_flex()
                .w_full()
                .p_2p5()
                .gap_2()
                .items_center()
                .justify_between()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(14.0))
                                .text_color(tokens.warning.fg),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.warning.fg)
                                .child(offline_msg),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_shrink_0()
                        .child(
                            Button::new("task-detail-offline-reopen")
                                .secondary()
                                .with_size(Size::XSmall)
                                .label("退回待办")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_reopen_task(key_offline_reopen.clone(), cx);
                                })),
                        )
                        .child(
                            Button::new("task-detail-offline-redispatch")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("重新派发")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_dispatch_task(
                                        key_offline_redispatch.clone(),
                                        None,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                ),
        );
    }

    if should_show_review_undelivered_banner(task) {
        body = body.child(
            h_flex()
                .w_full()
                .p_2p5()
                .gap_2()
                .items_center()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    Icon::new(LucideIcon::Clock)
                        .size(px(14.0))
                        .text_color(tokens.warning.fg),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.warning.fg)
                        .child("等待审查（未自动投递）"),
                ),
        );
    }

    if let Some((confirm_key, reasons, confirm_note)) = &app.confirming_manual_complete_task
        && confirm_key == &key
        && task.status != SwarmTaskStatus::Done
    {
        body = body.child(render_manual_complete_confirm(
            &key,
            reasons,
            confirm_note.clone(),
            theme,
            cx,
        ));
    }

    // 2. 属性区（执行者 / 前置依赖 / 验收方式）
    body = body.child(render_task_detail_attrs(
        task,
        all_tasks,
        &ai_names,
        cfg.external_code_review,
        &review_candidates,
        theme,
        cx,
    ));

    // 3. 正文区（任务完整说明 + 背景分组元信息 + note）
    if is_editing {
        body = body.child(
            v_flex()
                .w_full()
                .gap_2()
                .child(Input::new(&app.board_edit_task_input).small())
                .child(
                    h_flex()
                        .gap_1p5()
                        .justify_end()
                        .child(
                            Button::new("task-detail-edit-cancel")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.board_editing_task_key = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("task-detail-edit-save")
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
        let mut content_box = v_flex()
            .w_full()
            .p_3()
            .gap_2()
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(ui_tokens::card_surface_bg(theme))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child(task.title.clone()),
            );
        if !task.group.trim().is_empty() {
            content_box = content_box.child(
                div()
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .child(format!("所属模块: {}", task.group.trim())),
            );
        }
        if !task.note.trim().is_empty() {
            content_box = content_box.child(
                div()
                    .w_full()
                    .pt_2()
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_primary)
                    .child(task.note.trim().to_string()),
            );
        }
        body = body.child(content_box);
    }

    // 4. 审查意见 Findings
    if let Some(findings_el) = render_task_detail_findings(task, theme, cx) {
        body = body.child(findings_el);
    }

    // 5. 进行中人工验收结论 / 热转交 / 待审查与已完成备注输入与推进动作
    if task.status == SwarmTaskStatus::Doing && is_manual {
        body = body.child(
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.border_default)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("验收结论（可选）"),
                )
                .child(Input::new(&app.board_manual_accept_note_input).small()),
        );
    } else if task.status == SwarmTaskStatus::Doing && !is_manual && ai_names.len() > 1 {
        let w_swap = cx.weak_entity();
        let k_swap = key.clone();
        let cur_asg = task.assignee.clone();
        let names_swap = ai_names;
        body = body.child(
            h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .p_3()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.border_default)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child("任务接力调度"),
                )
                .child(
                    Button::new("task-detail-hotswap")
                        .secondary()
                        .with_size(Size::XSmall)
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
                                    PopupMenuItem::new(format!("转交给 @{n} 接力")).on_click(
                                        move |_, _, cx| {
                                            if let Some(ent) = w.upgrade() {
                                                ent.update(cx, |this, cx| {
                                                    this.board_hot_swap_task(
                                                        kc.clone(),
                                                        target.clone(),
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
                ),
        );
    } else if matches!(
        task.status,
        SwarmTaskStatus::Review | SwarmTaskStatus::Done
    ) {
        let key_reject = key.clone();
        let reject_btn_id = if task.status == SwarmTaskStatus::Review {
            "task-detail-review-reject"
        } else {
            "task-detail-done-reject"
        };
        let reject_btn_label = if task.status == SwarmTaskStatus::Review {
            "打回修改"
        } else {
            "带意见打回"
        };
        body = body.child(
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.border_default)
                .bg(ui_tokens::card_surface_bg(theme))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(if task.status == SwarmTaskStatus::Review {
                            "审查打回意见"
                        } else {
                            "带意见打回重开"
                        }),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().min_w(px(0.)).child(Input::new(&app.board_reject_input).small()))
                        .child(
                            Button::new(reject_btn_id)
                                .secondary()
                                .with_size(Size::Small)
                                .icon(LucideIcon::Undo2)
                                .label(reject_btn_label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.board_reject_task_from_ui(key_reject.clone(), window, cx);
                                })),
                        ),
                ),
        );
    }

    // 6. 底部关联变更记录时间轴
    body = body.child(render_task_detail_timeline(
        ws_id, task, overlay, theme, cx,
    ));

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(render_task_detail_header(ws_id, task, theme, cx))
        .child(body)
        .into_any_element()
}

/// 「开发」阶段同构双栏工作台
pub(crate) fn render_tasks_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    app.consume_pending_manual_accept_note_clear(window, cx);
    let theme = cx.theme().clone();
    let Some(ws_id) = app.active_workspace_id else {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::ListTodo,
                "请先选择工作区",
                "选择工作区后查看",
                &theme,
            ))
            .into_any_element();
    };

    let overlay = app.hub.flow_get_overlay(ws_id);
    let tasks = app.active_flow_tasks(ws_id);
    let checks = app.hub.flow_checks(ws_id);
    let terminals = app.hub.workspace_terminals(ws_id);
    let active_filter = app
        .board_task_filter
        .get(&ws_id)
        .copied()
        .unwrap_or(TaskFilterTab::All);

    let external_code_review = app.hub.workspace_flow_config(ws_id).external_code_review;
    let subbar_el = render_tasks_subbar(
        ws_id,
        active_filter,
        &tasks,
        &checks,
        external_code_review,
        &theme,
        cx,
    );

    let tokens = UiTokens::from_theme(&theme);
    let drift_banner_el = if overlay.design_revision > overlay.tasks_synced_design_rev
        && !tasks.is_empty()
    {
        Some(subbar::render_drift_banner(
            "tasks-design-revision-banner",
            &tokens.warning,
            "方案已修订 · 待核对任务",
            "核对标记",
            |this, _, cx| {
                this.confirm_mark_design_synced(cx);
            },
            cx,
        ))
    } else {
        None
    };

    let dispatch_bar_el =
        subbar::render_active_dispatch_bar(app, ws_id, &["apply"], &theme, cx);

    let filtered: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| task_matches_filter(t, active_filter))
        .collect();

    let selected_task = app
        .board_selected_task_key
        .as_deref()
        .and_then(|k| filtered.iter().copied().find(|t| t.key == k))
        .or_else(|| filtered.first().copied())
        .cloned();
    let selected_key = selected_task.as_ref().map(|t| t.key.clone());

    let list_title = format!("任务清单 ({})", filtered.len());
    let list_header_extra = Some(
        Button::new("tasks-list-new-btn")
            .ghost()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Plus)
            .label("新建")
            .tooltip("新建任务 (⌘N)")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_create_task_modal(window, cx);
            }))
            .into_any_element(),
    );

    let list_body = render_task_list_pane(
        &filtered,
        &tasks,
        selected_key.as_deref(),
        &terminals,
        &theme,
        cx,
    );

    let detail_pane = match selected_task.as_ref() {
        Some(task) => render_task_detail_pane(
            app, ws_id, task, &tasks, &overlay, &terminals, &theme, cx,
        ),
        None => v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::ListTodo,
                if tasks.is_empty() {
                    "暂无开发任务"
                } else {
                    "当前筛选暂无任务"
                },
                if tasks.is_empty() {
                    "可新建或由方案生成"
                } else {
                    "可切换上方筛选条件"
                },
                &theme,
            ))
            .into_any_element(),
    };

    let dual_pane = subbar::render_dual_pane_workspace(
        list_title,
        list_header_extra,
        list_body,
        detail_pane,
        &theme,
    );

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(subbar_el)
        .when_some(drift_banner_el, |el, banner| el.child(banner))
        .when_some(dispatch_bar_el, |el, bar| el.child(bar))
        .child(dual_pane)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[::core::prelude::v1::test]
    fn event_kind_label_maps_manual_complete_and_session_released() {
        assert_eq!(task_event_kind_label("manual_complete"), "标记完成");
        assert_eq!(task_event_kind_label("manual_completed"), "标记完成");
        assert_eq!(task_event_kind_label("session_released"), "会话释放");
        assert_eq!(task_event_kind_label("review_delivered"), "已投递审查");
        assert_eq!(task_event_kind_label("md_checked_pending_review"), "勾选待审");
        assert_eq!(task_event_kind_label("review_escalated"), "审查升级");
        assert_eq!(task_event_kind_label("parallel_dispatched"), "并行派发");
    }

    #[::core::prelude::v1::test]
    fn review_undelivered_banner_respects_escalated_manual_and_delivered_guards() {
        let mut review_undelivered = task("1.1", "实现功能", SwarmTaskStatus::Review);
        assert!(should_show_review_undelivered_banner(&review_undelivered));

        review_undelivered.escalated = true;
        assert!(!should_show_review_undelivered_banner(&review_undelivered));

        let mut review_delivered = task("1.2", "实现功能", SwarmTaskStatus::Review);
        review_delivered.review_delivered = true;
        assert!(!should_show_review_undelivered_banner(&review_delivered));

        let manual_title = task("9.1", "[人工验收] 页面验收", SwarmTaskStatus::Review);
        assert!(!should_show_review_undelivered_banner(&manual_title));

        let mut manual_group = task("9.2", "页面验收", SwarmTaskStatus::Review);
        manual_group.group = "[人工验收] 手工核验".to_string();
        assert!(!should_show_review_undelivered_banner(&manual_group));

        let doing = task("1.3", "实现功能", SwarmTaskStatus::Doing);
        assert!(!should_show_review_undelivered_banner(&doing));
    }

    #[::core::prelude::v1::test]
    fn eligible_code_review_candidates_filters_non_compliant_and_self_review() {
        let terminals = [
            ("agy-free", "claude", true, None),
            ("agy-critic", "claude", true, Some("critic")),
            ("agy-impl", "claude", true, Some("implement")),
            ("shell", "shell", true, Some("code_review:chg-a")),
            ("agy-dead", "codex", false, Some("code_review:chg-a")),
            ("agy-other-chg", "codex", true, Some("code_review:chg-b")),
            ("agy-self", "claude", true, Some("code_review:chg-a")),
            ("agy-rev-1", "codex", true, Some("code_review:chg-a")),
            ("agy-rev-2", "gemini", true, Some("code_review:chg-a")),
        ];
        assert_eq!(
            eligible_code_review_candidates_in("chg-a", Some("@agy-self"), &terminals),
            vec!["agy-rev-1".to_string(), "agy-rev-2".to_string()]
        );
        assert_eq!(
            eligible_code_review_candidates_in("chg-a", Some(" agy-self "), &terminals),
            vec!["agy-rev-1".to_string(), "agy-rev-2".to_string()]
        );
        assert_eq!(
            eligible_code_review_candidates_in("chg-a", None, &terminals),
            vec![
                "agy-self".to_string(),
                "agy-rev-1".to_string(),
                "agy-rev-2".to_string(),
            ]
        );
        assert!(eligible_code_review_candidates_in("", None, &terminals).is_empty());
    }

    #[::core::prelude::v1::test]
    fn task_assignee_alive_filters_shell_and_cleans_prefix() {
        let terminals = [
            ("agy-1", "claude", true),
            ("shell", "shell", true),
            ("agy-2", "codex", false),
        ];
        assert!(is_task_assignee_alive_in(Some("agy-1"), &terminals));
        assert!(is_task_assignee_alive_in(Some(" @agy-1 "), &terminals));
        assert!(!is_task_assignee_alive_in(Some("shell"), &terminals));
        assert!(!is_task_assignee_alive_in(Some("agy-2"), &terminals));
        assert!(!is_task_assignee_alive_in(Some(""), &terminals));
        assert!(!is_task_assignee_alive_in(Some("  @  "), &terminals));
        assert!(!is_task_assignee_alive_in(None, &terminals));
    }

    #[::core::prelude::v1::test]
    fn stop_hook_hint_and_offline_banner_are_mutually_exclusive() {
        let mut normal_doing = task("1.1", "实现功能", SwarmTaskStatus::Doing);
        normal_doing.stop_hook_hint = true;
        normal_doing.assignee = Some("agy-1".to_string());
        assert!(should_show_stop_hook_hint(&normal_doing, true));
        assert!(!should_show_offline_doing_banner(&normal_doing, true));
        assert!(!should_show_stop_hook_hint(&normal_doing, false));
        assert!(should_show_offline_doing_banner(&normal_doing, false));

        let mut doing_no_hint = task("1.1b", "实现功能", SwarmTaskStatus::Doing);
        doing_no_hint.assignee = Some("agy-1".to_string());
        assert!(!should_show_stop_hook_hint(&doing_no_hint, true));
        assert!(!should_show_offline_doing_banner(&doing_no_hint, true));
        assert!(!should_show_stop_hook_hint(&doing_no_hint, false));
        assert!(should_show_offline_doing_banner(&doing_no_hint, false));

        let mut manual_doing = task("9.1", "[人工验收] 验证页面", SwarmTaskStatus::Doing);
        manual_doing.stop_hook_hint = true;
        assert!(!should_show_stop_hook_hint(&manual_doing, true));
        assert!(!should_show_offline_doing_banner(&manual_doing, false));

        let mut human_doing = task("1.2", "普通任务", SwarmTaskStatus::Doing);
        human_doing.stop_hook_hint = true;
        human_doing.assignee = Some("user".to_string());
        assert!(!should_show_stop_hook_hint(&human_doing, true));
        assert!(!should_show_offline_doing_banner(&human_doing, false));

        let mut human_at = task("1.3", "普通任务", SwarmTaskStatus::Doing);
        human_at.stop_hook_hint = true;
        human_at.assignee = Some("@user".to_string());
        assert!(!should_show_stop_hook_hint(&human_at, true));
        assert!(!should_show_offline_doing_banner(&human_at, false));

        let mut normal_review = task("1.4", "待审任务", SwarmTaskStatus::Review);
        normal_review.stop_hook_hint = true;
        normal_review.assignee = Some("agy-1".to_string());
        assert!(!should_show_stop_hook_hint(&normal_review, true));
        assert!(!should_show_offline_doing_banner(&normal_review, false));

        assert_eq!(
            stop_hook_hint_message("agy-1"),
            "@agy-1 已空闲，任务仍在进行中"
        );
    }

    #[::core::prelude::v1::test]
    fn offline_doing_banner_message_handles_empty_and_named_assignees() {
        assert_eq!(
            offline_doing_banner_message(Some("@agy-1")),
            "执行会话 @agy-1 已离线或已删除，任务无法继续自动推进"
        );
        assert_eq!(
            offline_doing_banner_message(Some("agy-2")),
            "执行会话 @agy-2 已离线或已删除，任务无法继续自动推进"
        );
        assert_eq!(
            offline_doing_banner_message(None),
            "未绑定在线执行会话，任务无法继续自动推进"
        );
        assert_eq!(
            offline_doing_banner_message(Some("")),
            "未绑定在线执行会话，任务无法继续自动推进"
        );
        assert_eq!(
            offline_doing_banner_message(Some("@")),
            "未绑定在线执行会话，任务无法继续自动推进"
        );
    }
}
