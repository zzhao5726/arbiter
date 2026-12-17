use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use arbiter_plugin::{
    compute_sha256_hex, resolve_subrepo_change_dir, OpenSpecWorkspaceSnapshot,
};
use arbiter_swarm::{
    bug_stage, format_unfinished_dependencies, is_manual_acceptance_task, is_task_blocked,
    unfinished_task_dependencies, BugEvent, BugKind, BugRecord, BugReqChangeStatus, BugSeverity,
    FlowMode, FlowRuntimeOverlay, FlowTask, SwarmTaskStatus,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::text::{FrontmatterPlugin, TextView};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _, Size, Theme};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::{
    SubbarItem, render_board_subbar, render_compact_list_row, render_dual_pane_workspace,
};
use crate::state::{
    decode_markdown_image_local_path, existing_invalid_triage_reason, is_image_preview_file,
    resolve_markdown_image_source, resolve_spec_bug_action_intent, ArbiterApp, BoardSubView,
    BugFilterTab, BugPendingAction, SpecBugActionIntent, SpecCollabMode, TaskFilterTab,
};
use crate::ui_tokens::{self, SemanticTone, UiTokens};

#[derive(Clone, Copy, PartialEq, Eq)]
enum InlineReqAction {
    MarkExternalPending,
    CloseAbsorbed,
}

struct BugsViewLocalState {
    search_input: Entity<InputState>,
    inline_req_input: Entity<InputState>,
    inline_req_action: Option<(u32, InlineReqAction)>,
    last_ws_id: Option<uuid::Uuid>,
    last_synced_search: String,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BugGroup {
    Unconfirmed,
    Impl,
    Design,
    Requirement,
    Invalid,
}

impl BugGroup {
    const ALL: [Self; 5] = [
        Self::Unconfirmed,
        Self::Impl,
        Self::Design,
        Self::Requirement,
        Self::Invalid,
    ];

    fn from_bug(bug: &BugRecord) -> Self {
        let Some(triage) = bug.triage.as_ref().filter(|t| t.confirmed) else {
            return Self::Unconfirmed;
        };
        match triage.kind {
            BugKind::Impl => Self::Impl,
            BugKind::Design => Self::Design,
            BugKind::Requirement => Self::Requirement,
            BugKind::Invalid => Self::Invalid,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Unconfirmed => "待归因",
            Self::Impl => "实现缺陷",
            Self::Design => "方案缺陷",
            Self::Requirement => "需求变更",
            Self::Invalid => "非缺陷",
        }
    }
}

fn bug_kind_label(kind: BugKind) -> &'static str {
    match kind {
        BugKind::Impl => "实现缺陷",
        BugKind::Design => "方案缺陷",
        BugKind::Requirement => "需求变更",
        BugKind::Invalid => "非缺陷",
    }
}

fn bug_triage_option_label(kind: BugKind) -> &'static str {
    match kind {
        BugKind::Impl => "实现缺陷",
        BugKind::Design => "方案缺陷",
        BugKind::Requirement => "需求变更",
        BugKind::Invalid => "非缺陷（关闭）",
    }
}

fn bug_confirm_triage_label(kind: BugKind) -> &'static str {
    match kind {
        BugKind::Impl => "确认技术实现",
        BugKind::Design => "确认方案缺陷",
        BugKind::Requirement => "确认需求变更",
        BugKind::Invalid => "确认关闭为非缺陷",
    }
}

fn build_pending_triage_primary_button(
    id: impl Into<ElementId>,
    bug_id: u32,
    intent: SpecBugActionIntent,
    has_invalid_reason: bool,
    with_icon: bool,
    primary: bool,
    cx: &mut Context<ArbiterApp>,
) -> Button {
    let mut button = Button::new(id).with_size(Size::XSmall);
    button = if primary {
        button.primary()
    } else {
        button.secondary()
    };
    if with_icon {
        button = button.icon(LucideIcon::CircleCheck);
    }
    match intent {
        SpecBugActionIntent::ConfirmCloseInvalid => button
            .label("确认关闭为非缺陷")
            .tooltip(if has_invalid_reason {
                "复用同类型非空非缺陷理由并一键确认关闭"
            } else {
                "当前无同类型非空理由，点击在卡片内联补填理由后关闭"
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.bug_confirm_invalid_or_open_inline(bug_id, window, cx);
            })),
        SpecBugActionIntent::ConfirmTriage(kind) => button
            .label(bug_confirm_triage_label(kind))
            .tooltip(format!("确认 AI 归因建议为「{}」", bug_kind_label(kind)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.bug_confirm_triage(bug_id, kind, String::new(), cx);
            })),
        _ => button,
    }
}

fn bug_severity_rank(sev: BugSeverity) -> u8 {
    match sev {
        BugSeverity::P0 => 0,
        BugSeverity::P1 => 1,
        BugSeverity::P2 => 2,
        BugSeverity::P3 => 3,
    }
}

fn bug_severity_tone<'a>(tokens: &'a UiTokens, sev: BugSeverity) -> &'a SemanticTone {
    match sev {
        BugSeverity::P0 | BugSeverity::P1 => &tokens.danger,
        BugSeverity::P2 => &tokens.warning,
        BugSeverity::P3 => &tokens.info,
    }
}

/// 未关闭缺陷详情顶栏：P0/P1/P2/P3 可交互分段开关；已关闭缺陷维持静态只读展示。
fn render_bug_severity_selector(
    bug_id: u32,
    current: BugSeverity,
    closed: bool,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    if closed {
        return h_flex()
            .id(SharedString::from(format!("bug-{bug_id}-severity-readonly")))
            .items_center()
            .child(ui_tokens::status_pill(
                current.as_str(),
                bug_severity_tone(tokens, current),
            ))
            .into_any_element();
    }
    let mut group = h_flex()
        .id(SharedString::from(format!("bug-{bug_id}-severity-switch")))
        .items_center()
        .gap_0p5()
        .p_0p5()
        .rounded(px(ui_tokens::RADIUS_SM))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface_elevated);
    for sev in [
        BugSeverity::P0,
        BugSeverity::P1,
        BugSeverity::P2,
        BugSeverity::P3,
    ] {
        let selected = sev == current;
        let btn = Button::new(SharedString::from(format!(
            "bug-detail-severity-{}",
            sev.as_str()
        )))
        .with_size(Size::XSmall)
        .label(sev.as_str())
        .tooltip(if selected {
            format!(
                "BUG-{bug_id} 当前级别为 {}（点击其他级别手动调级）",
                sev.as_str()
            )
        } else {
            format!(
                "将 BUG-{bug_id} 手动调整为 {}（同步更新缺陷文档头部与历史，不改写既有任务标题）",
                sev.as_str()
            )
        });
        let btn = if selected { btn.primary() } else { btn.ghost() };
        group = group.child(btn.on_click(cx.listener(move |this, _, _, cx| {
            if sev != current {
                this.bug_set_severity(bug_id, sev, cx);
            }
        })));
    }
    group.into_any_element()
}

fn bug_stage_tone<'a>(tokens: &'a UiTokens, stage: &str) -> &'a SemanticTone {
    match stage {
        "待归因" | "待分流" | "修订中" => &tokens.warning,
        "等产品改需求" => &tokens.purple,
        "待验证" => &tokens.success,
        "已关闭" => &tokens.info,
        _ => &tokens.info,
    }
}

fn bug_stage_label(stage: &str) -> &str {
    match stage {
        "等产品改需求" => "待外部更新",
        other => other,
    }
}

fn bug_event_action_label(action: &str) -> &str {
    match action {
        "reported" => "提报缺陷",
        "triage_suggested" => "AI 归因建议",
        "triage_confirmed" => "确认归因",
        "severity_changed" => "手动调级",
        "escalated" => "升级方案缺陷",
        "revision_dispatched" => "派发修订",
        "revision_synced" => "方案已同步",
        "fix_task_linked" => "关联修复任务",
        "req_external_pending" => "待外部更新",
        "req_local_amending" => "发起需求修订",
        "req_proposal_synced" => "关联需求提案",
        "req_amend_bound" => "绑定需求修订",
        "closed_absorbed" => "无需修复",
        "closed" | "closed_verified" => "验证通过关闭",
        "reopened" => "重开缺陷",
        other => other,
    }
}

fn format_bug_ts(ts: i64) -> String {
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

fn bug_matches_tab(stage: &str, tab: BugFilterTab) -> bool {
    match tab {
        BugFilterTab::All => true,
        BugFilterTab::Unconfirmed => stage == "待归因",
        BugFilterTab::Triaging => matches!(stage, "待分流" | "等产品改需求" | "修订中"),
        BugFilterTab::Fixing => stage == "修复中",
        BugFilterTab::Verifying => stage == "待验证",
    }
}

fn bug_matches_query(bug: &BugRecord, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let mut haystack = format!(
        "BUG-{} {} {} {}",
        bug.id,
        bug.title,
        bug.related_task.as_deref().unwrap_or(""),
        bug.fix_task_key.as_deref().unwrap_or("")
    );
    if let Some(t) = bug.triage.as_ref() {
        haystack.push(' ');
        haystack.push_str(&t.reason);
    }
    if let Some(note) = bug.req_external_note.as_deref() {
        haystack.push(' ');
        haystack.push_str(note);
    }
    let lower = haystack.to_ascii_lowercase();
    trimmed
        .split_whitespace()
        .all(|term| lower.contains(&term.to_ascii_lowercase()))
}

fn resolve_bug_doc_file(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    rel_doc_path: &str,
) -> Option<PathBuf> {
    let direct = Path::new(rel_doc_path);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct.to_path_buf());
    }
    let (spec_root, change) = app.resolve_active_spec_root_and_change(ws_id)?;
    let flow_cfg = app.hub.workspace_flow_config(ws_id);
    let ws_opt = app.active_workspace();
    let spec_opt = ws_opt.as_ref().and_then(|w| w.worktree_spec());
    let change_id = spec_opt
        .and_then(|s| s.change_id.clone())
        .or(flow_cfg.change_id);

    let mut repos: Vec<PathBuf> = spec_opt
        .map(|s| {
            s.business_repos()
                .into_iter()
                .map(|r| r.worktree_path.clone())
                .collect()
        })
        .unwrap_or_default();
    if repos.is_empty()
        && spec_opt.is_none()
        && let Some(proj) = app.active_project()
        && let Some(ws) = ws_opt
        && proj.discovered_repos.len() <= 1
    {
        repos.push(ws.effective_dir(&proj).to_path_buf());
    }

    for repo_path in &repos {
        let candidate =
            resolve_subrepo_change_dir(repo_path, &change, change_id.as_deref()).join(rel_doc_path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let main_candidate = spec_root
        .join("openspec")
        .join("changes")
        .join(&change)
        .join(rel_doc_path);
    main_candidate.is_file().then_some(main_candidate)
}

fn resolve_proposal_path_for_ws(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
) -> Option<PathBuf> {
    if let Some(p) = snap.and_then(|s| {
        s.artifacts
            .iter()
            .find(|a| a.id == "proposal")
            .and_then(|a| a.resolved_path.clone())
    }) {
        return Some(p);
    }
    let (spec_root, slug) = app.resolve_active_spec_root_and_change(ws_id)?;
    Some(
        spec_root
            .join("openspec")
            .join("changes")
            .join(slug)
            .join("proposal.md"),
    )
}

fn has_external_proposal_update(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    overlay: &FlowRuntimeOverlay,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
) -> bool {
    if overlay.proposal_content_drifted {
        return true;
    }
    if app.external_proposal_drift.as_ref().is_some_and(|d| {
        d.local_drifted
            || !d.diff_unified.trim().is_empty()
            || d.has_upstream_update()
            || d.has_default_branch_update()
    }) {
        return true;
    }
    if let Some(baseline) = overlay.proposal_baseline.as_ref()
        && let Some(prop_path) = resolve_proposal_path_for_ws(app, ws_id, snap)
        && let Ok(content) = fs::read_to_string(&prop_path)
    {
        return compute_sha256_hex(&content) != baseline.content_sha256;
    }
    false
}

fn extract_markdown_image_targets(doc: &str) -> Vec<String> {
    let mut targets = Vec::new();
    for line in doc.lines() {
        let mut rest = line;
        while let Some(idx) = rest.find("![") {
            let after_bang = &rest[idx + 2..];
            if let Some(close_bracket) = after_bang.find("](") {
                let after_paren = &after_bang[close_bracket + 2..];
                if let Some(stripped) = after_paren.strip_prefix('<') {
                    if let Some(end) = stripped.find('>') {
                        let target = stripped[..end].trim();
                        if !target.is_empty() {
                            targets.push(target.to_string());
                        }
                        rest = &stripped[end + 1..];
                        continue;
                    }
                } else if let Some(close_paren) = after_paren.find(')') {
                    let raw_inner = after_paren[..close_paren].trim();
                    let target = raw_inner
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !target.is_empty() {
                        targets.push(target.to_string());
                    }
                    rest = &after_paren[close_paren + 1..];
                    continue;
                }
            }
            rest = after_bang;
        }
    }
    targets
}

fn extract_attachment_section_lines(doc: &str) -> Vec<String> {
    let mut capturing = false;
    let mut out = Vec::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("## ") || trimmed.starts_with("# ") {
            if capturing {
                break;
            }
            if ["## 附件", "## 参考文件与附件", "## 截图与附件"]
                .iter()
                .any(|h| trimmed.eq_ignore_ascii_case(h))
            {
                capturing = true;
            }
            continue;
        }
        if capturing {
            let item = trimmed.trim_start_matches('-').trim().trim_matches('`').trim();
            if !item.is_empty() && item != "（无）" && item != "(无)" {
                out.push(item.to_string());
            }
        }
    }
    out
}

fn resolve_attachment_candidate(raw: &str, base_dirs: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
    {
        return None;
    }
    for base in base_dirs {
        if let Some(p) = decode_markdown_image_local_path(trimmed, Some(base))
            && p.exists()
        {
            return Some(p);
        }
    }
    decode_markdown_image_local_path(trimmed, None).or_else(|| Some(PathBuf::from(trimmed)))
}

fn collect_bug_attachments(
    bug: &BugRecord,
    doc_content: Option<&str>,
    doc_file: Option<&Path>,
) -> Vec<PathBuf> {
    let mut base_dirs: Vec<PathBuf> = Vec::new();
    if let Some(df) = doc_file
        && let Some(bugs_dir) = df.parent()
    {
        base_dirs.push(bugs_dir.to_path_buf());
        if let Some(change_dir) = bugs_dir.parent() {
            base_dirs.push(change_dir.to_path_buf());
        }
    }

    let mut raw_entries: Vec<String> = Vec::new();
    raw_entries.extend(bug.attachments.iter().cloned());
    if let Some(doc) = doc_content {
        raw_entries.extend(extract_markdown_image_targets(doc));
        raw_entries.extend(extract_attachment_section_lines(doc));
    }

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut result: Vec<PathBuf> = Vec::new();
    for raw in raw_entries {
        let Some(resolved) = resolve_attachment_candidate(&raw, &base_dirs) else {
            continue;
        };
        let key = fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
        if seen.insert(key) {
            result.push(resolved);
        }
    }
    result
}

/// BUG 独立双栏工作台视图
fn visible_bug_stage(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    bug: &BugRecord,
    tasks: &[FlowTask],
) -> Option<&'static str> {
    let stage = bug_stage(bug, tasks);
    let tab = app
        .board_bug_filter
        .get(&ws_id)
        .copied()
        .unwrap_or_default();
    (bug_matches_tab(stage, tab)
        && app
            .board_bug_severity_filter
            .is_none_or(|severity| severity == bug.severity)
        && bug_matches_query(bug, &app.board_bug_search))
    .then_some(stage)
}

fn bug_list_order(bug: &BugRecord) -> (bool, u8, std::cmp::Reverse<u32>) {
    (
        bug.closed_at.is_some(),
        bug_severity_rank(bug.severity),
        std::cmp::Reverse(bug.id),
    )
}

fn open_bugs_for_task<'a>(dep_key: &str, bugs: &'a [BugRecord]) -> Vec<&'a BugRecord> {
    let mut linked: Vec<&'a BugRecord> = bugs
        .iter()
        .filter(|b| b.closed_at.is_none() && b.fix_task_key.as_deref() == Some(dep_key))
        .collect();
    linked.sort_by_key(|b| b.id);
    linked
}

fn primary_open_bug_id_for_task(dep_key: &str, bugs: &[BugRecord]) -> Option<u32> {
    bugs.iter()
        .filter(|b| b.closed_at.is_none() && b.fix_task_key.as_deref() == Some(dep_key))
        .map(|b| b.id)
        .min()
}

fn is_prerequisite_ready_to_dispatch(
    dep: &FlowTask,
    tasks: &[FlowTask],
    bugs: &[BugRecord],
) -> bool {
    if dep.status != SwarmTaskStatus::Todo
        || is_task_blocked(dep, tasks)
        || is_manual_acceptance_task(dep)
    {
        return false;
    }
    open_bugs_for_task(&dep.key, bugs).into_iter().all(|b| {
        b.triage.as_ref().is_some_and(|t| t.confirmed)
            && !b.revision_pending
            && !matches!(
                bug_stage(b, tasks),
                "待归因" | "待分流" | "等产品改需求" | "修订中"
            )
    })
}

fn prerequisite_status_label(dep: &FlowTask, tasks: &[FlowTask], bugs: &[BugRecord]) -> String {
    let base = match dep.status {
        SwarmTaskStatus::Todo => {
            if is_task_blocked(dep, tasks) {
                "阻塞"
            } else if is_manual_acceptance_task(dep) {
                "人工验收"
            } else {
                "待认领"
            }
        }
        SwarmTaskStatus::Doing => "进行中",
        SwarmTaskStatus::Review => "待审查",
        SwarmTaskStatus::Done => "已完成",
    };
    let linked_bugs = open_bugs_for_task(&dep.key, bugs);
    if let Some(pending_stage) = linked_bugs
        .iter()
        .map(|b| bug_stage(b, tasks))
        .find(|s| matches!(*s, "待归因" | "待分流" | "等产品改需求" | "修订中"))
    {
        format!("{base} · {}", bug_stage_label(pending_stage))
    } else {
        base.to_string()
    }
}

fn prerequisite_status_tone<'a>(
    dep: &FlowTask,
    tasks: &[FlowTask],
    bugs: &[BugRecord],
    tokens: &'a UiTokens,
) -> &'a SemanticTone {
    if is_prerequisite_ready_to_dispatch(dep, tasks, bugs) {
        &tokens.info
    } else if dep.status == SwarmTaskStatus::Review {
        &tokens.success
    } else if is_manual_acceptance_task(dep) {
        &tokens.purple
    } else {
        &tokens.warning
    }
}

fn format_unfinished_deps_short(deps: &[&FlowTask]) -> String {
    if deps.len() <= 2 {
        deps.iter()
            .map(|d| format!("#{}", d.key))
            .collect::<Vec<_>>()
            .join("、")
    } else {
        format!("#{}、#{} 等{}项", deps[0].key, deps[1].key, deps.len())
    }
}

fn format_unfinished_deps_tooltip(
    deps: &[&FlowTask],
    tasks: &[FlowTask],
    bugs: &[BugRecord],
) -> String {
    let items: Vec<String> = deps
        .iter()
        .map(|dep| {
            let label = format_unfinished_dependencies(&[*dep], bugs);
            let status = prerequisite_status_label(dep, tasks, bugs);
            format!("{label}（{status}）")
        })
        .collect();
    format!("等待前置任务完成：{}", items.join("、"))
}

fn select_bug_and_reveal(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    bug_id: u32,
    cx: &mut Context<ArbiterApp>,
) {
    let (bugs, tasks) = app.hub.flow_bugs(ws_id);
    let hidden_by_filter = bugs
        .iter()
        .find(|b| b.id == bug_id)
        .is_none_or(|b| visible_bug_stage(app, ws_id, b, &tasks).is_none());
    if hidden_by_filter {
        app.board_bug_filter.insert(ws_id, BugFilterTab::All);
        app.board_bug_severity_filter = None;
        app.board_bug_search.clear();
    }
    app.board_selected_bug_id.insert(ws_id, bug_id);
    if app.bug_pending_action.is_some_and(|(pid, _)| pid != bug_id) {
        app.bug_pending_action = None;
    }
    if app
        .bug_triage_inline_invalid_bug_id
        .is_some_and(|pid| pid != bug_id)
    {
        app.bug_triage_inline_invalid_bug_id = None;
    }
    if app
        .bug_manual_triage_review_bug_id
        .is_some_and(|pid| pid != bug_id)
    {
        app.bug_manual_triage_review_bug_id = None;
    }
    app.set_board_sub_view_for(ws_id, BoardSubView::Bugs);
    cx.notify();
}

fn navigate_to_prerequisite(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    dep_key: &str,
    cx: &mut Context<ArbiterApp>,
) {
    let (bugs, _) = app.hub.flow_bugs(ws_id);
    if let Some(dep_bug_id) = primary_open_bug_id_for_task(dep_key, &bugs) {
        select_bug_and_reveal(app, ws_id, dep_bug_id, cx);
    } else {
        app.set_board_sub_view_for(ws_id, BoardSubView::Tasks);
        app.board_task_filter.insert(ws_id, TaskFilterTab::All);
        app.board_selected_task_key = Some(dep_key.to_string());
        app.board_editing_task_key = None;
        cx.notify();
    }
}

pub(super) fn render_bugs_primary_cta(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let (bugs, tasks) = app.hub.flow_bugs(ws_id);
    let selected = app.board_selected_bug_id.get(&ws_id).copied();
    let focus_bug = bugs
        .iter()
        .filter(|bug| visible_bug_stage(app, ws_id, bug, &tasks).is_some())
        .min_by_key(|bug| (Some(bug.id) != selected, bug_list_order(bug)));
    let button = Button::new("board-primary-bugs")
        .primary()
        .with_size(Size::XSmall);
    // 顶栏 CTA 仅承担主流程推进与关联任务列表跳转，主要裁决动作统一收口在缺陷详情头部
    let Some(bug) = focus_bug.filter(|bug| bug.closed_at.is_none()) else {
        return button
            .label("提 Bug")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_bug_modal(window, cx);
            }))
            .into_any_element();
    };
    if let Some(fix_key) = bug.fix_task_key.clone() {
        let task_title = tasks
            .iter()
            .find(|task| task.key == fix_key)
            .map(|task| task.title.trim().to_string())
            .unwrap_or_default();
        let tooltip = if task_title.is_empty() {
            format!("切回开发页关联任务列表并选中修复任务 #{fix_key}")
        } else {
            format!("切回开发页关联任务列表并选中修复任务 #{fix_key}：{task_title}")
        };
        return button
            .label(format!("查看修复任务 #{fix_key}"))
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_board_sub_view_for(ws_id, BoardSubView::Tasks);
                this.board_task_filter.insert(ws_id, TaskFilterTab::All);
                this.board_selected_task_key = Some(fix_key.clone());
                this.board_editing_task_key = None;
                cx.notify();
            }))
            .into_any_element();
    }
    if let Some(related_key) = bug.related_task.clone() {
        return button
            .label("查看原任务")
            .tooltip(format!("切回开发页关联任务列表并选中原任务 #{related_key}"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_board_sub_view_for(ws_id, BoardSubView::Tasks);
                this.board_task_filter.insert(ws_id, TaskFilterTab::All);
                this.board_selected_task_key = Some(related_key.clone());
                this.board_editing_task_key = None;
                cx.notify();
            }))
            .into_any_element();
    }
    button
        .label("提 Bug")
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_bug_modal(window, cx);
        }))
        .into_any_element()
}

pub(crate) fn render_bugs_view(
    app: &mut ArbiterApp,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let tokens = UiTokens::from_theme(&theme);
    let Some(ws_id) = app.active_workspace_id else {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::Bug,
                "请先选择工作区",
                "选择工作区后查看",
                &theme,
            ))
            .into_any_element();
    };

    let local_state = window.use_keyed_state(
        SharedString::from("bugs-view-local-state"),
        cx,
        |window, cx| {
            let search_input =
                cx.new(|cx| InputState::new(window, cx).placeholder("搜索 BUG-N / 标题..."));
            let inline_req_input =
                cx.new(|cx| InputState::new(window, cx).placeholder("输入说明..."));
            let s1 = cx.subscribe_in(
                &search_input,
                window,
                |_: &mut BugsViewLocalState, _, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            BugsViewLocalState {
                search_input,
                inline_req_input,
                inline_req_action: None,
                last_ws_id: Some(ws_id),
                last_synced_search: String::new(),
                _subs: vec![s1],
            }
        },
    );

    let (cur_input_val, last_ws_id, last_synced_search, inline_req_action) = {
        let s = local_state.read(cx);
        (
            s.search_input.read(cx).value().to_string(),
            s.last_ws_id,
            s.last_synced_search.clone(),
            s.inline_req_action,
        )
    };
    if last_ws_id != Some(ws_id) {
        let target = app.board_bug_search.clone();
        local_state.update(cx, |s, cx| {
            s.last_ws_id = Some(ws_id);
            s.inline_req_action = None;
            s.last_synced_search = target.clone();
            if cur_input_val != target {
                s.search_input
                    .update(cx, |i, cx| i.set_value(&target, window, cx));
            }
        });
    } else if cur_input_val != last_synced_search {
        app.board_bug_search = cur_input_val.clone();
        local_state.update(cx, |s, _| {
            s.last_synced_search = cur_input_val;
        });
    } else if app.board_bug_search != last_synced_search {
        let target = app.board_bug_search.clone();
        local_state.update(cx, |s, cx| {
            s.last_synced_search = target.clone();
            s.search_input
                .update(cx, |i, cx| i.set_value(&target, window, cx));
        });
    }

    let search_input = local_state.read(cx).search_input.clone();
    let inline_req_input = local_state.read(cx).inline_req_input.clone();

    // 1. 36px 无框二级子导航（5 状态纯文字 Tab + 右侧按归因分组开关、严重级与关键词过滤）
    let active_tab = app.board_bug_filter.get(&ws_id).copied().unwrap_or_default();
    let subbar_items = vec![
        SubbarItem::new("bugs-tab-all", "全部", active_tab == BugFilterTab::All, move |this, _, cx| {
            this.board_bug_filter.insert(ws_id, BugFilterTab::All);
            cx.notify();
        }),
        SubbarItem::new(
            "bugs-tab-unconfirmed",
            "待归因",
            active_tab == BugFilterTab::Unconfirmed,
            move |this, _, cx| {
                this.board_bug_filter
                    .insert(ws_id, BugFilterTab::Unconfirmed);
                cx.notify();
            },
        ),
        SubbarItem::new(
            "bugs-tab-triaging",
            "分流中",
            active_tab == BugFilterTab::Triaging,
            move |this, _, cx| {
                this.board_bug_filter.insert(ws_id, BugFilterTab::Triaging);
                cx.notify();
            },
        ),
        SubbarItem::new(
            "bugs-tab-fixing",
            "修复中",
            active_tab == BugFilterTab::Fixing,
            move |this, _, cx| {
                this.board_bug_filter.insert(ws_id, BugFilterTab::Fixing);
                cx.notify();
            },
        ),
        SubbarItem::new(
            "bugs-tab-verifying",
            "待验证",
            active_tab == BugFilterTab::Verifying,
            move |this, _, cx| {
                this.board_bug_filter.insert(ws_id, BugFilterTab::Verifying);
                cx.notify();
            },
        ),
    ];

    let mut sev_bar = ui_tokens::segmented_bar(&theme);
    sev_bar = sev_bar.child(
        ui_tokens::segmented_item(
            "bugs-sev-all",
            "全部",
            app.board_bug_severity_filter.is_none(),
            &theme,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.board_bug_severity_filter = None;
            cx.notify();
        })),
    );
    for sev in [
        BugSeverity::P0,
        BugSeverity::P1,
        BugSeverity::P2,
        BugSeverity::P3,
    ] {
        let selected = app.board_bug_severity_filter == Some(sev);
        sev_bar = sev_bar.child(
            ui_tokens::segmented_item(
                SharedString::from(format!("bugs-sev-{}", sev.as_str())),
                sev.as_str(),
                selected,
                &theme,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.board_bug_severity_filter = if this.board_bug_severity_filter == Some(sev) {
                    None
                } else {
                    Some(sev)
                };
                cx.notify();
            })),
        );
    }

    let has_search_query = !app.board_bug_search.trim().is_empty();
    let search_clear_ent = search_input.clone();
    let right_slot = h_flex()
        .items_center()
        .gap_2()
        .child(
            Switch::new("bugs-group-by-kind-switch")
                .with_size(Size::XSmall)
                .checked(app.board_bug_group_by_kind)
                .label("按归因分组")
                .on_change(cx.listener(|this, next: &bool, _, cx| {
                    this.board_bug_group_by_kind = *next;
                    cx.notify();
                })),
        )
        .child(sev_bar)
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(div().w(px(164.0)).child(Input::new(&search_input).small()))
                .when(has_search_query, |el| {
                    el.child(
                        Button::new("bugs-search-clear")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .tooltip("清空关键词")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.board_bug_search.clear();
                                search_clear_ent.update(cx, |i, cx| {
                                    i.set_value("", window, cx);
                                    i.focus(window, cx);
                                });
                                cx.notify();
                            })),
                    )
                }),
        )
        .into_any_element();

    let subbar = render_board_subbar(subbar_items, Some(right_slot), &theme, cx);

    // 2. 数据读取、筛选与排序
    let (all_bugs, tasks) = app.hub.flow_bugs(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let snap = app
        .openspec_snapshot
        .as_ref()
        .filter(|_| app.openspec_snapshot_ws_id == Some(ws_id))
        .cloned();

    let mut filtered: Vec<(BugRecord, &'static str)> = all_bugs
        .iter()
        .filter_map(|b| visible_bug_stage(app, ws_id, b, &tasks).map(|stage| (b.clone(), stage)))
        .collect();

    filtered.sort_by_key(|(b, _)| bug_list_order(b));

    let selected_bug_id = app
        .board_selected_bug_id
        .get(&ws_id)
        .copied()
        .filter(|id| filtered.iter().any(|(b, _)| b.id == *id))
        .or_else(|| filtered.first().map(|(b, _)| b.id));

    let selected_is_closed = selected_bug_id
        .and_then(|sid| filtered.iter().find(|(b, _)| b.id == sid))
        .is_some_and(|(b, _)| b.closed_at.is_some());
    if app
        .bug_pending_action
        .is_some_and(|(pid, _)| Some(pid) != selected_bug_id || selected_is_closed)
    {
        app.bug_pending_action = None;
    }
    if app
        .bug_triage_inline_invalid_bug_id
        .is_some_and(|pid| Some(pid) != selected_bug_id || selected_is_closed)
    {
        app.bug_triage_inline_invalid_bug_id = None;
    }
    if app
        .bug_manual_triage_review_bug_id
        .is_some_and(|pid| Some(pid) != selected_bug_id || selected_is_closed)
    {
        app.bug_manual_triage_review_bug_id = None;
    }
    if inline_req_action.is_some_and(|(pid, _)| Some(pid) != selected_bug_id || selected_is_closed)
    {
        local_state.update(cx, |s, _| s.inline_req_action = None);
    }
    let inline_req_action = local_state.read(cx).inline_req_action;

    let has_any_filter = active_tab != BugFilterTab::All
        || app.board_bug_severity_filter.is_some()
        || !app.board_bug_search.trim().is_empty();

    // 3. 左侧 320px 缺陷清单
    let list_title = format!("缺陷清单 ({})", filtered.len());
    let mut list_header_actions = h_flex().flex_shrink_0().items_center().gap_1();
    if has_any_filter {
        let search_reset = search_input.clone();
        list_header_actions = list_header_actions.child(
            Button::new("bugs-reset-filters-mini")
                .ghost()
                .with_size(Size::XSmall)
                .label("重置")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.board_bug_filter.insert(ws_id, BugFilterTab::All);
                    this.board_bug_severity_filter = None;
                    this.board_bug_search.clear();
                    search_reset.update(cx, |i, cx| i.set_value("", window, cx));
                    cx.notify();
                })),
        );
    }
    list_header_actions = list_header_actions.child(
        Button::new("bugs-list-new-bug")
            .ghost()
            .with_size(Size::XSmall)
            .icon(LucideIcon::Plus)
            .label("提 Bug")
            .tooltip("提 Bug")
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_bug_modal(window, cx);
            })),
    );
    let list_header_extra = Some(list_header_actions.into_any_element());

    let ls_for_rows = local_state.clone();
    let build_row = |bug: &BugRecord,
                     stage: &'static str,
                     is_selected: bool,
                     cx: &mut Context<ArbiterApp>|
     -> AnyElement {
        let bid = bug.id;
        let dot_color = if bug.closed_at.is_some() {
            tokens.text_muted
        } else {
            bug_severity_tone(&tokens, bug.severity).fg
        };
        let prefix = SharedString::from(format!("{} BUG-{}", bug.severity.as_str(), bid));
        let fix_blocked = bug.closed_at.is_none()
            && bug
                .fix_task_key
                .as_deref()
                .and_then(|k| tasks.iter().find(|t| t.key == k))
                .is_some_and(|t| {
                    t.status != SwarmTaskStatus::Done
                        && !unfinished_task_dependencies(t, &tasks).is_empty()
                });
        let stage_pill =
            ui_tokens::status_pill(bug_stage_label(stage), bug_stage_tone(&tokens, stage));
        let trailing = if fix_blocked {
            h_flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    Icon::new(LucideIcon::Lock)
                        .size(px(11.0))
                        .text_color(tokens.warning.fg),
                )
                .child(stage_pill)
                .into_any_element()
        } else {
            stage_pill.into_any_element()
        };
        let ls = ls_for_rows.clone();
        render_compact_list_row(
            SharedString::from(format!("bug-row-{bid}")),
            is_selected,
            Some(dot_color),
            Some(prefix),
            bug.title.clone(),
            Some(trailing),
            &theme,
            move |this, _, cx| {
                this.board_selected_bug_id.insert(ws_id, bid);
                if this.bug_pending_action.is_some_and(|(pid, _)| pid != bid) {
                    this.bug_pending_action = None;
                }
                if this
                    .bug_triage_inline_invalid_bug_id
                    .is_some_and(|pid| pid != bid)
                {
                    this.bug_triage_inline_invalid_bug_id = None;
                }
                if this
                    .bug_manual_triage_review_bug_id
                    .is_some_and(|pid| pid != bid)
                {
                    this.bug_manual_triage_review_bug_id = None;
                }
                ls.update(cx, |s, _| {
                    if s.inline_req_action.is_some_and(|(pid, _)| pid != bid) {
                        s.inline_req_action = None;
                    }
                });
                cx.notify();
            },
            cx,
        )
    };

    let list_body: AnyElement = if filtered.is_empty() {
        v_flex()
            .w_full()
            .px_4()
            .py_8()
            .gap_3()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .text_center()
                    .child(if all_bugs.is_empty() {
                        "暂无测试缺陷"
                    } else {
                        "当前筛选下无匹配缺陷"
                    }),
            )
            .into_any_element()
    } else if !app.board_bug_group_by_kind {
        let mut col = v_flex().w_full();
        for (bug, stage) in &filtered {
            let is_selected = selected_bug_id == Some(bug.id);
            col = col.child(build_row(bug, stage, is_selected, cx));
        }
        col.into_any_element()
    } else {
        let mut col = v_flex().w_full();
        for group in BugGroup::ALL {
            let group_items: Vec<&(BugRecord, &'static str)> = filtered
                .iter()
                .filter(|(b, _)| BugGroup::from_bug(b) == group)
                .collect();
            if group_items.is_empty() {
                continue;
            }
            col = col.child(
                h_flex()
                    .w_full()
                    .px(px(12.0))
                    .py(px(5.0))
                    .items_center()
                    .justify_between()
                    .bg(tokens.surface_elevated)
                    .border_b_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_secondary)
                            .child(format!("{} ({})", group.label(), group_items.len())),
                    ),
            );
            for (bug, stage) in group_items {
                let is_selected = selected_bug_id == Some(bug.id);
                col = col.child(build_row(bug, stage, is_selected, cx));
            }
        }
        col.into_any_element()
    };

    // 4. 右侧原地详情工作台
    let detail_pane: AnyElement = if let Some((bug, stage)) = selected_bug_id
        .and_then(|sid| filtered.iter().find(|(b, _)| b.id == sid).cloned())
    {
        render_bug_detail_pane(
            app,
            ws_id,
            &bug,
            stage,
            &all_bugs,
            &tasks,
            &overlay,
            snap.as_ref(),
            &local_state,
            inline_req_action,
            &inline_req_input,
            &theme,
            window,
            cx,
        )
    } else {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::Bug,
                if all_bugs.is_empty() {
                    "暂无测试缺陷"
                } else {
                    "未匹配到缺陷"
                },
                if all_bugs.is_empty() {
                    "可点击右上角提 Bug"
                } else if has_any_filter {
                    ""
                } else {
                    "可调整筛选条件"
                },
                &theme,
            ))
            .into_any_element()
    };

    let workspace = render_dual_pane_workspace(
        list_title,
        list_header_extra,
        list_body,
        detail_pane,
        &theme,
    );

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(subbar)
        .child(workspace)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_bug_detail_pane(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    bug: &BugRecord,
    stage: &'static str,
    all_bugs: &[BugRecord],
    tasks: &[FlowTask],
    overlay: &FlowRuntimeOverlay,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
    local_state: &Entity<BugsViewLocalState>,
    inline_req_action: Option<(u32, InlineReqAction)>,
    inline_req_input: &Entity<InputState>,
    theme: &Theme,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let bug_id = bug.id;
    let confirmed = bug.triage.as_ref().is_some_and(|t| t.confirmed);
    let requirement_confirmed = bug
        .triage
        .as_ref()
        .is_some_and(|t| t.confirmed && t.kind == BugKind::Requirement);
    let suggested_kind = bug.triage.as_ref().map(|t| t.kind);
    let collab_mode = app.current_spec_collab_mode();
    let is_local_mode = collab_mode == SpecCollabMode::LocalDir;
    let cfg = app.hub.workspace_flow_config(ws_id);
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let primary_intent = resolve_spec_bug_action_intent(bug, stage);
    let has_invalid_reason = existing_invalid_triage_reason(bug).is_some();
    let pending_ai_triage = bug.closed_at.is_none() && !confirmed && bug.triage.is_some();

    let fix_task = bug
        .fix_task_key
        .as_deref()
        .and_then(|k| tasks.iter().find(|t| t.key == k));
    let fix_status = fix_task.map(|t| t.status);
    let unfinished_deps: Vec<&FlowTask> = if bug.closed_at.is_none() {
        fix_task
            .filter(|t| t.status != SwarmTaskStatus::Done)
            .map(|t| unfinished_task_dependencies(t, tasks))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let is_fix_blocked = !unfinished_deps.is_empty();

    let ext_update_detected = stage == "等产品改需求"
        && has_external_proposal_update(app, ws_id, overlay, snap);
    let top_banner: Option<AnyElement> = if let Some(triage) =
        bug.triage.as_ref().filter(|t| bug.closed_at.is_none() && !t.confirmed)
    {
        let severity_hint = triage
            .suggested_severity
            .filter(|_| triage.kind != BugKind::Invalid)
            .map(|s| {
                format!(
                    " · AI 建议 {} / 当前 {}",
                    s.as_str(),
                    bug.severity.as_str()
                )
            })
            .unwrap_or_default();
        let summary_title = if triage.kind == BugKind::Invalid {
            format!("AI 归因建议：非缺陷（关闭）· 待确认{severity_hint}")
        } else {
            format!(
                "AI 归因建议：{} · 待确认{severity_hint}",
                bug_kind_label(triage.kind)
            )
        };
        let summary_reason = if !triage.reason.trim().is_empty() {
            Some(triage.reason.trim().to_string())
        } else if triage.kind == BugKind::Invalid {
            Some("未提供关闭理由，确认时将展开卡片内联补填".to_string())
        } else {
            None
        };
        Some(
            h_flex()
                .w_full()
                .px_4()
                .py_2()
                .gap_3()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(LucideIcon::Sparkles)
                                .size(px(13.0))
                                .text_color(tokens.warning.fg),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.warning.fg)
                                .child(summary_title),
                        )
                        .when_some(summary_reason, |el, reason| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(tokens.text_secondary)
                                    .child(reason),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("请在详情头部确认归因或改判"),
                )
                .into_any_element(),
        )
    } else if ext_update_detected {
        Some(
            h_flex()
                .w_full()
                .gap_2()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.warning.border)
                .bg(tokens.warning.bg)
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(Icon::new(LucideIcon::GitPullRequest).size(px(14.)))
                .child("检测到外部需求更新")
                .into_any_element(),
        )
    } else if let Some(ft) = fix_task.filter(|_| is_fix_blocked) {
        let mut banner = v_flex()
            .w_full()
            .gap_2()
            .px_4()
            .py_2p5()
            .border_b_1()
            .border_color(tokens.warning.border)
            .bg(tokens.warning.bg)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_1p5()
                    .child(
                        Icon::new(LucideIcon::Lock)
                            .size(px(13.0))
                            .text_color(tokens.warning.fg),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.warning.fg)
                            .child(format!(
                                "修复任务 #{} 被未完成前置依赖阻塞，请先完成以下前置任务",
                                ft.key
                            )),
                    ),
            );
        let mut deps_col = v_flex().w_full().gap_1();
        for (idx, dep) in unfinished_deps.iter().enumerate() {
            let dep_key = dep.key.clone();
            let linked_bug_ids: Vec<u32> = open_bugs_for_task(&dep.key, all_bugs)
                .into_iter()
                .map(|b| b.id)
                .collect();
            let primary_dep_bug_id = linked_bug_ids.first().copied();
            let status_label = prerequisite_status_label(dep, tasks, all_bugs);
            let status_tone = prerequisite_status_tone(dep, tasks, all_bugs, &tokens);
            let ready = is_prerequisite_ready_to_dispatch(dep, tasks, all_bugs);

            let mut actions = h_flex().flex_shrink_0().items_center().gap_1p5();
            let view_key = dep_key.clone();
            let ls_view = local_state.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("bug-{bug_id}-dep-view-{idx}")))
                    .ghost()
                    .with_size(Size::XSmall)
                    .label("查看")
                    .tooltip(if let Some(dep_bug_id) = primary_dep_bug_id {
                        format!("跳转到 BUG-{dep_bug_id}")
                    } else {
                        format!("切换到开发页查看 #{dep_key}")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        ls_view.update(cx, |s, _| {
                            if s.inline_req_action.is_some_and(|(pid, _)| pid == bug_id) {
                                s.inline_req_action = None;
                            }
                        });
                        navigate_to_prerequisite(this, ws_id, &view_key, cx);
                    })),
            );
            if ready {
                let exec_key = dep_key.clone();
                let ls_exec = local_state.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("bug-{bug_id}-dep-exec-{idx}")))
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowRight)
                        .label("先执行")
                        .tooltip(if let Some(dep_bug_id) = primary_dep_bug_id {
                            format!("选中并派发修复 BUG-{dep_bug_id}（#{exec_key}）")
                        } else {
                            format!("先派发执行前置任务 #{exec_key}")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            ls_exec.update(cx, |s, _| {
                                if s.inline_req_action.is_some_and(|(pid, _)| pid == bug_id) {
                                    s.inline_req_action = None;
                                }
                            });
                            if let Some(dep_bug_id) = primary_dep_bug_id {
                                select_bug_and_reveal(this, ws_id, dep_bug_id, cx);
                                this.bug_dispatch_fix(dep_bug_id, window, cx);
                            } else {
                                this.board_dispatch_task(exec_key.clone(), None, window, cx);
                            }
                        })),
                );
            }

            let dep_row = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(format!("#{dep_key}")),
                        )
                        .when(!linked_bug_ids.is_empty(), |el| {
                            let label = linked_bug_ids
                                .iter()
                                .map(|id| format!("BUG-{id}"))
                                .collect::<Vec<_>>()
                                .join(", ");
                            el.child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(tokens.warning.fg)
                                    .child(label),
                            )
                        })
                        .child(ui_tokens::status_pill(status_label, status_tone))
                        .when(!dep.title.trim().is_empty(), |el| {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .truncate()
                                    .text_xs()
                                    .text_color(tokens.text_secondary)
                                    .child(dep.title.clone()),
                            )
                        }),
                )
                .child(actions);
            deps_col = deps_col.child(dep_row);
        }
        banner = banner.child(deps_col);
        Some(banner.into_any_element())
    } else {
        None
    };
    let external_pending =
        requirement_confirmed && bug.req_change_status == Some(BugReqChangeStatus::ExternalPending);
    let local_amending =
        requirement_confirmed && bug.req_change_status == Some(BugReqChangeStatus::LocalAmending);
    let open_inline_req = {
        let local_state = local_state.clone();
        let input = inline_req_input.clone();
        move |app: &mut ArbiterApp, action, window: &mut Window, cx: &mut Context<ArbiterApp>| {
            app.bug_pending_action = None;
            app.bug_triage_inline_invalid_bug_id = None;
            local_state.update(cx, |state, cx| {
                state.inline_req_action = Some((bug_id, action));
                input.update(cx, |i, cx| {
                    i.set_value("", window, cx);
                    i.focus(window, cx);
                });
            });
            cx.notify();
        }
    };

    let mut header_actions = h_flex().flex_shrink_0().items_center().gap_2();
    if bug.closed_at.is_none() {
        match primary_intent {
            SpecBugActionIntent::ConfirmCloseInvalid | SpecBugActionIntent::ConfirmTriage(_) => {
                let is_impl_confirm = matches!(primary_intent, SpecBugActionIntent::ConfirmTriage(BugKind::Impl));
                let ls_hdr_manual = local_state.clone();
                header_actions = header_actions
                    .child(build_pending_triage_primary_button(
                        SharedString::from(format!("bug-{bug_id}-hdr-triage-primary")),
                        bug_id,
                        primary_intent,
                        has_invalid_reason,
                        true,
                        !is_impl_confirm,
                        cx,
                    ))
                    .when(is_impl_confirm, |el| {
                        el.child(
                            Button::new(SharedString::from(format!(
                                "bug-{bug_id}-hdr-confirm-impl-fix"
                            )))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ArrowRight)
                            .label("确认并立即修复")
                            .tooltip("确认技术实现归因、追加修复任务并立即派发修复")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.bug_confirm_impl_and_fix(bug_id, String::new(), window, cx);
                            })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("bug-{bug_id}-hdr-triage-manual")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("改判为人工复核")
                            .tooltip("在下方「AI 归因与改判」卡片中人工复核并改判归因")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                ls_hdr_manual.update(cx, |s, _| s.inline_req_action = None);
                                this.bug_enter_manual_triage_review(bug_id, cx);
                            })),
                    );
            }
            SpecBugActionIntent::DispatchTriage => {
                header_actions = header_actions.child(
                    Button::new(SharedString::from(format!("bug-{bug_id}-hdr-triage")))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("AI 归因")
                        .disabled(!has_active_change)
                        .tooltip(if has_active_change {
                            "派发至规划终端对照方案与代码给出归因建议"
                        } else {
                            "请先绑定 OpenSpec 变更"
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.bug_dispatch_triage(bug_id, window, cx);
                        })),
                );
            }
            SpecBugActionIntent::VerifyPass => {
                let ls = local_state.clone();
                header_actions = header_actions
                    .child(
                        Button::new(SharedString::from(format!("bug-{bug_id}-hdr-pass")))
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::CircleCheck)
                            .label("验证通过")
                            .tooltip("关闭 Bug 并将回归用例沉淀至 test-plan.md")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bug_verify_pass(bug_id, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("bug-{bug_id}-hdr-reject")))
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Undo)
                            .label("打回")
                            .tooltip("填写打回原因并将修复任务退回返工（+1 轮次）")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                ls.update(cx, |s, _| s.inline_req_action = None);
                                this.bug_start_pending_action(
                                    bug_id,
                                    BugPendingAction::RejectFix,
                                    window,
                                    cx,
                                );
                            })),
                    );
            }
            SpecBugActionIntent::DispatchDesignRevision => {
                header_actions = header_actions.child(
                    Button::new(SharedString::from(format!("bug-{bug_id}-hdr-design-rev")))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::FilePenLine)
                        .label("按 Bug 改方案")
                        .disabled(!has_active_change)
                        .tooltip("汇总本轮待修订的方案缺陷并派发增量修订")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_bug_design_revision(window, cx);
                        })),
                );
            }
            SpecBugActionIntent::LinkExternalProposal => {
                header_actions = header_actions.child(
                    Button::new("bug-hdr-link-ext")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::GitPullRequest)
                        .label(if is_local_mode {
                            "一键关联"
                        } else {
                            "拉取关联"
                        })
                        .tooltip(if is_local_mode {
                            "检测本地 proposal.md 变化并关联到当前 Bug"
                        } else {
                            "拉取远端 proposal.md 更新并关联到当前 Bug"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.link_external_proposal_for_bug(bug_id, cx);
                        })),
                );
            }
            SpecBugActionIntent::CloseReqAbsorbed => {
                let dev_amend = Button::new("bug-hdr-dev-amend")
                    .with_size(Size::XSmall)
                    .label("站内改需求")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_amend_requirement_modal_for_bug(bug_id, window, cx);
                    }));
                let open_inline_req = open_inline_req.clone();
                header_actions = header_actions
                    .child(
                        Button::new("bug-hdr-absorbed")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::CircleCheck)
                            .label("无需修复")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                open_inline_req(
                                    this,
                                    InlineReqAction::CloseAbsorbed,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(dev_amend.secondary());
            }
            SpecBugActionIntent::AmendRequirement => {
                let dev_amend = Button::new("bug-hdr-dev-amend")
                    .with_size(Size::XSmall)
                    .label("站内改需求")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_amend_requirement_modal_for_bug(bug_id, window, cx);
                    }));
                let open_inline_req = open_inline_req.clone();
                header_actions = header_actions
                    .child(dev_amend.primary().icon(LucideIcon::FilePenLine))
                    .child(
                        Button::new("bug-hdr-ext-wait")
                            .secondary()
                            .with_size(Size::XSmall)
                            .label("待外部更新")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                open_inline_req(
                                    this,
                                    InlineReqAction::MarkExternalPending,
                                    window,
                                    cx,
                                );
                            })),
                    );
            }
            SpecBugActionIntent::DispatchFix => {
                // Impl 或已完成文档修订转入修复中：派发修复
                let block_reason: Option<String> = if bug.revision_pending {
                    Some("方案/需求文档修订完成并生成修复任务后才可派发".to_string())
                } else if bug.fix_task_key.is_none() {
                    Some("尚无修复任务".to_string())
                } else if fix_status == Some(SwarmTaskStatus::Doing) {
                    Some("修复任务已在进行中".to_string())
                } else if fix_status == Some(SwarmTaskStatus::Done) {
                    Some("修复任务已完成".to_string())
                } else if !unfinished_deps.is_empty() {
                    let deps_desc = format_unfinished_dependencies(&unfinished_deps, all_bugs);
                    Some(format!("被前置依赖 {deps_desc} 阻塞，请先完成前置任务"))
                } else {
                    None
                };
                header_actions = header_actions.child(
                    Button::new(SharedString::from(format!("bug-{bug_id}-hdr-dispatch")))
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::ArrowRight)
                        .label("派发执行")
                        .disabled(block_reason.is_some())
                        .tooltip(
                            block_reason
                                .unwrap_or_else(|| "将修复任务派发给执行终端".to_string()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.bug_dispatch_fix(bug_id, window, cx);
                        })),
                );
            }
        }
    }

    if bug.closed_at.is_none() {
        let w = cx.weak_entity();
        let ls = local_state.clone();
        let probing = app.external_drift_probing;
        header_actions = header_actions.child(
            Button::new("bug-hdr-tools")
                .ghost()
                .with_size(Size::XSmall)
                .icon(LucideIcon::Ellipsis)
                .tooltip("缺陷操作")
                .dropdown_menu(move |mut menu, _, _| {
                    if pending_ai_triage {
                        let w = w.clone();
                        menu = menu.item(
                            PopupMenuItem::new("重新 AI 归因")
                                .disabled(!has_active_change)
                                .on_click(move |_, window, cx| {
                                    if let Some(entity) = w.upgrade() {
                                        entity.update(cx, |app, cx| {
                                            app.bug_dispatch_triage(bug_id, window, cx);
                                        });
                                    }
                                }),
                        );
                    }
                    if external_pending {
                        let w = w.clone();
                        menu =
                            menu.item(PopupMenuItem::new("检查更新").disabled(probing).on_click(
                                move |_, _, cx| {
                                    if let Some(entity) = w.upgrade() {
                                        entity.update(cx, |app, cx| {
                                            app.check_external_proposal_drift(true, cx)
                                        });
                                    }
                                },
                            ));
                    }
                    if external_pending || local_amending {
                        let w = w.clone();
                        let open_inline_req = open_inline_req.clone();
                        menu = menu.item(PopupMenuItem::new("无需修复").on_click(
                            move |_, window, cx| {
                                if let Some(entity) = w.upgrade() {
                                    entity.update(cx, |app, cx| {
                                        open_inline_req(
                                            app,
                                            InlineReqAction::CloseAbsorbed,
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            },
                        ));
                    }
                    let w = w.clone();
                    let ls = ls.clone();
                    menu.item(
                        PopupMenuItem::new("关闭为非缺陷").on_click(move |_, window, cx| {
                            if let Some(entity) = w.upgrade() {
                                entity.update(cx, |app, cx| {
                                    ls.update(cx, |state, _| state.inline_req_action = None);
                                    app.bug_start_pending_action(
                                        bug_id,
                                        BugPendingAction::CloseInvalid,
                                        window,
                                        cx,
                                    );
                                });
                            }
                        }),
                    )
                }),
        );
    }

    // 详情头部卡片
    let mut header_card = v_flex()
        .w_full()
        .gap_2p5()
        .pb_4()
        .border_b_1()
        .border_color(tokens.border_default)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_secondary)
                                .child(format!("BUG-{bug_id}")),
                        )
                        .child(render_bug_severity_selector(
                            bug_id,
                            bug.severity,
                            bug.closed_at.is_some(),
                            &tokens,
                            cx,
                        ))
                        .child(ui_tokens::status_pill(
                            bug_stage_label(stage),
                            bug_stage_tone(&tokens, stage),
                        ))
                        .when_some(bug.related_task.clone(), |el, t| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.5))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(tokens.surface_elevated)
                                    .border_1()
                                    .border_color(tokens.border_subtle)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(tokens.text_secondary)
                                    .child(format!("原任务 #{t}")),
                            )
                        })
                        .when_some(bug.fix_task_key.clone(), |el, k| {
                            if is_fix_blocked {
                                let deps_short = format_unfinished_deps_short(&unfinished_deps);
                                let pill_tip = format_unfinished_deps_tooltip(
                                    &unfinished_deps,
                                    tasks,
                                    all_bugs,
                                );
                                el.child(
                                    h_flex()
                                        .id(SharedString::from(format!("bug-{bug_id}-fix-task-pill")))
                                        .items_center()
                                        .gap_1()
                                        .px_1p5()
                                        .py(px(1.5))
                                        .rounded(px(ui_tokens::RADIUS_SM))
                                        .bg(tokens.warning.bg)
                                        .border_1()
                                        .border_color(tokens.warning.border)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(tokens.warning.fg)
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(pill_tip.clone()).build(window, cx)
                                        })
                                        .child(
                                            Icon::new(LucideIcon::Lock)
                                                .size(px(11.0))
                                                .text_color(tokens.warning.fg),
                                        )
                                        .child(format!("修复 #{k} · 阻塞（待 {deps_short}）")),
                                )
                            } else {
                                let status_suffix = fix_status
                                    .map(|s| format!(" · {}", s.label()))
                                    .unwrap_or_default();
                                let round_suffix = fix_task
                                    .filter(|t| t.review_rounds > 0)
                                    .map(|t| format!(" · 第{}轮", t.review_rounds))
                                    .unwrap_or_default();
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.5))
                                        .rounded(px(ui_tokens::RADIUS_SM))
                                        .bg(tokens.surface_elevated)
                                        .border_1()
                                        .border_color(tokens.border_subtle)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(tokens.text_secondary)
                                        .child(format!("修复 #{k}{status_suffix}{round_suffix}")),
                                )
                            }
                        })
                        .when(requirement_confirmed, |el| {
                            el.when_some(bug.linked_proposal_version, |el, ver| {
                                let rev_suffix = bug
                                    .linked_amendment_rev
                                    .map(|r| format!(" · 修订#{r}"))
                                    .unwrap_or_default();
                                el.child(
                                    div()
                                        .px_1p5()
                                        .py(px(1.5))
                                        .rounded(px(ui_tokens::RADIUS_SM))
                                        .bg(tokens.surface_elevated)
                                        .border_1()
                                        .border_color(tokens.border_subtle)
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(tokens.text_secondary)
                                        .child(format!("关联提案 v{ver}{rev_suffix}")),
                                )
                            })
                        }),
                )
                .child(header_actions),
        )
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(bug.title.clone()),
        )
        .child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .text_xs()
                .text_color(tokens.text_muted)
                .child(format!(
                    "@{}",
                    if bug.reporter.is_empty() {
                        "user"
                    } else {
                        bug.reporter.as_str()
                    }
                ))
                .child(format_bug_ts(bug.created_at))
                .when(requirement_confirmed, |el| {
                    el.when_some(bug.req_external_note.clone(), |el, note| {
                        el.child(format!("外部备注：{note}"))
                    })
                })
                .when_some(bug.close_reason.clone(), |el, reason| {
                    el.child(format!("关闭原因：{reason}"))
                }),
        );

    // 内联表单区：非缺陷原因 / 验证打回意见
    if let Some((pid, action)) = app.bug_pending_action
        && pid == bug_id
    {
        let (hint, ok_label, tone) = match action {
            BugPendingAction::CloseInvalid => {
                ("判定为非缺陷，填写关闭原因（必填）", "确认关闭", &tokens.warning)
            }
            BugPendingAction::RejectFix => {
                ("验证打回，填写具体修改意见（必填）", "确认打回", &tokens.danger)
            }
        };
        header_card = header_card.child(
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .bg(tone.bg)
                .border_1()
                .border_color(tone.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tone.fg)
                        .child(hint),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(Input::new(&app.bug_reason_input).small()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("bug-{bug_id}-inline-ok")))
                                .primary()
                                .with_size(Size::XSmall)
                                .label(ok_label)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.bug_submit_pending_action(window, cx);
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("bug-{bug_id}-inline-cancel")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bug_pending_action = None;
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }

    // 内联表单区：外部更新备注与关闭说明
    if let Some((pid, action)) = inline_req_action
        && pid == bug_id
    {
        let (hint, ok_label, required) = match action {
            InlineReqAction::MarkExternalPending => (
                "标记为待外部更新，可填写外部需求单号或备注（可选）",
                "确认标记",
                false,
            ),
            InlineReqAction::CloseAbsorbed => {
                ("无需修复，填写说明后关闭（必填）", "确认关闭", true)
            }
        };
        let ls_submit = local_state.clone();
        let ls_cancel = local_state.clone();
        let in_submit = inline_req_input.clone();
        header_card = header_card.child(
            v_flex()
                .w_full()
                .p_3()
                .gap_2()
                .rounded(px(ui_tokens::RADIUS_MD))
                .bg(tokens.info.bg)
                .border_1()
                .border_color(tokens.info.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.info.fg)
                        .child(hint),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .child(Input::new(inline_req_input).small()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("bug-{bug_id}-req-inline-ok")))
                                .primary()
                                .with_size(Size::XSmall)
                                .label(ok_label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let val = in_submit.read(cx).value().trim().to_string();
                                    if required && val.is_empty() {
                                        this.set_notice(true, "请先填写无需修复的说明", cx);
                                        return;
                                    }
                                    match action {
                                        InlineReqAction::MarkExternalPending => {
                                            this.mark_bug_external_pending(bug_id, &val, cx);
                                        }
                                        InlineReqAction::CloseAbsorbed => {
                                            this.close_bug_req_absorbed(bug_id, &val, cx);
                                        }
                                    }
                                    ls_submit.update(cx, |s, cx| {
                                        s.inline_req_action = None;
                                        in_submit.update(cx, |i, cx| i.set_value("", window, cx));
                                    });
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "bug-{bug_id}-req-inline-cancel"
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("取消")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                ls_cancel.update(cx, |s, _| {
                                    s.inline_req_action = None;
                                });
                                cx.notify();
                            })),
                        ),
                ),
        );
    }

    // AI 归因与改判区
    let is_manual_review = bug.closed_at.is_none()
        && !confirmed
        && app.bug_manual_triage_review_bug_id == Some(bug_id);
    let is_inline_invalid_open =
        bug.closed_at.is_none() && app.bug_triage_inline_invalid_bug_id == Some(bug_id);
    let triage_status_pill: Option<AnyElement> = if confirmed {
        Some(ui_tokens::status_pill("已确认", &tokens.success).into_any_element())
    } else if bug.triage.is_some() {
        Some(ui_tokens::status_pill("AI 建议 · 待确认", &tokens.warning).into_any_element())
    } else {
        None
    };

    let mut triage_card = v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .rounded(px(ui_tokens::RADIUS_MD))
        .bg(tokens.surface_elevated)
        .border_1()
        .border_color(if is_manual_review || is_inline_invalid_open {
            tokens.warning.border
        } else {
            tokens.border_default
        })
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(LucideIcon::Sparkles)
                                .size(px(14.0))
                                .text_color(tokens.text_secondary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child("AI 归因与改判"),
                        )
                        .when_some(triage_status_pill, |el, pill| el.child(pill))
                        .when(is_manual_review, |el| {
                            el.child(ui_tokens::status_pill("人工复核中", &tokens.info))
                        }),
                )
                .when_some(
                    bug.triage
                        .as_ref()
                        .filter(|t| !t.suggested_by.trim().is_empty()),
                    |el, t| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(format!("归因来源：@{}", t.suggested_by)),
                        )
                    },
                ),
        );

    if is_manual_review {
        triage_card = triage_card.child(
            div()
                .text_xs()
                .text_color(tokens.warning.fg)
                .child("已切至人工复核：请在下方 4 项中选择最终归因结论"),
        );
    }

    if let Some(t) = bug.triage.as_ref() {
        triage_card = triage_card
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .child("归因结论："),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(bug_kind_label(t.kind)),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .child("归因理由："),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .line_height(px(18.0))
                            .text_color(tokens.text_primary)
                            .child(if t.reason.trim().is_empty() {
                                "（无附加理由）".to_string()
                            } else {
                                t.reason.trim().to_string()
                            }),
                    ),
            );
        if bug.closed_at.is_none() && !t.confirmed {
            if let Some(suggested) = t.suggested_severity {
                let current = bug.severity;
                let compare_hint = if t.kind == BugKind::Invalid {
                    "该建议为非缺陷（关闭）：确认后仅关闭缺陷，不会采纳 AI 建议级别；如需调整严重级别请在关闭前使用顶栏 P0–P3 分段开关。"
                } else if bug.severity_manually_set {
                    "已手动调级：确认归因建议不会覆盖当前级别；可在顶栏 P0–P3 分段开关继续改判。"
                } else {
                    "确认当前归因建议将采纳 AI 建议级别；如需改判请在顶栏 P0–P3 分段开关手动调级。"
                };
                triage_card = triage_card.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "bug-{bug_id}-triage-severity-compare"
                        )))
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child("定级对照："),
                        )
                        .child(ui_tokens::status_pill(
                            format!("AI 建议 {}", suggested.as_str()),
                            bug_severity_tone(&tokens, suggested),
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child("/"),
                        )
                        .child(ui_tokens::status_pill(
                            format!("当前 {}", current.as_str()),
                            bug_severity_tone(&tokens, current),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(compare_hint),
                        ),
                );
            }
        }
    } else {
        triage_card = triage_card.child(
            div()
                .text_xs()
                .text_color(tokens.text_secondary)
                .child("暂无归因结论，可直接手动定性"),
        );
    }

    if bug.closed_at.is_none() {
        let show_kind_row = confirmed
            || is_manual_review
            || bug.triage.is_none()
            || is_inline_invalid_open;
        if show_kind_row {
        let mut kind_row = h_flex().w_full().flex_wrap().items_center().gap_1p5();
        for kind in [
            BugKind::Impl,
            BugKind::Design,
            BugKind::Requirement,
            BugKind::Invalid,
        ] {
            let is_current_confirmed = confirmed && suggested_kind == Some(kind);
            let is_ai_suggested = !confirmed && suggested_kind == Some(kind);
            let option_label = bug_triage_option_label(kind);
            let label = if is_ai_suggested {
                format!("确认建议 · {option_label}")
            } else {
                option_label.to_string()
            };
            let ls = local_state.clone();
            let mut btn = Button::new(SharedString::from(format!(
                "bug-{bug_id}-kind-{}",
                kind.as_str()
            )))
            .with_size(Size::XSmall)
            .label(label)
            .disabled(is_current_confirmed);
            if kind == BugKind::Invalid {
                btn = btn.tooltip(if has_invalid_reason {
                    "复用已有同类型非缺陷理由并一键确认关闭"
                } else {
                    "无同类型非空理由，点击在卡片内联补填理由后关闭"
                });
            }
            let btn = btn.on_click(cx.listener(move |this, _, window, cx| {
                ls.update(cx, |s, _| s.inline_req_action = None);
                if kind == BugKind::Invalid {
                    this.bug_confirm_invalid_or_open_inline(bug_id, window, cx);
                    return;
                }
                this.bug_triage_inline_invalid_bug_id = None;
                this.bug_manual_triage_review_bug_id = None;
                let reason = if is_ai_suggested {
                    String::new()
                } else {
                    format!("用户改判为 {}", bug_kind_label(kind))
                };
                this.bug_confirm_triage(bug_id, kind, reason, cx);
            }));
            let styled_btn = if is_current_confirmed
                || is_ai_suggested
                || (kind == BugKind::Invalid && is_inline_invalid_open)
            {
                btn.primary()
            } else {
                btn.secondary()
            };
            kind_row = kind_row.child(styled_btn);
        }
        triage_card = triage_card.child(kind_row);
        } else {
            triage_card = triage_card.child(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child("请在详情头部「确认技术实现 / 确认方案缺陷 / 确认需求变更」确认归因，或点击「改判为人工复核」后在下方案内改判"),
            );
        }

        if is_inline_invalid_open {
            triage_card = triage_card.child(
                v_flex()
                    .w_full()
                    .p_2p5()
                    .gap_2()
                    .rounded(px(ui_tokens::RADIUS_MD))
                    .bg(tokens.warning.bg)
                    .border_1()
                    .border_color(tokens.warning.border)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.warning.fg)
                            .child("判定为非缺陷并关闭，请填写非空关闭理由（必填）"),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(Input::new(&app.bug_triage_inline_invalid_input).small()),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "bug-{bug_id}-triage-invalid-confirm"
                                )))
                                .primary()
                                .with_size(Size::XSmall)
                                .label("确认关闭为非缺陷")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.bug_submit_inline_close_invalid(bug_id, window, cx);
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "bug-{bug_id}-triage-invalid-cancel"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.bug_cancel_inline_close_invalid(window, cx);
                                })),
                            ),
                    ),
            );
        }
    }

    // 读取磁盘 bugs/BUG-{id}.md 与截图缩略图
    let rel_doc_path = if bug.doc_path.trim().is_empty() {
        format!("bugs/BUG-{bug_id}.md")
    } else {
        bug.doc_path.clone()
    };
    let doc_file = resolve_bug_doc_file(app, ws_id, &rel_doc_path);
    let doc_content = doc_file
        .as_deref()
        .and_then(|p| fs::read_to_string(p).ok());
    let attachments = collect_bug_attachments(bug, doc_content.as_deref(), doc_file.as_deref());

    let image_attachments: Vec<PathBuf> = attachments
        .iter()
        .filter(|p| is_image_preview_file(p) && p.is_file())
        .cloned()
        .collect();
    let other_attachments: Vec<PathBuf> = attachments
        .iter()
        .filter(|p| !(is_image_preview_file(p) && p.is_file()))
        .cloned()
        .collect();

    let attachments_section = (!attachments.is_empty()).then(|| {
        let mut box_col = v_flex()
            .w_full()
            .p_3p5()
            .gap_2p5()
            .rounded(px(ui_tokens::RADIUS_MD))
            .bg(tokens.surface_elevated)
            .border_1()
            .border_color(tokens.border_default)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(LucideIcon::Image)
                            .size(px(14.0))
                            .text_color(tokens.text_secondary),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(format!("截图与附件 ({})", attachments.len())),
                    ),
            );

        if !image_attachments.is_empty() {
            let mut thumbs = h_flex().w_full().flex_wrap().items_start().gap_2p5();
            for (idx, path) in image_attachments.into_iter().enumerate() {
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| path.display().to_string());
                let preview_path = path.clone();
                let hover_border = ui_tokens::accent_primary(theme);
                thumbs = thumbs.child(
                    v_flex()
                        .id(SharedString::from(format!("bug-{bug_id}-img-thumb-{idx}")))
                        .w(px(144.0))
                        .rounded(px(ui_tokens::RADIUS_MD))
                        .border_1()
                        .border_color(tokens.border_default)
                        .bg(ui_tokens::surface_main(theme))
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(move |s| s.border_color(hover_border))
                        .tooltip(|window, cx| Tooltip::new("点击查看大图").build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.attachment_image_preview = Some(preview_path.clone());
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w_full()
                                .h(px(90.0))
                                .overflow_hidden()
                                .bg(ui_tokens::surface_sidebar(theme))
                                .child(
                                    img(crate::image_cache::thumbnail_image_source(
                                        path.clone(),
                                        320,
                                        200,
                                    ))
                                        .id(SharedString::from(format!(
                                            "bug-{bug_id}-img-el-{idx}"
                                        )))
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .px_2()
                                .py_1()
                                .border_t_1()
                                .border_color(tokens.border_subtle)
                                .truncate()
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child(file_name),
                        ),
                );
            }
            box_col = box_col.child(thumbs);
        }

        if !other_attachments.is_empty() {
            let mut files_row = h_flex().w_full().flex_wrap().items_center().gap_1p5();
            for (idx, path) in other_attachments.into_iter().enumerate() {
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| path.display().to_string());
                let exists = path.is_file();
                let open_path = path.clone();
                let full_tip = path.display().to_string();
                let hover_bg = tokens.row_hover;
                files_row = files_row.child(
                    h_flex()
                        .id(SharedString::from(format!("bug-{bug_id}-file-att-{idx}")))
                        .px_2()
                        .py_1()
                        .gap_1p5()
                        .items_center()
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .border_1()
                        .border_color(tokens.border_default)
                        .bg(ui_tokens::surface_main(theme))
                        .when(exists, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_terminal_file_link(
                                        open_path.clone(),
                                        None,
                                        None,
                                        window,
                                        cx,
                                    );
                                }))
                        })
                        .tooltip(move |window, cx| Tooltip::new(full_tip.clone()).build(window, cx))
                        .child(
                            Icon::new(if exists {
                                LucideIcon::FileCode
                            } else {
                                LucideIcon::CircleAlert
                            })
                            .size(px(12.0))
                            .text_color(if exists {
                                tokens.text_secondary
                            } else {
                                tokens.text_muted
                            }),
                        )
                        .child(
                            div()
                                .max_w(px(220.0))
                                .truncate()
                                .text_xs()
                                .text_color(tokens.text_primary)
                                .child(file_name),
                        ),
                );
            }
            box_col = box_col.child(files_row);
        }

        box_col
    });

    // 富文本正文区（bugs/BUG-N.md）
    let doc_base_dir = doc_file
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    let link_base_dir = doc_base_dir.clone().unwrap_or_default();
    let app_weak_doc = cx.weak_entity();
    let doc_open_path = doc_file.clone();

    let doc_card = v_flex()
        .w_full()
        .rounded(px(ui_tokens::RADIUS_MD))
        .border_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .overflow_hidden()
        .child(
            h_flex()
                .w_full()
                .px_3p5()
                .py_2()
                .items_center()
                .justify_between()
                .gap_2()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.surface_elevated)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(LucideIcon::FileText)
                                .size(px(13.0))
                                .text_color(tokens.text_secondary),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tokens.text_primary)
                                .child(rel_doc_path),
                        ),
                )
                .when_some(doc_open_path, |el, p| {
                    el.child(
                        Button::new(SharedString::from(format!("bug-{bug_id}-open-doc")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ExternalLink)
                            .label("打开文件")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_terminal_file_link(p.clone(), None, None, window, cx);
                            })),
                    )
                }),
        )
        .child(
            div().w_full().p_4().child(
                if let Some(content) = doc_content.filter(|s| !s.trim().is_empty()) {
                    let img_dir = doc_base_dir.clone();
                    let md_id = SharedString::from(format!("bug-doc-md-{ws_id}-{bug_id}"));
                    TextView::markdown(md_id.clone(), content)
                    .plugin(FrontmatterPlugin)
                    .plugin(crate::mermaid_plugin::MermaidPlugin::new_for_host(
                        theme.is_dark(),
                        md_id,
                    ))
                    .selectable(true)
                    .scrollable(false)
                    .image_source(move |uri| {
                        resolve_markdown_image_source(uri.as_ref(), img_dir.as_deref())
                    })
                    .on_link_click(move |url, _, window, cx| {
                        let raw: &str = url.as_ref();
                        if raw.starts_with("http://")
                            || raw.starts_with("https://")
                            || raw.starts_with("mailto:")
                        {
                            cx.open_url(raw);
                            return;
                        }
                        let clean = raw.split('#').next().unwrap_or(raw);
                        let (path_str, line_opt) = match clean.rsplit_once(':') {
                            Some((p, n))
                                if !p.is_empty() && n.chars().all(|c| c.is_ascii_digit()) =>
                            {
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
                            && let Some(ent) = app_weak_doc.upgrade()
                        {
                            ent.update(cx, |app, cx| {
                                if is_image_preview_file(&target) {
                                    app.attachment_image_preview = Some(target);
                                    cx.notify();
                                } else {
                                    app.open_terminal_file_link(
                                        target, line_opt, None, window, cx,
                                    );
                                }
                            });
                        }
                    })
                    .w_full()
                    .into_any_element()
                } else {
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("暂未读取到缺陷正文文档内容")
                        .into_any_element()
                },
            ),
        );

    // 底部流转时间线（倒序展示完整 BugEvent 与关联编号）
    let timeline_section = render_bug_timeline_section(bug, &tokens);

    let scroll_body = v_flex()
        .id(SharedString::from(format!("bug-detail-scroll-{bug_id}")))
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_y_scroll()
        .p_5()
        .gap_4()
        .child(header_card)
        .child(triage_card)
        .when_some(attachments_section, |el, sec| el.child(sec))
        .child(doc_card)
        .child(timeline_section);

    v_flex()
        .size_full()
        .overflow_hidden()
        .when_some(top_banner, |el, banner| el.child(banner))
        .child(scroll_body)
        .into_any_element()
}

fn render_bug_timeline_section(
    bug: &BugRecord,
    tokens: &UiTokens,
) -> Div {
    let mut section = v_flex()
        .w_full()
        .p_3p5()
        .gap_2p5()
        .rounded(px(ui_tokens::RADIUS_MD))
        .bg(tokens.surface_elevated)
        .border_1()
        .border_color(tokens.border_default)
        .child(
            h_flex()
                .w_full()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(LucideIcon::Clock)
                                .size(px(14.0))
                                .text_color(tokens.text_secondary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child(format!("流转时间线 ({})", bug.history.len())),
                        ),
                ),
        );

    if bug.history.is_empty() {
        section = section.child(
            div()
                .text_xs()
                .text_color(tokens.text_muted)
                .child("暂无流转事件"),
        );
        return section;
    }

    let mut events_col = v_flex().w_full().gap_1p5();
    for (idx, ev) in bug.history.iter().rev().enumerate() {
        events_col = events_col.child(render_bug_event_row(bug.id, idx, ev, tokens));
    }
    section.child(events_col)
}

fn render_bug_event_row(
    bug_id: u32,
    idx: usize,
    ev: &BugEvent,
    tokens: &UiTokens,
) -> AnyElement {
    let action_lbl = bug_event_action_label(&ev.action);
    let actor_str = if ev.actor.trim().is_empty() {
        String::new()
    } else {
        format!("@{}", ev.actor.trim())
    };
    h_flex()
        .id(SharedString::from(format!("bug-{bug_id}-ev-{idx}")))
        .w_full()
        .items_start()
        .justify_between()
        .gap_3()
        .py_1()
        .border_b_1()
        .border_color(tokens.border_subtle)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .items_start()
                .gap_2()
                .child(
                    div()
                        .mt(px(5.0))
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(if idx == 0 {
                            tokens.info.fg
                        } else {
                            tokens.text_muted
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            h_flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(tokens.text_primary)
                                        .child(action_lbl.to_string()),
                                )
                                .when(!actor_str.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(tokens.text_muted)
                                            .child(actor_str),
                                    )
                                }),
                        )
                        .when(!ev.note.trim().is_empty(), |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .line_height(px(17.0))
                                    .text_color(tokens.text_secondary)
                                    .child(ev.note.clone()),
                            )
                        }),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family("Menlo")
                .text_xs()
                .text_color(tokens.text_muted)
                .child(format_bug_ts(ev.at)),
        )
        .into_any_element()
}
