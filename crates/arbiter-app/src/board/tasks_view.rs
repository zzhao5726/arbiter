use std::collections::HashSet;
use std::sync::Arc;

use arbiter_swarm::flow::persisted_review_authors;
use arbiter_swarm::{
    FlowCheckItem, FlowCheckStatus, FlowMode, FlowRuntimeOverlay, FlowTask, ManagedTerminal,
    PendingReviewBatchSummary, REVIEW_BATCH_IDLE_FLUSH_SECS, REVIEW_BATCH_MAX_WAIT_SECS,
    SwarmTaskStatus, is_task_blocked, overlay_storage_key, unfinished_task_dependencies,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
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
    ArbiterApp, BoardSubView, MainTab, TaskFilterTab, is_human_actor, is_manual_acceptance_task,
    is_reviewable_code_review_task, is_undelivered_code_review_task,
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
        "escalation_reset" => "重置轮次续派",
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
    is_undelivered_code_review_task(task)
}

pub(crate) fn review_undelivered_banner_message(task: &FlowTask) -> String {
    const FALLBACK: &str = "系统未记录具体原因，请手动派发独立审查";
    let note = if !task.review_dispatch_note.trim().is_empty() {
        task.review_dispatch_note.trim()
    } else if let Some(event) = task
        .history
        .iter()
        .rev()
        .find(|event| event.kind == "review_pending_undelivered")
        && !event.note.trim().is_empty()
    {
        event.note.trim()
    } else {
        FALLBACK
    };
    let reason = note.trim_start_matches("等待审查（未自动投递）：").trim();
    if reason.is_empty() {
        return format!(
            "等待审查（未自动投递）· {FALLBACK} · 请在右上角点击「审查通过」或「派发独立审查」"
        );
    }
    format!("等待审查（未自动投递）· {reason} · 请在右上角点击「审查通过」或「派发独立审查」")
}

fn eligible_code_review_candidates_entries<'a>(
    change_key: &str,
    exclude_authors: &HashSet<String>,
    entries: impl IntoIterator<Item = (&'a str, &'a str, bool)>,
) -> Vec<String> {
    if change_key.trim().is_empty() {
        return Vec::new();
    }
    entries
        .into_iter()
        .filter(|(name, provider_id, is_alive)| {
            let clean_name = name.trim().trim_start_matches('@');
            *is_alive && *provider_id != "shell" && !exclude_authors.contains(clean_name)
        })
        .map(|(name, _, _)| name.to_string())
        .collect()
}

#[cfg(test)]
pub(crate) fn eligible_code_review_candidates_in(
    change_key: &str,
    assignee: Option<&str>,
    terminals: &[(&str, &str, bool, Option<&str>)],
) -> Vec<String> {
    let authors: HashSet<String> = clean_assignee(assignee)
        .map(str::to_string)
        .into_iter()
        .collect();
    eligible_code_review_candidates_entries(
        change_key,
        &authors,
        terminals
            .iter()
            .map(|(name, provider_id, is_alive, _phase_tag)| (*name, *provider_id, *is_alive)),
    )
}

pub(crate) fn eligible_code_review_candidates(
    change_key: &str,
    task: &FlowTask,
    terminals: &[Arc<ManagedTerminal>],
) -> Vec<String> {
    let authors = persisted_review_authors(task);
    eligible_code_review_candidates_entries(
        change_key,
        &authors,
        terminals.iter().map(|t| {
            (
                t.agent_name.as_str(),
                t.provider_id.as_str(),
                t.is_alive(),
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum DevSubbarReviewState<'a> {
    /// 状态 1：无非人工待审任务且无待汇聚批次 -> 隐藏
    Hidden,
    /// 状态 2：存在待汇聚批次 -> 展示「等待批次完成 (m/n)」+ 可点击「立即合并审查 (m)」
    WaitingBatch {
        batch: &'a PendingReviewBatchSummary,
        pending_count: usize,
        total_count: usize,
    },
    /// 状态 3：无待汇聚批次，但有可立即合批的未投递非人工待审任务 -> 展示「合并审查待审 (N)」
    MergePending { undelivered_count: usize },
    /// 状态 4：无待汇聚批次且全部非人工待审任务均已投递 -> 置灰「审查待审 (0)」
    AllDelivered,
}

fn resolve_dev_subbar_review_state<'a>(
    tasks: &[FlowTask],
    pending_review_batch: Option<&'a PendingReviewBatchSummary>,
) -> DevSubbarReviewState<'a> {
    let review_total = tasks
        .iter()
        .filter(|task| is_reviewable_code_review_task(task))
        .count();
    let review_undelivered = tasks
        .iter()
        .filter(|task| is_undelivered_code_review_task(task))
        .count();
    if let Some(batch) = pending_review_batch.filter(|b| b.pending_count > 0) {
        let pending_count = batch.pending_count;
        let total_count = batch.total_count.max(pending_count);
        return DevSubbarReviewState::WaitingBatch {
            batch,
            pending_count,
            total_count,
        };
    }
    if review_total == 0 {
        DevSubbarReviewState::Hidden
    } else if review_undelivered > 0 {
        DevSubbarReviewState::MergePending {
            undelivered_count: review_undelivered,
        }
    } else {
        DevSubbarReviewState::AllDelivered
    }
}

fn render_dev_subbar_review_control(
    review_state: &DevSubbarReviewState<'_>,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    match review_state {
        DevSubbarReviewState::Hidden => None,
        DevSubbarReviewState::WaitingBatch {
            batch,
            pending_count,
            total_count,
        } => {
            let pending_count = *pending_count;
            let total_count = *total_count;
            let tasks_desc = if batch.task_keys.is_empty() {
                format!("批次内已就绪 {pending_count} 项待审任务")
            } else {
                let keys = batch
                    .task_keys
                    .iter()
                    .map(|k| format!("#{k}"))
                    .collect::<Vec<_>>()
                    .join("、");
                format!("批次内已就绪任务：{keys}")
            };
            let waiting_tip = format!(
                "等待同批并行任务完成后合并为单包审查（{pending_count}/{total_count}）。\n{tasks_desc}\n双保险兜底：执行者全部空闲满 {REVIEW_BATCH_IDLE_FLUSH_SECS}s 或总等待满 {REVIEW_BATCH_MAX_WAIT_SECS}s 将自动放行，也可点击「立即合并审查 ({pending_count})」提前投递。"
            );
            Some(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        h_flex()
                            .id("tasks-subbar-review-batch-waiting")
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py(px(2.0))
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .border_1()
                            .border_color(tokens.info.border)
                            .bg(tokens.info.bg)
                            .text_xs()
                            .text_color(tokens.info.fg)
                            .tooltip(move |window, cx| {
                                Tooltip::new(waiting_tip.clone()).build(window, cx)
                            })
                            .child(
                                Icon::new(LucideIcon::Clock)
                                    .size(px(12.0))
                                    .text_color(tokens.info.fg),
                            )
                            .child(format!("等待批次完成 ({pending_count}/{total_count})")),
                    )
                    .child(
                        Button::new("tasks-subbar-batch-code-review")
                            .with_size(Size::XSmall)
                            .secondary()
                            .label(format!("立即合并审查 ({pending_count})"))
                            .tooltip(
                                "立即结束等待，将当前已就绪待审任务合并为单份审查包投递至独立代码审查会话",
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.board_flush_pending_review_batch(cx);
                            })),
                    )
                    .into_any_element(),
            )
        }
        DevSubbarReviewState::MergePending { undelivered_count } => {
            let undelivered_count = *undelivered_count;
            Some(
                Button::new("tasks-subbar-batch-code-review")
                    .with_size(Size::XSmall)
                    .secondary()
                    .label(format!("合并审查待审 ({undelivered_count})"))
                    .tooltip(
                        "将全部未投递的非人工待审任务合并为单份审查包，统一投递至独立代码审查会话",
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.board_dispatch_all_pending_code_reviews(cx);
                    }))
                    .into_any_element(),
            )
        }
        DevSubbarReviewState::AllDelivered => Some(
            Button::new("tasks-subbar-batch-code-review")
                .with_size(Size::XSmall)
                .secondary()
                .disabled(true)
                .label("审查待审 (0)")
                .tooltip("全部待审任务均已投递，单条重派请使用详情右上角「派发独立审查」")
                .into_any_element(),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_tasks_subbar(
    ws_id: uuid::Uuid,
    active_filter: TaskFilterTab,
    tasks: &[FlowTask],
    checks: &[FlowCheckItem],
    external_code_review: bool,
    pending_review_batch: Option<&PendingReviewBatchSummary>,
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
    let review_state = resolve_dev_subbar_review_state(tasks, pending_review_batch);

    let right_slot = Some(
        h_flex()
            .items_center()
            .gap_3()
            .child(
                Switch::new("tasks-subbar-external-code-review-switch")
                    .with_size(Size::XSmall)
                    .checked(external_code_review)
                    .label(format!(
                        "外部代码交叉互审 · {}",
                        if external_code_review {
                            "严格互审"
                        } else {
                            "极速模式"
                        }
                    ))
                    .on_change(cx.listener(|this, _, _, cx| {
                        this.toggle_external_code_review(cx);
                    })),
            )
            .when_some(
                render_dev_subbar_review_control(&review_state, &tokens, cx),
                |el, ctrl| el.child(ctrl),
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

fn task_source_repo(task: &FlowTask, known_repos: &[String]) -> Option<String> {
    if let Some(sr) = task
        .source_repo
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(sr.to_string());
    }
    // 多仓任务来源缺失时，按已知仓名的 `repo:` 前缀回退归组
    let key = task.key.trim();
    for repo in known_repos {
        let repo = repo.trim();
        if !repo.is_empty() && key.starts_with(&format!("{repo}:")) {
            return Some(repo.to_string());
        }
    }
    None
}

fn display_task_key(task_key: &str, repo_name: Option<&str>, known_repos: &[String]) -> String {
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(repo) = repo_name.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(repo);
    }
    for repo in known_repos {
        let repo = repo.trim();
        if !repo.is_empty() && !candidates.contains(&repo) {
            candidates.push(repo);
        }
    }
    for repo in candidates {
        let colon = format!("{repo}:");
        if let Some(rest) = task_key.trim().strip_prefix(&colon) {
            return rest.to_string();
        }
    }
    task_key.to_string()
}

fn strip_task_repo_prefix(title: &str, repo_name: Option<&str>, known_repos: &[String]) -> String {
    let trimmed = title.trim_start();
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(repo) = repo_name.map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(repo);
    }
    for repo in known_repos {
        let repo = repo.trim();
        if !repo.is_empty() && !candidates.contains(&repo) {
            candidates.push(repo);
        }
    }
    for repo in candidates {
        let bracket = format!("[{repo}]");
        if let Some(rest) = trimmed.strip_prefix(&bracket) {
            return rest.trim_start().to_string();
        }
        let colon = format!("{repo}:");
        if let Some(rest) = trimmed.strip_prefix(&colon) {
            return rest.trim_start().to_string();
        }
        let full_colon = format!("{repo}：");
        if let Some(rest) = trimmed.strip_prefix(&full_colon) {
            return rest.trim_start().to_string();
        }
    }
    title.to_string()
}

#[allow(clippy::too_many_arguments)]
fn render_task_list_row(
    task: &FlowTask,
    display_key: String,
    display_title: String,
    all_tasks: &[FlowTask],
    selected_key: Option<&str>,
    terminals: &[Arc<ManagedTerminal>],
    tokens: &UiTokens,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let key = task.key.clone();
    let key_click = key.clone();
    let is_selected = selected_key == Some(key.as_str());
    let dot_color = task_status_tone(task.status, tokens).fg;
    let blocked = task.status != SwarmTaskStatus::Done && is_task_blocked(task, all_tasks);
    let group_name = SharedString::from(format!("task-row-hover-{key}"));

    let assignee_live_dot = task.assignee.as_deref().and_then(|name| {
        terminals
            .iter()
            .find(|t| t.agent_name == name && t.is_alive())
            .map(|t| ui_tokens::agent_state_color(t.agent_state(), theme))
    });

    let manual_blocked_acceptance =
        is_manual_acceptance_task(task) && task.status == SwarmTaskStatus::Todo && blocked;
    let has_status = blocked || task.assignee.is_some() || task.escalated;
    let status_el: Option<AnyElement> = if has_status {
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

    // 行内快捷操作：悬停或选中任务行时展示「完成 / 派发」图标按钮
    let quick_actions_el: Option<AnyElement> = {
        let mut quick = h_flex().items_center().gap(px(2.0)).occlude();
        let mut has_quick = false;
        if task.status != SwarmTaskStatus::Done {
            has_quick = true;
            let key_done = key.clone();
            let escalated_done = task.escalated;
            let mut complete_btn =
                Button::new(SharedString::from(format!("tasks-row-complete-{key}")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Check)
                    .tooltip(if manual_blocked_acceptance {
                        "存在未完成前置依赖，无法越序验收"
                    } else if escalated_done {
                        "拍板通过"
                    } else {
                        "快速完成"
                    })
                    .disabled(manual_blocked_acceptance);
            if !manual_blocked_acceptance {
                let inline_use_note = is_selected
                    && is_manual_acceptance_task(task)
                    && task.status == SwarmTaskStatus::Doing;
                complete_btn = complete_btn.on_click(cx.listener(move |this, _, window, cx| {
                    if escalated_done {
                        this.board_resolve_escalation(key_done.clone(), true, cx);
                    } else if inline_use_note {
                        let note_raw = this
                            .board_manual_accept_note_input
                            .read(cx)
                            .value()
                            .trim()
                            .to_string();
                        let note = (!note_raw.is_empty()).then_some(note_raw);
                        this.request_manual_complete_task_with_note(
                            key_done.clone(),
                            note,
                            window,
                            cx,
                        );
                    } else {
                        this.request_manual_complete_task(key_done.clone(), cx);
                    }
                }));
            }
            quick = quick.child(complete_btn);
        }
        let target_alive = is_task_assignee_alive(task.assignee.as_deref(), terminals);
        let offline_doing = should_show_offline_doing_banner(task, target_alive);
        if !is_manual_acceptance_task(task)
            && (task.status == SwarmTaskStatus::Todo || offline_doing)
        {
            has_quick = true;
            let key_dispatch = key.clone();
            quick = quick.child(
                Button::new(SharedString::from(format!("tasks-row-dispatch-{key}")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::Play)
                    .tooltip(if offline_doing {
                        "离线重派"
                    } else {
                        "快速派发"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.board_dispatch_task(key_dispatch.clone(), None, window, cx);
                    })),
            );
        }
        if !has_quick {
            None
        } else if is_selected {
            Some(quick.into_any_element())
        } else {
            Some(
                quick
                    .invisible()
                    .group_hover(group_name.clone(), |style| style.visible())
                    .into_any_element(),
            )
        }
    };

    let mut trailing = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.0))
        .text_xs()
        .text_color(tokens.text_muted);
    let mut has_trailing = false;
    if let Some(quick) = quick_actions_el {
        trailing = trailing.child(quick);
        has_trailing = true;
    }
    if let Some(status_el) = status_el {
        trailing = trailing.child(status_el);
        has_trailing = true;
    }

    let accent = ui_tokens::accent_primary(theme);
    let row_hover = tokens.row_hover;
    let mut row = h_flex()
        .id(SharedString::from(format!("tasks-list-row-{key}")))
        .group(group_name)
        .w_full()
        .h(px(40.0))
        .flex_shrink_0()
        .px(px(12.0))
        .gap(px(8.0))
        .items_center()
        .cursor_pointer()
        .border_l_2()
        .border_color(if is_selected { accent } else { theme.transparent })
        .bg(if is_selected {
            tokens.row_active
        } else {
            theme.transparent
        })
        .when(!is_selected, |el| el.hover(move |s| s.bg(row_hover)))
        .on_click(cx.listener(move |this, _, window, cx| {
            if !is_selected {
                this.pending_manual_accept_note_clear = true;
                this.confirming_manual_complete_task = None;
                this.pending_board_reject_input_clear = true;
                this.board_reject_input
                    .update(cx, |i, cx| i.set_value("", window, cx));
            }
            this.board_selected_task_key = Some(key_click.clone());
            this.board_editing_task_key = None;
            cx.notify();
        }))
        .child(
            div()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(dot_color),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family("Menlo")
                .text_size(px(12.0))
                .text_color(if is_selected { accent } else { tokens.text_muted })
                .child(SharedString::from(display_key)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_xs()
                .font_weight(if is_selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(tokens.text_primary)
                .child(display_title),
        );
    if has_trailing {
        row = row.child(trailing);
    }
    row.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_task_repo_group_header(
    ws_id: uuid::Uuid,
    group_key: Option<&str>,
    label: String,
    done: usize,
    total: usize,
    collapsed: bool,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let key_tag = group_key.unwrap_or("__other__").to_string();
    let collapse_key = format!("tasks-repo-group:{ws_id}:{key_tag}");
    let header_id = format!("tasks-repo-group-hdr-{ws_id}-{key_tag}");
    h_flex()
        .id(SharedString::from(header_id))
        .w_full()
        .h(px(28.))
        .flex_shrink_0()
        .px(px(10.))
        .gap(px(5.))
        .items_center()
        .rounded(px(ui_tokens::RADIUS_SM))
        .cursor_pointer()
        .hover(move |s| s.bg(tokens.row_hover))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_group_collapsed(collapse_key.clone(), cx);
        }))
        .child(
            Icon::new(if collapsed {
                LucideIcon::ChevronRight
            } else {
                LucideIcon::ChevronDown
            })
            .size(px(12.))
            .text_color(tokens.text_muted),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(label),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(tokens.text_muted)
                .child(format!("{done}/{total}")),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_task_list_pane(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    multi_repo_repos: Option<&[String]>,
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
    if let Some(repo_names) = multi_repo_repos {
        let mut group_order: Vec<Option<String>> = Vec::new();
        for rn in repo_names {
            let rn = rn.trim();
            if !rn.is_empty()
                && !group_order
                    .iter()
                    .any(|k| k.as_deref() == Some(rn))
            {
                group_order.push(Some(rn.to_string()));
            }
        }
        for task in filtered {
            if let Some(sr) = task_source_repo(task, repo_names)
                && !group_order
                    .iter()
                    .any(|k| k.as_deref() == Some(sr.as_str()))
            {
                group_order.push(Some(sr));
            }
        }
        if filtered
            .iter()
            .any(|task| task_source_repo(task, repo_names).is_none())
        {
            group_order.push(None);
        }

        for key in group_order {
            let group_tasks: Vec<&FlowTask> = filtered
                .iter()
                .copied()
                .filter(|task| {
                    task_source_repo(task, repo_names).as_deref() == key.as_deref()
                })
                .collect();
            if group_tasks.is_empty() {
                continue;
            }
            let done = group_tasks
                .iter()
                .filter(|task| task.status == SwarmTaskStatus::Done)
                .count();
            let total = group_tasks.len();
            let label = key.clone().unwrap_or_else(|| "其他任务".to_string());
            let collapse_key = format!(
                "tasks-repo-group:{ws_id}:{}",
                key.as_deref().unwrap_or("__other__")
            );
            let collapsed = app.is_group_collapsed(&collapse_key);
            list = list.child(render_task_repo_group_header(
                ws_id,
                key.as_deref(),
                label,
                done,
                total,
                collapsed,
                &tokens,
                cx,
            ));
            if !collapsed {
                for task in group_tasks {
                    let display_key =
                        display_task_key(&task.key, key.as_deref(), repo_names);
                    let display_title =
                        strip_task_repo_prefix(&task.title, key.as_deref(), repo_names);
                    list = list.child(render_task_list_row(
                        task,
                        display_key,
                        display_title,
                        all_tasks,
                        selected_key,
                        terminals,
                        &tokens,
                        theme,
                        cx,
                    ));
                }
            }
        }
    } else {
        for task in filtered {
            list = list.child(render_task_list_row(
                task,
                task.key.clone(),
                task.title.clone(),
                all_tasks,
                selected_key,
                terminals,
                &tokens,
                theme,
                cx,
            ));
        }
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
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    task: &FlowTask,
    all_tasks: &[FlowTask],
    target_alive: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let max_review_rounds = app
        .hub
        .effective_max_auto_review_rounds(ws_id)
        .clamp(1, 10)
        .max(task.authorized_max_review_rounds.unwrap_or(0));
    let status_tone = task_status_tone(task.status, &tokens);
    let key = task.key.clone();
    let key_adv = key.clone();
    let key_manual = key.clone();
    let title_edit = task.title.clone();
    let is_manual = is_manual_acceptance_task(task);
    let external_code_review = app.hub.workspace_flow_config(ws_id).external_code_review;
    let todo_manual_blocking: Vec<&FlowTask> = if is_manual && task.status == SwarmTaskStatus::Todo {
        unfinished_task_dependencies(task, all_tasks)
    } else {
        Vec::new()
    };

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
        left = left.child(ui_tokens::status_pill(
            format!(
                "已返工 {} / 上限 {} 轮",
                task.review_rounds.saturating_sub(1),
                max_review_rounds
            ),
            &tokens.danger,
        ));
    } else if task.review_rounds > 0 {
        left = left.child(ui_tokens::status_pill(
            format!("返工 {} 轮", task.review_rounds),
            &tokens.warning,
        ));
    }
    if task.stale {
        left = left.child(ui_tokens::status_pill("待核对", &tokens.warning));
    }

    let offline = should_show_offline_doing_banner(task, target_alive);
    let mut right = h_flex().flex_shrink_0().gap_1p5().items_center();

    match task.status {
        SwarmTaskStatus::Todo => {
            if is_manual {
                if todo_manual_blocking.is_empty() {
                    right = right.child(
                        Button::new("task-detail-advance")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("验收通过")
                            .tooltip("无未完成前置依赖，点击直接验收通过并置为完成")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.request_manual_complete_task(key_manual.clone(), cx);
                            })),
                    );
                } else {
                    let deps_desc = todo_manual_blocking
                        .iter()
                        .map(|dep| format!("#{} {}", dep.key, dep.title.trim()))
                        .collect::<Vec<_>>()
                        .join("、");
                    right = right.child(
                        Button::new("task-detail-advance")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("验收通过")
                            .tooltip(format!(
                                "存在未完成前置依赖，无法越序验收：{deps_desc}"
                            ))
                            .disabled(true),
                    );
                }
            } else {
                right = right.child(
                    Button::new("task-detail-advance")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Play)
                        .label("派发执行")
                        .tooltip("派发该任务给执行终端开始实施")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.board_dispatch_task(key_adv.clone(), None, window, cx);
                        })),
                );
            }
        }
        SwarmTaskStatus::Doing => {
            if is_manual {
                let key_bug = key.clone();
                let title_bug = task.title.clone();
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
                    );
            } else {
                let key_dispatch = key.clone();
                let key_submit_primary = key.clone();
                let key_submit_secondary = key.clone();
                let key_reopen = key.clone();
                let submit_disabled = !external_code_review;
                let submit_disabled_tip = "极速模式不支持人工提交审查，请开启严格互审或使用「人工标记完成」";
                let primary = Button::new("task-detail-advance")
                    .primary()
                    .with_size(Size::XSmall);
                right = right.child(if offline {
                    primary
                        .icon(LucideIcon::Play)
                        .label("重新派发")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.board_dispatch_task(key_dispatch.clone(), None, window, cx);
                        }))
                } else if submit_disabled {
                    primary
                        .icon(LucideIcon::SendHorizontal)
                        .label("提交审查")
                        .tooltip(submit_disabled_tip)
                        .disabled(true)
                } else {
                    primary
                        .icon(LucideIcon::SendHorizontal)
                        .label("提交审查")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_submit_task(key_submit_primary.clone(), cx);
                        }))
                });
                if offline {
                    let offline_submit = Button::new("task-detail-doing-submit-review")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::SendHorizontal)
                        .label("提交审查");
                    right = right.child(if submit_disabled {
                        offline_submit
                            .tooltip(submit_disabled_tip)
                            .disabled(true)
                    } else {
                        offline_submit.on_click(cx.listener(move |this, _, _, cx| {
                            this.board_submit_task(key_submit_secondary.clone(), cx);
                        }))
                    });
                }
                right = right.child(
                    Button::new("task-detail-doing-reopen")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RotateCcw)
                        .label("退回待办")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_reopen_task(key_reopen.clone(), cx);
                        })),
                );
            }
        }
        SwarmTaskStatus::Review => {
            if task.escalated {
                let key_add_round = key.clone();
                right = right
                    .child(
                        Button::new("task-detail-escalation-add-round")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RotateCcw)
                            .label("加一轮并继续返工")
                            .tooltip("仅向当前任务授予 1 轮额外返工额度，保留累计返工次数，不修改全局/工作区上限，并立即续派返工")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_resolve_escalation(key_add_round.clone(), false, cx);
                            })),
                    )
                    .child(
                        Button::new("task-detail-advance")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Check)
                            .label("拍板通过")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_resolve_escalation(key_adv.clone(), true, cx);
                            })),
                    );
            } else {
                right = right.child(
                    Button::new("task-detail-advance")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("审查通过")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_approve_task(key_adv.clone(), cx);
                        })),
                );
            }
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
                if !task.escalated {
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
                if !task.escalated {
                    let key_reopen = key.clone();
                    right = right.child(
                        Button::new("task-detail-review-reopen")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::RotateCcw)
                            .label("退回待办")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.board_reopen_task(key_reopen.clone(), cx);
                            })),
                    );
                }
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

    #[derive(Clone, Copy)]
    enum Action {
        Edit,
        Delete,
        Feedback,
        Claim,
        Complete,
        Reopen,
        Submit,
    }
    let mut entries = vec![
        ("编辑", Action::Edit),
        ("删除", Action::Delete),
        ("反馈方案不足", Action::Feedback),
    ];
    if task.status == SwarmTaskStatus::Todo && !is_manual {
        entries.push(("认领", Action::Claim));
    }
    if task.status == SwarmTaskStatus::Todo && is_manual {
        entries.push(("开始验收", Action::Claim));
    }
    if task.status == SwarmTaskStatus::Todo || (task.status == SwarmTaskStatus::Doing && !is_manual)
    {
        let manual_todo_blocked =
            is_manual && task.status == SwarmTaskStatus::Todo && !todo_manual_blocking.is_empty();
        if !manual_todo_blocked {
            entries.push(("标记完成", Action::Complete));
        }
    }
    if task.status == SwarmTaskStatus::Doing && is_manual {
        entries.push(("退回待办", Action::Reopen));
    }
    if !is_manual
        && (task.status == SwarmTaskStatus::Doing
            || (task.status == SwarmTaskStatus::Review && !task.escalated))
    {
        entries.push(("退回待办", Action::Reopen));
    }
    if offline {
        entries.push(("提交审查", Action::Submit));
    }
    let w = cx.weak_entity();
    right = right.child(
        Button::new("task-detail-actions")
            .ghost()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Ellipsis)
            .tooltip("任务操作")
            .dropdown_menu(move |mut menu, _, _| {
                for &(label, action) in &entries {
                    let w = w.clone();
                    let key = key.clone();
                    let title = title_edit.clone();
                    let submit_disabled = matches!(action, Action::Submit) && !external_code_review;
                    let item_label = if submit_disabled {
                        "提交审查（仅严格互审可用）"
                    } else {
                        label
                    };
                    menu = menu.item(
                        PopupMenuItem::new(item_label)
                            .disabled(submit_disabled)
                            .on_click(move |_, window, cx| {
                                if submit_disabled {
                                    return;
                                }
                                if let Some(entity) = w.upgrade() {
                                    entity.update(cx, |this, cx| match action {
                                        Action::Edit => this.board_begin_edit_task(
                                            key.clone(),
                                            title.clone(),
                                            window,
                                            cx,
                                        ),
                                        Action::Delete => this.board_delete_task(key.clone(), cx),
                                        Action::Feedback => this.feedback_task_to_design(&key, cx),
                                        Action::Claim => {
                                            match this.hub.flow_claim_task(ws_id, &key, "user") {
                                                Ok(task) => this.set_notice(
                                                    false,
                                                    if is_manual {
                                                        format!("已开始人工验收任务 {}", task.key)
                                                    } else {
                                                        format!("已认领任务 {}", task.key)
                                                    },
                                                    cx,
                                                ),
                                                Err(error) => this.set_notice(
                                                    true,
                                                    format!("认领失败: {error:#}"),
                                                    cx,
                                                ),
                                            }
                                            cx.notify();
                                        }
                                        Action::Complete => {
                                            this.request_manual_complete_task(key.clone(), cx)
                                        }
                                        Action::Reopen => this.board_reopen_task(key.clone(), cx),
                                        Action::Submit => this.board_submit_task(key.clone(), cx),
                                    });
                                }
                            }),
                    );
                }
                menu
            }),
    );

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

    let other_tasks: Vec<(String, String)> = all_tasks
        .iter()
        .filter(|t| t.key != key)
        .map(|t| (t.key.clone(), t.title.clone()))
        .collect();
    if !other_tasks.is_empty() {
        let k_dep_menu = key.clone();
        let cur_deps = task.depends_on.clone();
        let w_dep = cx.weak_entity();
        deps_row = deps_row.child(
            Button::new("task-attr-deps-edit")
                .ghost()
                .with_size(Size::XSmall)
                .label("调整 ▾")
                .dropdown_menu(move |mut menu, _, _| {
                    for (dk, dep_title) in &other_tasks {
                        let active = cur_deps.contains(dk);
                        let mut next_deps = cur_deps.clone();
                        if active {
                            next_deps.retain(|x| x != dk);
                        } else {
                            next_deps.push(dk.clone());
                        }
                        let kc = k_dep_menu.clone();
                        let w = w_dep.clone();
                        let dep_label = if dep_title.trim().is_empty() {
                            format!("#{dk}")
                        } else {
                            format!("#{dk} · {}", dep_title.trim())
                        };
                        menu = menu.item(
                            PopupMenuItem::new(dep_label)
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
        h_flex()
            .gap_2()
            .items_center()
            .flex_wrap()
            .child(ui_tokens::status_pill("自动检查 + 审查", &tokens.info))
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .child(
                        cur_rev
                            .as_deref()
                            .map(|r| format!("审查 @{r}"))
                            .unwrap_or_else(|| "待人工审查 / 手动派发".to_string()),
                    ),
            )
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
                        .child("默认执行人"),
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
                } else if task.status == SwarmTaskStatus::Doing {
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(match cur_assign.as_deref() {
                            Some(assignee) => {
                                format!("@{assignee}（运行中，如需转交请使用「热转交」）")
                            }
                            None => "待分配（运行中，如需转交请使用「热转交」）".to_string(),
                        })
                        .into_any_element()
                } else {
                    let k_assign = key.clone();
                    let w_assign = cx.weak_entity();
                    let names_a = ai_names.to_vec();
                    Button::new("task-attr-assignee-picker")
                        .secondary()
                        .with_size(Size::XSmall)
                        .tooltip("仅设置任务默认执行人，不会立即派发；需要立即开始请点击顶部「派发执行」")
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
    let review_candidates = eligible_code_review_candidates(&skey, task, terminals);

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
        let key_esc_cont = key.clone();
        let key_esc_approve = key.clone();
        let max_review_rounds = app
            .hub
            .effective_max_auto_review_rounds(ws_id)
            .clamp(1, 10)
            .max(task.authorized_max_review_rounds.unwrap_or(0));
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
                        .child(format!(
                            "自动审查已超轮次上限（已返工 {} / 上限 {} 轮），请人工裁决",
                            task.review_rounds.saturating_sub(1),
                            max_review_rounds
                        )),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("task-detail-esc-continue")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RotateCcw)
                                .label("加一轮并继续返工")
                                .tooltip("仅向当前任务授予 1 轮额外返工额度并立即续派返工，保留累计返工次数，不修改全局/工作区上限")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(
                                        key_esc_cont.clone(),
                                        false,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new("task-detail-esc-approve")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Check)
                                .label("拍板通过")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_resolve_escalation(
                                        key_esc_approve.clone(),
                                        true,
                                        cx,
                                    );
                                })),
                        ),
                ),
        );
    }

    // 1.1 [人工验收] 任务在 Todo 态存在未完成前置依赖：展示阻塞任务列表并拦截越序验收
    if is_manual && task.status == SwarmTaskStatus::Todo {
        let blocking = unfinished_task_dependencies(task, all_tasks);
        if !blocking.is_empty() {
            let mut block_card = v_flex()
                .w_full()
                .p_3()
                .gap_1p5()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.warning.fg)
                        .child("存在未完成的前置依赖，无法越序验收："),
                );
            for dep in blocking {
                block_card = block_card.child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_primary)
                        .child(format!(
                            "• #{} {}（{}）",
                            dep.key,
                            dep.title.trim(),
                            dep.status.label()
                        )),
                );
            }
            body = body.child(block_card);
        }
    }

    let target_alive = is_task_assignee_alive(task.assignee.as_deref(), terminals);
    if should_show_stop_hook_hint(task, target_alive) {
        let assign_name = clean_assignee(task.assignee.as_deref())
            .unwrap_or("终端")
            .to_string();
        let hint_msg = stop_hook_hint_message(&assign_name);
        let assign_focus = assign_name.clone();
        let focus_tooltip = format!("跳转并聚焦 @{assign_name} 终端");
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
                        .child(review_undelivered_banner_message(task)),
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
        .child(render_task_detail_header(
            app,
            ws_id,
            task,
            all_tasks,
            target_alive,
            theme,
            cx,
        ))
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

    let _ = app.hub.pending_review_batch_snapshot(ws_id, None);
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
        overlay.pending_review_batch.as_ref(),
        &theme,
        cx,
    );

    let tokens = UiTokens::from_theme(&theme);
    let circuit_broken = app.hub.is_circuit_broken(ws_id);
    // 警告条互不遮蔽：方案修订、熔断与终端异常各自独立渲染
    let drift_banner_el = if overlay.design_revision > overlay.tasks_synced_design_rev
        && !tasks.is_empty()
    {
        Some(subbar::render_drift_banner(
            "tasks-design-revision-banner",
            &tokens.warning,
            "方案已修订 · 待核对任务",
            "确认方案已同步",
            |this, _, cx| {
                this.confirm_mark_design_synced(cx);
            },
            cx,
        ))
    } else {
        None
    };
    let circuit_broken_banner_el = if circuit_broken {
        Some(subbar::render_drift_banner(
            "tasks-circuit-broken-banner",
            &tokens.warning,
            "自由接力达到自动跳数上限，已暂停",
            "恢复",
            move |this, _, cx| {
                this.hub.reset_circuit_breaker(ws_id);
                cx.notify();
            },
            cx,
        ))
    } else {
        None
    };

    // 终端排队 / 10s 打字冷却 / 草稿脏锁 / 不确定提交告警与放行入口
    let dirty_locked_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_alive() && t.is_draft_dirty_needs_manual_check())
        .map(|t| t.agent_name.clone())
        .collect();
    let cooldown_agents: Vec<String> = terminals
        .iter()
        .filter(|t| t.is_waiting_cooldown())
        .map(|t| t.agent_name.clone())
        .collect();
    let submission_reviews = app.hub.pending_submission_review_agents(ws_id);
    let all_queued_peers = app.hub.deliverable_queued_peers(ws_id);
    let blocked_queued_peers = app.hub.blocked_queued_peers(ws_id);
    let non_dirty_queued_peers: Vec<(String, usize)> = all_queued_peers
        .iter()
        .filter(|(ag, _)| {
            !submission_reviews.iter().any(|s| s == ag)
                && !dirty_locked_agents.iter().any(|d| d == ag)
        })
        .cloned()
        .collect();

    let dirty_lock_banner_el = if !dirty_locked_agents.is_empty() {
        let target_dirty = dirty_locked_agents[0].clone();
        let queued_for_dirty = all_queued_peers
            .iter()
            .find(|(ag, _)| ag == &target_dirty)
            .map(|(_, cnt)| *cnt)
            .unwrap_or(0);
        let dirty_msg = if dirty_locked_agents.len() == 1 {
            if queued_for_dirty > 0 {
                format!(
                    "@{target_dirty} 草稿状态待人工确认，已锁定投递（{queued_for_dirty} 条消息等待发送）"
                )
            } else {
                format!("@{target_dirty} 草稿状态待人工确认，已暂停自动与排队投递")
            }
        } else {
            format!(
                "@{} 草稿状态待人工确认，已锁定投递（当前操作 @{target_dirty}）",
                dirty_locked_agents.join(", @")
            )
        };
        let target_btn = target_dirty.clone();
        Some(subbar::render_drift_banner(
            "tasks-draft-dirty-lock-banner",
            &tokens.danger,
            dirty_msg,
            "解除锁定",
            move |this, _, cx| {
                this.clear_terminal_draft_dirty_lock(ws_id, target_btn.clone(), cx);
            },
            cx,
        ))
    } else {
        None
    };
    let cooldown_banner_el = if !cooldown_agents.is_empty() {
        Some(subbar::render_drift_banner(
            "tasks-typing-cooldown-banner",
            &tokens.warning,
            format!(
                "@{} 有待注入消息（10 秒打字冷却中）",
                cooldown_agents.join("、@")
            ),
            "立即放行",
            move |this, _, cx| {
                let _ = this.flush_all_pending_cooldown(ws_id, cx);
            },
            cx,
        ))
    } else {
        None
    };
    let submission_review_banner_el = if let Some(agent) = submission_reviews.first().cloned() {
        let agent_btn = agent.clone();
        Some(subbar::render_drift_banner(
            "tasks-submission-uncertain-banner",
            &tokens.warning,
            format!("@{agent} 有消息提交待确认，已暂停后续投递"),
            "标记已处理",
            move |this, _, cx| {
                match this.hub.resolve_pending_submission(ws_id, &agent_btn) {
                    Ok(true) => this.set_notice(
                        false,
                        format!("已标记 @{agent_btn} 待确认消息为已处理"),
                        cx,
                    ),
                    Ok(false) => this.set_notice(
                        false,
                        format!("@{agent_btn} 当前无待确认提交消息"),
                        cx,
                    ),
                    Err(error) => this.set_notice(
                        true,
                        format!("处理待确认消息失败: {error:#}"),
                        cx,
                    ),
                }
                cx.notify();
            },
            cx,
        ))
    } else {
        None
    };
    // 排队但被审批弹窗或冷启动未就绪阻断的终端：看板透出状态并提供跳转终端入口（不强发报错）
    let blocked_queue_banner_el = if !blocked_queued_peers.is_empty() {
        let summary = if blocked_queued_peers.len() == 1 {
            let (agent, count, reason) = &blocked_queued_peers[0];
            format!("@{agent} {reason}（{count} 条消息待投递）")
        } else {
            let parts: Vec<String> = blocked_queued_peers
                .iter()
                .map(|(ag, cnt, reason)| format!("@{ag}({reason}，{cnt} 条)"))
                .collect();
            format!("{}，请前往终端处理", parts.join(", "))
        };
        let target_agent = blocked_queued_peers[0].0.clone();
        Some(subbar::render_drift_banner(
            "tasks-terminal-blocked-queue-banner",
            &tokens.warning,
            summary,
            "前往终端",
            move |this, window, cx| {
                this.active_tab = MainTab::Swarm;
                this.activate_workspace_terminal(ws_id, Some(target_agent.clone()));
                let fh = this.ensure_terminal_focus_handle(ws_id, &target_agent, cx);
                fh.focus(window, cx);
                cx.notify();
            },
            cx,
        ))
    } else {
        None
    };
    let queued_banner_el = if !non_dirty_queued_peers.is_empty() {
        let summary = if non_dirty_queued_peers.len() == 1 {
            let (agent, count) = &non_dirty_queued_peers[0];
            format!("@{agent} 有 {count} 条待投递消息")
        } else {
            let parts: Vec<String> = non_dirty_queued_peers
                .iter()
                .map(|(ag, cnt)| format!("@{ag}({cnt})"))
                .collect();
            format!("{} 有待投递消息", parts.join(", "))
        };
        Some(subbar::render_drift_banner(
            "tasks-terminal-queue-banner",
            &tokens.info,
            summary,
            "立即放行",
            move |this, _, cx| {
                let _ = this.force_deliver_all_queued(ws_id, cx);
            },
            cx,
        ))
    } else {
        None
    };

    let filtered: Vec<&FlowTask> = tasks
        .iter()
        .filter(|t| task_matches_filter(t, active_filter))
        .collect();

    let multi_repo_repos: Option<Vec<String>> = {
        let ws_for_repos = app.workspace_by_id(ws_id);
        let spec_for_repos = ws_for_repos.as_ref().and_then(|w| w.worktree_spec());
        let raw_biz = spec_for_repos
            .map(|s| s.business_repos())
            .unwrap_or_default();
        let effective_biz =
            arbiter_swarm::filter_effective_business_repos(&raw_biz, Some(&overlay));
        if effective_biz.len() >= 2 {
            let primary = arbiter_swarm::resolve_effective_primary_repo_name(
                spec_for_repos.and_then(|s| s.primary_repo.as_deref()),
                &effective_biz,
            );
            let mut names: Vec<String> = Vec::new();
            if let Some(p) = primary {
                names.push(p);
            }
            for r in &effective_biz {
                if !names.iter().any(|n| n == &r.repo_name) {
                    names.push(r.repo_name.clone());
                }
            }
            Some(names)
        } else {
            None
        }
    };

    let selected_task = app
        .board_selected_task_key
        .as_deref()
        .and_then(|k| filtered.iter().copied().find(|t| t.key == k))
        .or_else(|| filtered.first().copied())
        .cloned();
    let selected_key = selected_task.as_ref().map(|t| t.key.clone());
    if app.board_reject_input_task_key.as_deref() != selected_key.as_deref() {
        app.board_reject_input_task_key = selected_key.clone();
        app.pending_board_reject_input_clear = true;
        app.pending_manual_accept_note_clear = true;
    }
    app.consume_pending_board_reject_input_clear(window, cx);
    app.consume_pending_manual_accept_note_clear(window, cx);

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
        app,
        ws_id,
        multi_repo_repos.as_deref(),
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
        .when_some(circuit_broken_banner_el, |el, banner| el.child(banner))
        .when_some(drift_banner_el, |el, banner| el.child(banner))
        .when_some(dirty_lock_banner_el, |el, banner| el.child(banner))
        .when_some(cooldown_banner_el, |el, banner| el.child(banner))
        .when_some(submission_review_banner_el, |el, banner| el.child(banner))
        .when_some(blocked_queue_banner_el, |el, banner| el.child(banner))
        .when_some(queued_banner_el, |el, banner| el.child(banner))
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
    fn eligible_code_review_candidates_filters_unavailable_shell_and_authors() {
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
            vec![
                "agy-free".to_string(),
                "agy-critic".to_string(),
                "agy-impl".to_string(),
                "agy-other-chg".to_string(),
                "agy-rev-1".to_string(),
                "agy-rev-2".to_string(),
            ]
        );
        assert_eq!(
            eligible_code_review_candidates_in("chg-a", Some(" agy-self "), &terminals),
            vec![
                "agy-free".to_string(),
                "agy-critic".to_string(),
                "agy-impl".to_string(),
                "agy-other-chg".to_string(),
                "agy-rev-1".to_string(),
                "agy-rev-2".to_string(),
            ]
        );
        assert_eq!(
            eligible_code_review_candidates_in("chg-a", None, &terminals),
            vec![
                "agy-free".to_string(),
                "agy-critic".to_string(),
                "agy-impl".to_string(),
                "agy-other-chg".to_string(),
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
