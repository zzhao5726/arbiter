use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use arbiter_plugin::{
    OpenSpecArtifactFileMeta, OpenSpecArtifactItem, OpenSpecArtifactStatus,
    OpenSpecWorkspaceSnapshot, find_subrepo_change_dir,
};
use arbiter_swarm::{
    CriticOutcome, FlowMode, RepoScopeSuggestionKind, RepoScopeSuggestionStatus, StageFlowKind,
    WorkspaceFlowConfig, is_proposal_design_drifted, overlay_storage_key,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use uuid::Uuid;

use crate::board::subbar;
use crate::state::{
    ArbiterApp, DesignSubTab, visible_repo_scope_suggestions,
};
use crate::ui_tokens::{self, UiTokens};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CriticListItem {
    #[default]
    Critic,
    Validate,
}

static CRITIC_ITEM_SELECTION: OnceLock<Mutex<HashMap<Uuid, CriticListItem>>> = OnceLock::new();

fn selected_critic_item(ws_id: Uuid) -> CriticListItem {
    let map = CRITIC_ITEM_SELECTION.get_or_init(|| Mutex::new(HashMap::new()));
    map.lock()
        .ok()
        .and_then(|guard| guard.get(&ws_id).copied())
        .unwrap_or_default()
}

fn set_selected_critic_item(ws_id: Uuid, item: CriticListItem) {
    let map = CRITIC_ITEM_SELECTION.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = map.lock() {
        guard.insert(ws_id, item);
    }
}

/// 显式跳过挑刺记录：仅当前方案版本的 `critic_skip:v{N}` 事件有效
pub(crate) fn critic_skip_note(cur_ver: u32) -> String {
    format!("critic_skip:v{cur_ver}")
}

/// 「方案」挑刺阶段双版本对齐状态输入
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CriticStepInput {
    pub running: bool,
    pub plan_revising: bool,
    pub verdict: Option<(CriticOutcome, u32)>,
    pub verdict_design_rev: u32,
    pub skip_marked: bool,
    pub dispatched_version: Option<u32>,
    pub dispatched_design_rev: Option<u32>,
    pub reviewed_version: Option<u32>,
    pub reviewed_design_rev: Option<u32>,
    pub cur_ver: u32,
    pub cur_design_rev: u32,
}

impl CriticStepInput {
    /// 校验结论是否与当前 `(proposal_version, design_revision)` 对齐且已通过
    pub fn verdict_ok(&self) -> bool {
        let Some((outcome, v)) = self.verdict else {
            return false;
        };
        if outcome != CriticOutcome::Pass || v != self.cur_ver {
            return false;
        }
        if self.cur_design_rev == 0 {
            self.reviewed_version.is_none_or(|rv| rv == self.cur_ver)
        } else {
            self.verdict_design_rev == self.cur_design_rev
                && self.reviewed_version == Some(self.cur_ver)
                && self.reviewed_design_rev == Some(self.cur_design_rev)
        }
    }

    /// 挑刺步骤是否已完成：双版本对齐的通过结论或显式跳过记录
    #[allow(dead_code)]
    pub fn step_done(&self) -> bool {
        self.verdict_ok() || self.skip_marked
    }

    fn verdict_block_aligned(&self) -> bool {
        self.verdict.is_some_and(|(o, v)| {
            o == CriticOutcome::Block
                && v == self.cur_ver
                && (self.cur_design_rev == 0 || self.verdict_design_rev == self.cur_design_rev)
        })
    }

    fn dispatched_aligned(&self) -> bool {
        self.dispatched_version == Some(self.cur_ver)
            && (self.cur_design_rev == 0
                || self.dispatched_design_rev == Some(self.cur_design_rev))
    }

    /// 徽标优先级：派发中(None) > 方案修订中 > 已跳过 > 挑刺阻塞 > 已通过 > 已挑刺·待确认 > 已修订·待重审 / 已过期·需重审 > 未审查
    pub fn badge(&self) -> Option<&'static str> {
        if self.running {
            None
        } else if self.plan_revising {
            Some("方案修订中")
        } else if self.skip_marked {
            Some("已跳过")
        } else if self.verdict_block_aligned() {
            Some("挑刺阻塞")
        } else if self.verdict_ok() {
            Some("已通过")
        } else if self.dispatched_aligned() {
            Some("已挑刺·待确认")
        } else if let Some((outcome, _)) = self
            .verdict
            .filter(|(_, v)| (*v, self.verdict_design_rev) != (self.cur_ver, self.cur_design_rev))
        {
            match outcome {
                CriticOutcome::Block => Some("已修订 · 待重审"),
                CriticOutcome::Pass => Some("已过期 · 需重审"),
            }
        } else {
            Some("未审查")
        }
    }
}

/// 左栏「审查与校验」列表的紧凑短状态词
pub(crate) fn critic_list_short_label(badge: Option<&str>) -> &'static str {
    match badge {
        None => "挑刺中",
        Some("方案修订中") => "修订中",
        Some("已通过") => "已通过",
        Some("已跳过") => "已跳过",
        Some("挑刺阻塞") => "阻塞",
        Some("已挑刺·待确认") => "待确认",
        Some("已修订 · 待重审") => "待重审",
        Some("已过期 · 需重审") => "已过期",
        _ => "未审查",
    }
}

/// 历史挑刺结论版本号与当前不一致时的提示胶囊文案
pub(crate) fn stale_verdict_pill_label(outcome: CriticOutcome) -> &'static str {
    match outcome {
        CriticOutcome::Block => "历史阻塞 · 方案已修订",
        CriticOutcome::Pass => "版本已过期",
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

fn format_flow_ts(ts: i64) -> String {
    if ts <= 0 {
        return "--:--:--".to_string();
    }
    let local = ts + 8 * 3600;
    let secs = local.rem_euclid(86_400);
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn artifact_file_metas(art: &OpenSpecArtifactItem) -> Vec<OpenSpecArtifactFileMeta> {
    if !art.file_metas.is_empty() {
        return art.file_metas.clone();
    }
    let fallback_rel = |p: &Path| -> String {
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

fn format_repo_tag(
    repo_name: Option<&str>,
    spec_hub_repo_name: Option<&str>,
    spec_root: Option<&Path>,
    file_path: Option<&Path>,
) -> Option<String> {
    if let Some(rn) = repo_name.map(str::trim).filter(|s| !s.is_empty()) {
        if spec_hub_repo_name == Some(rn) {
            return Some("[总仓]".to_string());
        }
        return Some(format!("[{rn}]"));
    }
    if let (Some(root), Some(fp)) = (spec_root, file_path)
        && spec_hub_repo_name.is_some()
        && fp.starts_with(root)
    {
        return Some("[总仓]".to_string());
    }
    None
}

/// 方案工作台视图（二级子导航 + 按需轻漂移横幅 + 三子视图 100% 同构双栏）
pub(crate) fn render_design_view(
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
                LucideIcon::Layers,
                "请先选择工作区",
                "在左侧工作空间栏选择或新建一个工作区后查看方案",
                &theme,
            ))
            .into_any_element();
    };

    let cfg = app.hub.workspace_flow_config(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let snap_opt = app
        .openspec_snapshot
        .as_ref()
        .filter(|_| app.openspec_snapshot_ws_id == Some(ws_id))
        .cloned();
    let cur_subtab = app
        .board_design_subtab
        .get(&ws_id)
        .copied()
        .unwrap_or_default();
    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();

    let ds = app.active_board_dispatch_state();
    let active_phase = ds.and_then(|d| d.active_phase.as_deref());
    let critic_running = active_phase == Some("critic");
    let plan_generating = matches!(
        active_phase,
        Some(
            "plan_bundle"
                | "incremental_recompute"
                | "design"
                | "specs"
                | "tasks"
                | "test-plan"
                | "overall-design"
        )
    );
    let replan_in_flight = app.auto_replan_in_flight.contains(&ws_id);
    let plan_revising = plan_generating || replan_in_flight;
    let current_design_ver = arbiter_swarm::critic_version(&overlay);
    let cur_design_rev = overlay.design_revision;
    let skip_note = critic_skip_note(current_design_ver);
    let skip_marked = overlay.stage_history.iter().any(|e| {
        e.stage == "design" && e.kind == StageFlowKind::Skip && e.note == skip_note
    });
    let critic_in = CriticStepInput {
        running: critic_running,
        plan_revising,
        verdict: overlay
            .design_critic_verdict
            .as_ref()
            .map(|v| (v.outcome, v.version)),
        verdict_design_rev: overlay
            .design_critic_verdict
            .as_ref()
            .map_or(0, |v| v.design_revision),
        skip_marked,
        dispatched_version: overlay.design_critic_dispatched_version,
        dispatched_design_rev: overlay.design_critic_dispatched_design_rev,
        reviewed_version: overlay.design_critic_reviewed_version,
        reviewed_design_rev: overlay.design_critic_reviewed_design_rev,
        cur_ver: current_design_ver,
        cur_design_rev,
    };

    let (status_label, status_color) = match critic_in.badge() {
        None => ("挑刺中", tokens.info.fg),
        Some("方案修订中") => ("方案修订中", tokens.info.fg),
        Some("已通过") => ("挑刺已过", tokens.success.fg),
        Some("已跳过") => ("已跳过", tokens.text_muted),
        Some("挑刺阻塞") => ("挑刺阻塞", tokens.danger.fg),
        Some("已挑刺·待确认") => ("已挑刺·待确认", tokens.warning.fg),
        Some("已修订 · 待重审") => ("已修订 · 待重审", tokens.warning.fg),
        Some("已过期 · 需重审") => ("已过期 · 需重审", tokens.warning.fg),
        Some(_) => ("未审查", tokens.text_muted),
    };

    let right_slot = (cur_subtab != DesignSubTab::Critic).then(|| {
        h_flex()
            .id("design-subbar-critic-status")
            .gap(px(6.0))
            .items_center()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.board_design_subtab.insert(ws_id, DesignSubTab::Critic);
                set_selected_critic_item(ws_id, CriticListItem::Critic);
                cx.notify();
            }))
            .child(
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(status_color),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(status_color)
                    .child(status_label),
            )
            .into_any_element()
    });

    let subbar_items = vec![
        subbar::SubbarItem::new(
            "design-subtab-docs",
            "方案文档",
            cur_subtab == DesignSubTab::Docs,
            move |this, _, cx| {
                this.board_design_subtab.insert(ws_id, DesignSubTab::Docs);
                cx.notify();
            },
        ),
        subbar::SubbarItem::new(
            "design-subtab-critic",
            "挑刺与校验",
            cur_subtab == DesignSubTab::Critic,
            move |this, _, cx| {
                this.board_design_subtab.insert(ws_id, DesignSubTab::Critic);
                cx.notify();
            },
        ),
        subbar::SubbarItem::new(
            "design-subtab-repos",
            "涉及仓库",
            cur_subtab == DesignSubTab::Repos,
            move |this, _, cx| {
                this.board_design_subtab.insert(ws_id, DesignSubTab::Repos);
                cx.notify();
            },
        ),
    ];

    let subbar_el = subbar::render_board_subbar(subbar_items, right_slot, &theme, cx);

    let dispatch_bar = subbar::render_active_dispatch_bar(
        app,
        ws_id,
        &[
            "critic",
            "plan_bundle",
            "incremental_recompute",
            "design",
            "specs",
            "tasks",
            "test-plan",
            "overall-design",
        ],
        &theme,
        cx,
    );

    let is_drifted = has_active_change
        && (is_proposal_design_drifted(&overlay) || has_external_proposal_drift(app));
    let drift_banner = if is_drifted && dispatch_bar.is_none() {
        Some(subbar::render_drift_banner(
            "design-proposal-drift-banner",
            &tokens.warning,
            "需求已变 · 需增量同步",
            "增量同步",
            |this, window, cx| {
                this.trigger_incremental_design_recompute(window, cx);
            },
            cx,
        ))
    } else {
        None
    };

    let feedback_bar = app.task_design_feedback_context.clone().map(|fb| {
        let note_tip = fb.note.trim().to_string();
        let summary_text = format!("来自任务 #{} · {}", fb.task_key, fb.title);
        let mut bar = h_flex()
            .id("design-task-feedback-bar")
            .w_full()
            .h(px(subbar::DRIFT_BANNER_H))
            .flex_shrink_0()
            .px(px(16.0))
            .gap_2()
            .items_center()
            .justify_between()
            .bg(tokens.info.bg)
            .border_b_1()
            .border_color(tokens.info.border);
        if !note_tip.is_empty() {
            bar = bar.tooltip(move |window, cx| Tooltip::new(note_tip.clone()).build(window, cx));
        }
        bar.child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(8.0))
                .items_center()
                .child(
                    Icon::new(LucideIcon::CornerUpLeft)
                        .size(px(13.0))
                        .text_color(tokens.info.fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.info.fg)
                        .child(summary_text),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap(px(6.0))
                .items_center()
                .child(
                    Button::new("design-task-feedback-revise")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("按此反馈修订")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_openspec_plan_bundle_with_mode(true, cx);
                        })),
                )
                .child(
                    Button::new("design-task-feedback-clear")
                        .ghost()
                        .with_size(Size::XSmall)
                        .label("清除")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.task_design_feedback_context = None;
                            cx.notify();
                        })),
                ),
        )
        .into_any_element()
    });

    let stale_overall_banner = if has_active_change {
        cfg.active_change
            .as_deref()
            .and_then(|slug| {
                let ws = app.workspace_by_id(ws_id)?;
                let spec_opt = ws.worktree_spec();
                let change_id = spec_opt
                    .and_then(|s| s.change_id.as_deref())
                    .or(cfg.change_id.as_deref());
                let repo_path = if let Some(spec) = spec_opt {
                    let biz = spec.business_repos();
                    if biz.len() == 1 {
                        Some(biz[0].worktree_path.clone())
                    } else {
                        None
                    }
                } else {
                    let proj = app.project_by_id(ws.project_id)?;
                    (proj.discovered_repos.len() <= 1)
                        .then(|| ws.effective_dir(&proj).to_path_buf())
                }?;
                let change_dir = find_subrepo_change_dir(&repo_path, slug, change_id)?;
                let old_path = change_dir.join("overall-design.md");
                old_path.is_file().then_some(old_path)
            })
            .map(|old_path| {
                subbar::render_drift_banner(
                    "design-stale-overall-design-banner",
                    &tokens.warning,
                    "单仓模式遗留旧 overall-design.md（单仓以 design.md 为准）",
                    "一键删除旧文件",
                    move |this, _, cx| {
                        this.delete_stale_single_repo_overall_design(ws_id, old_path.clone(), cx);
                    },
                    cx,
                )
            })
    } else {
        None
    };

    let body: AnyElement = match cur_subtab {
        DesignSubTab::Docs => render_docs_subtab(
            app,
            ws_id,
            &cfg,
            &overlay,
            snap_opt.as_ref(),
            is_drifted,
            &theme,
            window,
            cx,
        ),
        DesignSubTab::Critic => render_critic_subtab(
            app,
            ws_id,
            has_active_change,
            &cfg,
            &overlay,
            &critic_in,
            plan_generating,
            replan_in_flight,
            current_design_ver,
            &theme,
            cx,
        ),
        DesignSubTab::Repos => render_repos_subtab(app, ws_id, &cfg, &overlay, &theme, cx),
    };

    v_flex()
        .size_full()
        .min_h(px(0.))
        .overflow_hidden()
        .child(subbar_el)
        .when_some(drift_banner, |el, banner| el.child(banner))
        .when_some(stale_overall_banner, |el, banner| el.child(banner))
        .when_some(feedback_bar, |el, bar| el.child(bar))
        .when_some(dispatch_bar, |el, bar| el.child(bar))
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .child(body),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 子视图 1：方案文档（左侧 320px 纯粹工件清单 + 右侧全高预览）
// ---------------------------------------------------------------------------

struct DocRowEntry {
    artifact_id: String,
    artifact_label: String,
    file_path: Option<PathBuf>,
    repo_tag: Option<String>,
    title: String,
    exists: bool,
    skipped: bool,
    status_label: &'static str,
    dot_color: Hsla,
}

#[allow(clippy::too_many_arguments)]
fn render_docs_subtab(
    app: &ArbiterApp,
    _ws_id: Uuid,
    cfg: &arbiter_swarm::WorkspaceFlowConfig,
    _overlay: &arbiter_swarm::FlowRuntimeOverlay,
    snap_opt: Option<&OpenSpecWorkspaceSnapshot>,
    is_drifted: bool,
    theme: &Theme,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);

    if cfg.mode == FlowMode::Scratch || cfg.active_change.is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "当前未绑定变更",
                "请先在「需求」阶段新建或绑定一个 OpenSpec 变更",
                theme,
            ))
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
                    "正在加载方案文档…",
                    "正在读取工作区 OpenSpec 工件清单，请稍候",
                    theme,
                ))
                .into_any_element();
        }
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FolderPlus,
                "尚未加载 OpenSpec 目录",
                "在工作区初始化 OpenSpec 目录后即可管理方案文档",
                theme,
            ))
            .child(
                Button::new("design-docs-empty-init")
                    .primary()
                    .with_size(Size::Small)
                    .icon(LucideIcon::FolderPlus)
                    .label("初始化 OpenSpec")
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
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "当前未绑定变更",
                "请先选择一个 OpenSpec 变更后查看方案文档",
                theme,
            ))
            .into_any_element();
    }

    let spec_hub_repo_name = app
        .active_project()
        .and_then(|p| p.spec_hub.and_then(|h| h.repo_name));
    let spec_root = snap.spec_root.as_deref();

    let mut rows: Vec<DocRowEntry> = Vec::new();
    for art in &snap.artifacts {
        if art.id == "proposal" {
            continue;
        }
        let metas = artifact_file_metas(art);
        let dot_color = if art.skipped {
            tokens.text_muted
        } else if art.exists {
            if is_drifted {
                tokens.warning.fg
            } else {
                tokens.success.fg
            }
        } else {
            match art.status {
                OpenSpecArtifactStatus::Done => tokens.success.fg,
                OpenSpecArtifactStatus::Ready => tokens.warning.fg,
                OpenSpecArtifactStatus::Blocked => tokens.text_muted,
            }
        };
        let status_label = if art.skipped {
            "已跳过"
        } else {
            art.status.label()
        };

        if metas.is_empty() {
            let fallback_title = if art.output_path.trim().is_empty() {
                art.label.clone()
            } else {
                art.output_path.clone()
            };
            rows.push(DocRowEntry {
                artifact_id: art.id.clone(),
                artifact_label: art.label.clone(),
                file_path: None,
                repo_tag: None,
                title: fallback_title,
                exists: art.exists,
                skipped: art.skipped,
                status_label,
                dot_color,
            });
        } else {
            for meta in metas {
                let title = if meta.rel_path.trim().is_empty() {
                    meta.path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| meta.path.display().to_string())
                } else {
                    meta.rel_path.clone()
                };
                let repo_tag = format_repo_tag(
                    meta.repo_name.as_deref(),
                    spec_hub_repo_name.as_deref(),
                    spec_root,
                    Some(meta.path.as_path()),
                );
                let file_exists = meta.path.is_file();
                rows.push(DocRowEntry {
                    artifact_id: art.id.clone(),
                    artifact_label: art.label.clone(),
                    file_path: Some(meta.path),
                    repo_tag,
                    title,
                    exists: file_exists,
                    skipped: art.skipped,
                    status_label,
                    dot_color,
                });
            }
        }
    }

    if rows.is_empty() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "暂无方案工件",
                "可点击顶栏主按钮或 AI 撰写生成技术方案文档",
                theme,
            ))
            .into_any_element();
    }

    let selected_idx = app
        .board_selected_artifact_file
        .as_ref()
        .and_then(|fp| rows.iter().position(|r| r.file_path.as_ref() == Some(fp)))
        .or_else(|| {
            app.board_selected_artifact_id
                .as_deref()
                .and_then(|aid| rows.iter().position(|r| r.artifact_id == aid))
        })
        .or_else(|| rows.iter().position(|r| r.exists))
        .unwrap_or(0);

    let mut list_body = v_flex().w_full();
    for (idx, row) in rows.iter().enumerate() {
        let is_sel = idx == selected_idx;
        let aid = row.artifact_id.clone();
        let fp = row.file_path.clone();
        let trailing: Option<AnyElement> = match (&row.repo_tag, row.exists) {
            (Some(tag), true) => Some(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(tokens.accent_soft)
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(ui_tokens::accent_primary(theme))
                    .child(tag.clone())
                    .into_any_element(),
            ),
            (Some(tag), false) => Some(
                h_flex()
                    .gap(px(4.0))
                    .items_center()
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .bg(tokens.accent_soft)
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(ui_tokens::accent_primary(theme))
                            .child(tag.clone()),
                    )
                    .child(div().text_xs().text_color(tokens.text_muted).child(row.status_label))
                    .into_any_element(),
            ),
            (None, false) => Some(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(row.status_label)
                    .into_any_element(),
            ),
            (None, true) => None,
        };

        list_body = list_body.child(subbar::render_compact_list_row(
            SharedString::from(format!("design-doc-row-{idx}")),
            is_sel,
            Some(row.dot_color),
            None,
            row.title.clone(),
            trailing,
            theme,
            move |this, _, cx| {
                this.board_selected_artifact_id = Some(aid.clone());
                this.board_selected_artifact_file = fp.clone();
                cx.notify();
            },
            cx,
        ));
    }

    let sel = &rows[selected_idx];
    let sel_path = sel.file_path.clone();
    let sel_aid = sel.artifact_id.clone();
    let sel_title = sel.title.clone();
    let sel_label = sel.artifact_label.clone();
    let sel_repo_tag = sel.repo_tag.clone();
    let sel_exists = sel.exists;
    let sel_skipped = sel.skipped;
    let open_path = sel_path.clone().filter(|p| p.is_file());
    let full_path_tip = sel_path.as_ref().map(|p| p.display().to_string());

    let detail_header = h_flex()
        .w_full()
        .h(px(subbar::SUBBAR_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(sel_label),
                )
                .when_some(sel_repo_tag, |el, tag| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(ui_tokens::RADIUS_SM))
                            .bg(tokens.accent_soft)
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(ui_tokens::accent_primary(theme))
                            .child(tag),
                    )
                })
                .child(
                    div()
                        .id("design-doc-detail-path")
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .when_some(full_path_tip, |el, tip| {
                            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        })
                        .child(sel_title),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap(px(6.0))
                .items_center()
                .when_some(open_path, |el, p| {
                    el.child(
                        Button::new("design-doc-open-external")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ExternalLink)
                            .label("外部打开")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_file_location(&p, 1, 1, window, cx);
                            })),
                    )
                })
                .when(!sel_skipped, |el| {
                    el.child(
                        Button::new("design-doc-ai-revise")
                            .with_size(Size::XSmall)
                            .when(sel_exists, |b| b.secondary())
                            .when(!sel_exists, |b| b.primary())
                            .icon(LucideIcon::Sparkles)
                            .label(if sel_exists { "AI 修订" } else { "AI 撰写" })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dispatch_openspec_phase_to_ai(sel_aid.clone(), window, cx);
                            })),
                    )
                }),
        );

    let file_content = sel_path
        .as_ref()
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok());

    let preview_body: AnyElement = match (sel_path.as_ref(), file_content) {
        (Some(fp), Some(txt)) if !txt.trim().is_empty() => crate::code_view::render_rich_doc_preview(
            SharedString::from(format!("design-doc-preview-{}", fp.display())),
            fp,
            txt,
            theme,
            cx,
        )
        .into_any_element(),
        (Some(_), Some(_)) => v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "当前文档为空",
                "可点击右上角「AI 修订」补充内容或外部打开编辑",
                theme,
            ))
            .into_any_element(),
        _ => v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                if sel_skipped {
                    "已声明跳过规范文档"
                } else {
                    "该文档尚未生成"
                },
                if sel_skipped {
                    "当前为轻量变更模式，无需编写 specs 文档"
                } else {
                    "可点击右上角「AI 撰写」自动生成该工件文档"
                },
                theme,
            ))
            .into_any_element(),
    };

    let detail_pane = v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .child(detail_header)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .w_full()
                .overflow_hidden()
                .child(preview_body),
        )
        .into_any_element();

    subbar::render_dual_pane_workspace(
        "方案文档",
        None,
        list_body.into_any_element(),
        detail_pane,
        theme,
    )
}

// ---------------------------------------------------------------------------
// 子视图 2：挑刺与校验（左侧固定 2 项 + 右侧原地详情）
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_critic_subtab(
    app: &ArbiterApp,
    ws_id: Uuid,
    has_active_change: bool,
    cfg: &WorkspaceFlowConfig,
    overlay: &arbiter_swarm::FlowRuntimeOverlay,
    critic_in: &CriticStepInput,
    plan_generating: bool,
    replan_in_flight: bool,
    current_design_ver: u32,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let selected_item = selected_critic_item(ws_id);
    let is_validating = app.busy_validate_ws.contains(&ws_id);
    let skey = overlay_storage_key(cfg.active_change.as_deref());
    let auto_suppressed = app.auto_chain_suppressed.contains(&(ws_id, skey));

    let val_state = resolve_validate_display_state(app, ws_id, overlay);
    let validate_badge = validate_sub_badge(val_state.as_ref().map(|r| (r.ok, r.stale)));

    let badge = critic_in.badge();
    let critic_dot = match badge {
        None | Some("方案修订中") => tokens.info.fg,
        Some("已通过") => tokens.success.fg,
        Some("挑刺阻塞") => tokens.danger.fg,
        Some("已挑刺·待确认" | "已修订 · 待重审" | "已过期 · 需重审") => tokens.warning.fg,
        Some(_) => tokens.text_muted,
    };
    let critic_trailing = critic_list_short_label(badge);

    let validate_dot = if is_validating {
        tokens.info.fg
    } else {
        match validate_badge {
            Some("校验通过") => tokens.success.fg,
            Some("校验失败") => tokens.danger.fg,
            Some("已过期") => tokens.warning.fg,
            _ => tokens.text_muted,
        }
    };
    let validate_trailing = if is_validating {
        "校验中"
    } else {
        validate_badge.unwrap_or("未校验")
    };

    let list_body = v_flex()
        .w_full()
        .child(subbar::render_compact_list_row(
            "design-critic-row-critic",
            selected_item == CriticListItem::Critic,
            Some(critic_dot),
            None,
            "方案挑刺",
            Some(
                div()
                    .text_xs()
                    .text_color(critic_dot)
                    .child(critic_trailing)
                    .into_any_element(),
            ),
            theme,
            move |_, _, cx| {
                set_selected_critic_item(ws_id, CriticListItem::Critic);
                cx.notify();
            },
            cx,
        ))
        .child(subbar::render_compact_list_row(
            "design-critic-row-validate",
            selected_item == CriticListItem::Validate,
            Some(validate_dot),
            None,
            "规范校验",
            Some(
                div()
                    .text_xs()
                    .text_color(validate_dot)
                    .child(validate_trailing)
                    .into_any_element(),
            ),
            theme,
            move |_, _, cx| {
                set_selected_critic_item(ws_id, CriticListItem::Validate);
                cx.notify();
            },
            cx,
        ))
        .into_any_element();

    let detail_pane = match selected_item {
        CriticListItem::Critic => render_critic_detail_pane(
            ws_id,
            has_active_change,
            cfg,
            overlay,
            critic_in,
            plan_generating,
            replan_in_flight,
            current_design_ver,
            auto_suppressed,
            is_validating,
            theme,
            cx,
        ),
        CriticListItem::Validate => render_validate_detail_pane(
            has_active_change,
            overlay,
            val_state.as_ref(),
            validate_badge,
            is_validating,
            theme,
            cx,
        ),
    };

    subbar::render_dual_pane_workspace("审查与校验", None, list_body, detail_pane, theme)
}

#[allow(clippy::too_many_arguments)]
fn render_critic_detail_pane(
    ws_id: Uuid,
    has_active_change: bool,
    cfg: &WorkspaceFlowConfig,
    overlay: &arbiter_swarm::FlowRuntimeOverlay,
    critic_in: &CriticStepInput,
    plan_generating: bool,
    replan_in_flight: bool,
    current_design_ver: u32,
    auto_suppressed: bool,
    is_validating: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let badge_text = critic_in.badge().unwrap_or("挑刺中");
    let badge_tone = match critic_in.badge() {
        None | Some("方案修订中") => &tokens.info,
        Some("已通过") => &tokens.success,
        Some("挑刺阻塞") => &tokens.danger,
        Some("已挑刺·待确认" | "已修订 · 待重审" | "已过期 · 需重审") => &tokens.warning,
        Some(_) => &tokens.info,
    };

    let top_bar = h_flex()
        .w_full()
        .h(px(subbar::SUBBAR_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            h_flex()
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("方案挑刺"),
                )
                .child(ui_tokens::status_pill(badge_text, badge_tone)),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap(px(6.0))
                .items_center()
                .child(
                    Button::new("design-critic-mark-pass")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Check)
                        .label("标为通过")
                        .disabled(!has_active_change || critic_in.verdict_ok() || critic_in.plan_revising)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_design_critic_reviewed(Some(current_design_ver), cx);
                        })),
                )
                .child(
                    Button::new("design-critic-rerun")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("重新挑刺")
                        .disabled(!has_active_change || critic_in.running || critic_in.plan_revising)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.board_dispatch_design_critic(window, cx);
                        })),
                )
                .child(
                    Button::new("design-critic-validate")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::RefreshCw)
                        .label(if is_validating { "校验中" } else { "重新校验" })
                        .disabled(!has_active_change || is_validating)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !is_validating {
                                this.validate_openspec_action(cx);
                            }
                        })),
                ),
        );

    let status_desc = match critic_in.badge() {
        None => "Reviewer 正在执行只读方案挑刺，完成后将回传结论并通知看板。",
        Some("方案修订中") => "方案正在针对阻塞结论生成或增量修订中，完成后将自动或手动重新发起挑刺审查。",
        Some("已通过") => "当前方案与需求基线已完成挑刺对齐并确认通过，可进入「生成开发」或「开发」阶段。",
        Some("已跳过") => "当前版本已记录显式跳过挑刺。",
        Some("挑刺阻塞") => "Reviewer 发现阻塞性方案缺陷，请查看下方完整挑刺结论并修订方案后重新挑刺。",
        Some("已挑刺·待确认") => "已派发当前版本的方案挑刺；若人工确认方案已达标，可点击右上角「标为通过」。",
        Some("已修订 · 待重审") => "上版挑刺阻塞后方案已完成修订，请等待自动重新挑刺或点击右上角「重新挑刺」复核。",
        Some("已过期 · 需重审") => "方案或需求在最近一次挑刺后发生了变更，历史结论已失效，建议点击「重新挑刺」或确认后「标为通过」。",
        Some(_) => "当前方案尚未执行挑刺审查，点击「重新挑刺」派发只读 Reviewer 检查架构、边界与任务覆盖度。",
    };

    let mut content = v_flex().w_full().p(px(16.0)).gap(px(12.0)).child(
        v_flex()
            .w_full()
            .p(px(12.0))
            .gap(px(8.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(badge_tone.border)
            .bg(badge_tone.bg)
            .child(
                div()
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_primary)
                    .child(status_desc),
            ),
    );

    // 双版本对齐信息
    let reviewed_ver_text = critic_in
        .reviewed_version
        .map_or_else(|| "未确认".to_string(), |v| v.to_string());
    let reviewed_rev_text = critic_in
        .reviewed_design_rev
        .map_or_else(|| "未确认".to_string(), |r| r.to_string());
    content = content.child(
        h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(16.0))
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(meta_kv(
                "当前提案版本",
                critic_in.cur_ver.to_string(),
                &tokens,
            ))
            .child(meta_kv(
                "当前方案修订",
                critic_in.cur_design_rev.to_string(),
                &tokens,
            ))
            .child(meta_kv("已确认提案版本", reviewed_ver_text, &tokens))
            .child(meta_kv("已确认方案修订", reviewed_rev_text, &tokens)),
    );

    let max_rounds = cfg.max_auto_review_rounds.max(1);
    content = content.child(
        h_flex()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                Switch::new("design-auto-critic-replan-switch")
                    .with_size(Size::XSmall)
                    .checked(cfg.auto_critic_replan)
                    .label("挑刺阻塞自动回流修订")
                    .on_change(cx.listener(|this, _, _, cx| {
                        this.toggle_auto_critic_replan(cx);
                    })),
            )
            .child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(format!(
                        "自动回流轮次: {}/{max_rounds}",
                        overlay.auto_critic_replan_rounds
                    )),
            ),
    );

    if let Some(verdict) = overlay.design_critic_verdict.as_ref() {
        let outcome_label = match verdict.outcome {
            CriticOutcome::Pass => "Pass（通过）",
            CriticOutcome::Block => "Block（阻塞）",
        };
        let outcome_tone = match verdict.outcome {
            CriticOutcome::Pass => &tokens.success,
            CriticOutcome::Block => &tokens.danger,
        };
        let version_aligned = verdict.version == critic_in.cur_ver
            && (critic_in.cur_design_rev == 0
                || verdict.design_revision == critic_in.cur_design_rev);
        let reporter_text = if verdict.reporter.trim().is_empty() {
            "未知".to_string()
        } else if verdict.reporter.starts_with('@') || verdict.reporter == "user" {
            verdict.reporter.clone()
        } else {
            format!("@{}", verdict.reporter)
        };
        let summary_text = if verdict.summary.trim().is_empty() {
            "（无补充摘要）".to_string()
        } else {
            verdict.summary.clone()
        };

        content = content.child(
            v_flex()
                .w_full()
                .p(px(14.0))
                .gap(px(10.0))
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.border_default)
                .bg(tokens.surface_elevated)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            h_flex()
                                .gap(px(8.0))
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tokens.text_primary)
                                        .child("最近挑刺结论"),
                                )
                                .child(ui_tokens::status_pill(outcome_label, outcome_tone))
                                .when(!version_aligned, |el| {
                                    el.child(ui_tokens::status_pill(
                                        stale_verdict_pill_label(verdict.outcome),
                                        &tokens.warning,
                                    ))
                                }),
                        )
                        .child(
                            h_flex()
                                .gap(px(12.0))
                                .items_center()
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(tokens.text_muted)
                                        .child(format!(
                                            "proposal_version={} · design_revision={}",
                                            verdict.version, verdict.design_revision
                                        )),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(tokens.text_muted)
                                        .child(format!(
                                            "{reporter_text} · {}",
                                            format_flow_ts(verdict.at)
                                        )),
                                ),
                        ),
                )
                .child(div().w_full().h(px(1.0)).bg(tokens.border_subtle))
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .line_height(px(20.0))
                        .text_color(tokens.text_primary)
                        .child(summary_text),
                )
                .when(
                    verdict.outcome == CriticOutcome::Block && version_aligned,
                    |el| {
                        let hint = if critic_in.running || plan_generating || replan_in_flight {
                            "方案侧正在执行派发，完成后可查看最新结论或继续修订".to_string()
                        } else if overlay.auto_critic_replan_rounds >= max_rounds {
                            format!(
                                "已达自动回流上限（{}/{max_rounds}），请人工裁决或点击「修订方案」继续增量修订",
                                overlay.auto_critic_replan_rounds
                            )
                        } else if auto_suppressed {
                            "当前版本已手动取消自动闭环，可点击「修订方案」携带最新阻塞结论增量修订".to_string()
                        } else if !cfg.auto_critic_replan {
                            "自动回流修订已关闭，可点击「修订方案」携带最新阻塞结论增量修订".to_string()
                        } else {
                            format!(
                                "自动回流修订已开启（已用 {}/{max_rounds} 轮）；若未自动拉起或需立即处理，可点击「修订方案」携带最新阻塞结论增量修订",
                                overlay.auto_critic_replan_rounds
                            )
                        };
                        el.child(div().w_full().h(px(1.0)).bg(tokens.border_subtle))
                            .child(
                                h_flex()
                                    .w_full()
                                    .justify_between()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .text_xs()
                                            .text_color(tokens.warning.fg)
                                            .child(hint),
                                    )
                                    .child(
                                        Button::new("design-critic-revise-plan")
                                            .primary()
                                            .with_size(Size::XSmall)
                                            .label("修订方案")
                                            .disabled(
                                                !has_active_change
                                                    || critic_in.running
                                                    || plan_generating
                                                    || replan_in_flight,
                                            )
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.dispatch_critic_block_revision(
                                                    ws_id,
                                                    false,
                                                    Some(window),
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                    },
                ),
        );
    } else {
        content = content.child(ui_tokens::empty_state_view(
            LucideIcon::SearchCheck,
            "暂无挑刺结论",
            "点击右上角「重新挑刺」发起只读方案审查，或人工核验后点击「标为通过」",
            theme,
        ));
    }

    v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .child(top_bar)
        .child(
            div()
                .id("design-critic-detail-scroll")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(content),
        )
        .into_any_element()
}

struct ValidateDisplayState {
    ok: bool,
    report: String,
    stale: bool,
    at: i64,
    source: Option<String>,
}

fn resolve_validate_display_state(
    app: &ArbiterApp,
    ws_id: Uuid,
    overlay: &arbiter_swarm::FlowRuntimeOverlay,
) -> Option<ValidateDisplayState> {
    let rep = app.resolve_validate_report_for(ws_id, overlay)?;
    let source = overlay
        .validate_snapshot
        .as_ref()
        .filter(|s| {
            s.at == rep.at
                && s.ok == rep.ok
                && s.docs_sha256 == rep.docs_sha256
                && s.report == rep.report
        })
        .map(|s| s.source.clone());
    Some(ValidateDisplayState {
        ok: rep.ok,
        report: rep.report,
        stale: rep.stale,
        at: rep.at,
        source,
    })
}

fn render_validate_detail_pane(
    has_active_change: bool,
    _overlay: &arbiter_swarm::FlowRuntimeOverlay,
    val_state: Option<&ValidateDisplayState>,
    validate_badge: Option<&'static str>,
    is_validating: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let badge_text = if is_validating {
        "校验中"
    } else {
        validate_badge.unwrap_or("未校验")
    };
    let badge_tone = if is_validating {
        &tokens.info
    } else {
        match validate_badge {
            Some("校验通过") => &tokens.success,
            Some("校验失败") => &tokens.danger,
            Some("已过期") => &tokens.warning,
            _ => &tokens.info,
        }
    };

    let top_bar = h_flex()
        .w_full()
        .h(px(subbar::SUBBAR_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            h_flex()
                .gap(px(8.0))
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("规范校验"),
                )
                .child(ui_tokens::status_pill(badge_text, badge_tone)),
        )
        .child(
            Button::new("design-validate-rerun")
                .secondary()
                .with_size(Size::XSmall)
                .icon(LucideIcon::RefreshCw)
                .label(if is_validating { "校验中" } else { "重新校验" })
                .disabled(!has_active_change || is_validating)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !is_validating {
                        this.validate_openspec_action(cx);
                    }
                })),
        );

    let mut content = v_flex().w_full().p(px(16.0)).gap(px(12.0));
    if let Some(st) = val_state {
        if st.stale {
            content = content.child(
                h_flex()
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .gap(px(8.0))
                    .items_center()
                    .rounded(px(ui_tokens::RADIUS_MD))
                    .border_1()
                    .border_color(tokens.warning.border)
                    .bg(tokens.warning.bg)
                    .child(
                        Icon::new(LucideIcon::TriangleAlert)
                            .size(px(13.0))
                            .text_color(tokens.warning.fg),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.warning.fg)
                            .child("规范文档指纹已变化，当前校验结果已过期，请点击「重新校验」"),
                    ),
            );
        }

        let report_text = if st.report.trim().is_empty() {
            "（校验命令未输出正文）".to_string()
        } else {
            st.report.clone()
        };
        let ts_meta = match st.source.as_deref() {
            Some(src) if !src.trim().is_empty() => {
                format!("{} · 来源 {src}", format_flow_ts(st.at))
            }
            _ => format_flow_ts(st.at),
        };

        content = content.child(
            v_flex()
                .w_full()
                .p(px(14.0))
                .gap(px(10.0))
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.border_default)
                .bg(tokens.surface_elevated)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child("校验报告正文"),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(ts_meta),
                        ),
                )
                .child(div().w_full().h(px(1.0)).bg(tokens.border_subtle))
                .child(
                    div()
                        .w_full()
                        .font_family("Menlo")
                        .text_xs()
                        .line_height(px(19.0))
                        .text_color(tokens.text_primary)
                        .child(report_text),
                ),
        );
    } else {
        content = content.child(ui_tokens::empty_state_view(
            LucideIcon::FileCheck,
            "尚未运行规范校验",
            "点击右上角「重新校验」执行 OpenSpec 多仓结构与引用校验",
            theme,
        ));
    }

    v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .child(top_bar)
        .child(
            div()
                .id("design-validate-detail-scroll")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(content),
        )
        .into_any_element()
}

fn meta_kv(label: &'static str, value: String, tokens: &UiTokens) -> AnyElement {
    v_flex()
        .gap(px(2.0))
        .child(div().text_xs().text_color(tokens.text_muted).child(label))
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .child(value),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// 子视图 3：涉及仓库（Worktree 同构双栏 + 三选一建议决策卡）
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct WorktreeRepoEntry {
    name: String,
    role: &'static str,
    branch: String,
    path: PathBuf,
    dirty_count: usize,
    is_primary: bool,
    is_biz: bool,
    has_pending_sug: bool,
}

fn lookup_dirty_count_and_branch(
    app: &ArbiterApp,
    repo_name: &str,
    repo_path: &Path,
) -> (usize, Option<String>) {
    if let Some(st) = app
        .repo_git_statuses
        .iter()
        .find(|s| s.repo_path == repo_path || s.repo_name == repo_name)
    {
        return (st.files.len(), Some(st.branch.clone()));
    }
    if let Some(st) = app
        .cached_main_direct_spec_hub_status
        .as_ref()
        .filter(|s| s.repo_path == repo_path || s.repo_name == repo_name)
    {
        return (st.files.len(), Some(st.branch.clone()));
    }
    (0, None)
}

fn render_repos_subtab(
    app: &ArbiterApp,
    ws_id: Uuid,
    cfg: &arbiter_swarm::WorkspaceFlowConfig,
    overlay: &arbiter_swarm::FlowRuntimeOverlay,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let Some(ws) = app.active_workspace() else {
        return div().into_any_element();
    };
    let project_opt = app.active_project();

    if !ws.is_worktree() || ws.worktree_spec().is_none() {
        let root_name = project_opt
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| ws.name.clone());
        let root_path = project_opt
            .as_ref()
            .map(|p| p.root_path.display().to_string())
            .unwrap_or_default();
        let (dirty_cnt, branch_opt) = project_opt
            .as_ref()
            .map(|p| lookup_dirty_count_and_branch(app, &p.name, &p.root_path))
            .unwrap_or((0, None));

        let list_body = v_flex()
            .w_full()
            .child(subbar::render_compact_list_row(
                "design-repos-root-row",
                true,
                Some(tokens.success.fg),
                None,
                root_name.clone(),
                Some(
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("根项目")
                        .into_any_element(),
                ),
                theme,
                |_, _, _| {},
                cx,
            ))
            .into_any_element();

        let detail_pane = v_flex()
            .size_full()
            .p(px(20.0))
            .gap(px(12.0))
            .child(
                v_flex()
                    .p(px(14.0))
                    .gap(px(10.0))
                    .rounded(px(ui_tokens::RADIUS_MD))
                    .border_1()
                    .border_color(tokens.border_default)
                    .bg(tokens.surface_elevated)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child("当前为根项目目录工作区，无多仓 Worktree 挂载"),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(16.0))
                            .child(meta_kv("工作区", root_name, &tokens))
                            .child(meta_kv(
                                "分支",
                                branch_opt.unwrap_or_else(|| "-".to_string()),
                                &tokens,
                            ))
                            .child(meta_kv("变动文件", dirty_cnt.to_string(), &tokens)),
                    )
                    .when(!root_path.is_empty(), |el| {
                        el.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(root_path),
                        )
                    }),
            )
            .into_any_element();

        return subbar::render_dual_pane_workspace(
            "涉及仓库 (1)",
            None,
            list_body,
            detail_pane,
            theme,
        );
    }

    let Some(wt_spec) = ws.worktree_spec().cloned() else {
        return div().into_any_element();
    };
    let biz_entries = wt_spec.business_repos();
    let biz_names: Vec<String> = biz_entries.iter().map(|r| r.repo_name.clone()).collect();
    let ref_names = wt_spec.ref_repos.clone();
    let cur_primary = wt_spec
        .resolved_primary_repo()
        .or_else(|| biz_names.first().cloned());

    let pending_sug_repos: std::collections::HashSet<&str> = overlay
        .repo_scope_suggestions
        .iter()
        .filter(|s| s.status == RepoScopeSuggestionStatus::Pending)
        .map(|s| s.repo_name.as_str())
        .collect();

    let mut entries: Vec<WorktreeRepoEntry> = Vec::new();
    let mut seen_names: std::collections::HashSet<String> = std::collections::HashSet::new();

    // 1. 需求总仓（已挂载或配置于 RootProject）
    if let Some(hub_mount) = wt_spec.mounted_repos.iter().find(|r| r.is_spec_hub) {
        let (dirty_count, cached_branch) =
            lookup_dirty_count_and_branch(app, &hub_mount.repo_name, &hub_mount.worktree_path);
        let has_pending = pending_sug_repos.contains(hub_mount.repo_name.as_str());
        seen_names.insert(hub_mount.repo_name.clone());
        entries.push(WorktreeRepoEntry {
            name: hub_mount.repo_name.clone(),
            role: "需求总仓",
            branch: cached_branch.unwrap_or_else(|| hub_mount.branch.clone()),
            path: hub_mount.worktree_path.clone(),
            dirty_count,
            is_primary: false,
            is_biz: false,
            has_pending_sug: has_pending,
        });
    } else if let Some(hub_cfg) = project_opt.as_ref().and_then(|p| p.spec_hub.as_ref()) {
        let hub_name = hub_cfg
            .repo_name
            .clone()
            .unwrap_or_else(|| "需求总仓".to_string());
        let (dirty_count, cached_branch) =
            lookup_dirty_count_and_branch(app, &hub_name, &hub_cfg.path);
        let has_pending = pending_sug_repos.contains(hub_name.as_str());
        seen_names.insert(hub_name.clone());
        entries.push(WorktreeRepoEntry {
            name: hub_name,
            role: "需求总仓",
            branch: cached_branch.unwrap_or_else(|| "-".to_string()),
            path: hub_cfg.path.clone(),
            dirty_count,
            is_primary: false,
            is_biz: false,
            has_pending_sug: has_pending,
        });
    }

    // 2. 业务主仓 / 业务子仓
    for r in &biz_entries {
        let is_primary = cur_primary.as_deref() == Some(r.repo_name.as_str());
        let (dirty_count, cached_branch) =
            lookup_dirty_count_and_branch(app, &r.repo_name, &r.worktree_path);
        let has_pending = pending_sug_repos.contains(r.repo_name.as_str());
        seen_names.insert(r.repo_name.clone());
        entries.push(WorktreeRepoEntry {
            name: r.repo_name.clone(),
            role: if is_primary {
                "业务主仓"
            } else {
                "业务子仓"
            },
            branch: cached_branch.unwrap_or_else(|| r.branch.clone()),
            path: r.worktree_path.clone(),
            dirty_count,
            is_primary,
            is_biz: true,
            has_pending_sug: has_pending,
        });
    }

    // 3. 只读参考仓
    for rname in &ref_names {
        let meta_opt = project_opt
            .as_ref()
            .and_then(|p| p.discovered_repos.iter().find(|m| &m.name == rname));
        let path = meta_opt.map(|m| m.abs_path.clone()).unwrap_or_default();
        let (dirty_count, cached_branch) = lookup_dirty_count_and_branch(app, rname, &path);
        let branch = cached_branch
            .or_else(|| meta_opt.map(|m| m.default_branch.clone()))
            .unwrap_or_else(|| "-".to_string());
        let has_pending = pending_sug_repos.contains(rname.as_str());
        seen_names.insert(rname.clone());
        entries.push(WorktreeRepoEntry {
            name: rname.clone(),
            role: "只读参考仓",
            branch,
            path,
            dirty_count,
            is_primary: false,
            is_biz: false,
            has_pending_sug: has_pending,
        });
    }

    // 4. 存在未处理建议但尚未挂载的候选仓（如 Missing）
    for sug in &overlay.repo_scope_suggestions {
        if sug.status == RepoScopeSuggestionStatus::Pending && !seen_names.contains(&sug.repo_name)
        {
            let meta_opt = project_opt
                .as_ref()
                .and_then(|p| p.discovered_repos.iter().find(|m| m.name == sug.repo_name));
            let path = meta_opt.map(|m| m.abs_path.clone()).unwrap_or_default();
            let branch = meta_opt
                .map(|m| m.default_branch.clone())
                .unwrap_or_else(|| "-".to_string());
            seen_names.insert(sug.repo_name.clone());
            entries.push(WorktreeRepoEntry {
                name: sug.repo_name.clone(),
                role: "待确认仓",
                branch,
                path,
                dirty_count: 0,
                is_primary: false,
                is_biz: false,
                has_pending_sug: true,
            });
        }
    }

    let selected_name = app
        .board_selected_repo_name
        .get(&ws_id)
        .filter(|name| entries.iter().any(|e| &e.name == *name))
        .cloned()
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.has_pending_sug)
                .or_else(|| entries.iter().find(|e| e.is_primary))
                .or_else(|| entries.first())
                .map(|e| e.name.clone())
        });

    let mut list_body = v_flex().w_full();
    for (idx, entry) in entries.iter().enumerate() {
        let is_sel = selected_name.as_deref() == Some(entry.name.as_str());
        let dot_color = if entry.has_pending_sug {
            tokens.warning.fg
        } else if entry.dirty_count > 0 {
            tokens.info.fg
        } else {
            tokens.success.fg
        };
        let rname = entry.name.clone();
        let trailing = h_flex()
            .gap(px(4.0))
            .items_center()
            .when(entry.has_pending_sug, |el| {
                el.child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded_full()
                        .bg(tokens.warning.fg),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(if entry.has_pending_sug {
                        tokens.warning.fg
                    } else {
                        tokens.text_muted
                    })
                    .child(entry.role),
            )
            .into_any_element();

        list_body = list_body.child(subbar::render_compact_list_row(
            SharedString::from(format!("design-repo-row-{idx}")),
            is_sel,
            Some(dot_color),
            None,
            entry.name.clone(),
            Some(trailing),
            theme,
            move |this, _, cx| {
                this.board_selected_repo_name.insert(ws_id, rname.clone());
                cx.notify();
            },
            cx,
        ));
    }

    let selected_entry = selected_name
        .as_deref()
        .and_then(|n| entries.iter().find(|e| e.name == n))
        .cloned();

    let detail_pane = render_worktree_repo_detail_pane(
        app,
        ws_id,
        cfg,
        overlay,
        &wt_spec,
        project_opt.as_ref(),
        &biz_names,
        &ref_names,
        cur_primary.as_deref(),
        selected_entry.as_ref(),
        theme,
        cx,
    );

    subbar::render_dual_pane_workspace(
        format!("涉及仓库 ({})", entries.len()),
        None,
        list_body.into_any_element(),
        detail_pane,
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_worktree_repo_detail_pane(
    app: &ArbiterApp,
    ws_id: Uuid,
    cfg: &arbiter_swarm::WorkspaceFlowConfig,
    overlay: &arbiter_swarm::FlowRuntimeOverlay,
    wt_spec: &arbiter_workspace::WorktreeSpec,
    project_opt: Option<&arbiter_workspace::RootProject>,
    biz_names: &[String],
    ref_names: &[String],
    cur_primary: Option<&str>,
    selected_entry: Option<&WorktreeRepoEntry>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);

    let prim_label = cur_primary
        .map(ToString::to_string)
        .or_else(|| biz_names.first().cloned())
        .unwrap_or_else(|| "未选定".to_string());
    let cur_p_cmp = prim_label.clone();
    let prim_choices = biz_names.to_vec();
    let w_prim = cx.weak_entity();

    let top_bar = h_flex()
        .w_full()
        .h(px(subbar::SUBBAR_H))
        .flex_shrink_0()
        .px(px(16.0))
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap(px(8.0))
                .items_center()
                .when_some(selected_entry, |el, entry| {
                    el.child(
                        div()
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(entry.name.clone()),
                    )
                    .child(ui_tokens::status_pill(
                        entry.role,
                        if entry.is_primary {
                            &tokens.info
                        } else if entry.has_pending_sug {
                            &tokens.warning
                        } else {
                            &tokens.success
                        },
                    ))
                }),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap(px(8.0))
                .items_center()
                .when(biz_names.len() >= 2, |el| {
                    el.child(
                        Button::new("design-repos-primary-select")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Star)
                            .label(format!("主仓: {prim_label} ▾"))
                            .dropdown_menu(move |mut menu, _, _| {
                                for rname in &prim_choices {
                                    let checked = rname == &cur_p_cmp;
                                    let r_c = rname.clone();
                                    let w = w_prim.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(rname.clone()).checked(checked).on_click(
                                            move |_, _, cx| {
                                                if let Some(ent) = w.upgrade() {
                                                    ent.update(cx, |this, cx| {
                                                        this.set_active_worktree_primary_repo(
                                                            r_c.clone(),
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
                })
                .child(
                    Button::new("design-repos-toggle-adjust")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::SlidersHorizontal)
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

    let mut content = v_flex().w_full().p(px(16.0)).gap(px(12.0));

    if biz_names.is_empty() {
        content = content.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.info.border)
                .bg(tokens.info.bg)
                .text_xs()
                .text_color(tokens.info.fg)
                .child("当前未挂载任何业务子仓：可直接点击「生成方案」由 AI 探索涉及仓库，也可点击右上角「调整子仓」手动预选"),
        );
    }

    if let Some(entry) = selected_entry {
        let mut info_card = v_flex()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child("仓库信息"),
                    )
                    .when(entry.is_biz && !entry.is_primary && biz_names.len() >= 2, |el| {
                        let r_set = entry.name.clone();
                        el.child(
                            Button::new("design-repo-set-primary-btn")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Star)
                                .label("设为主仓")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_active_worktree_primary_repo(r_set.clone(), cx);
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap(px(20.0))
                    .child(meta_kv("仓库角色", entry.role.to_string(), &tokens))
                    .child(meta_kv("当前分支", entry.branch.clone(), &tokens))
                    .child(meta_kv(
                        "变动文件数",
                        entry.dirty_count.to_string(),
                        &tokens,
                    )),
            );

        if !entry.path.as_os_str().is_empty() {
            info_card = info_card.child(
                div()
                    .w_full()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(entry.path.display().to_string()),
            );
        }
        content = content.child(info_card);
    }

    // 待处理建议 / 暂停规划续跑提示
    let visible_sugs = visible_repo_scope_suggestions(&overlay.repo_scope_suggestions);
    let pending_paused_count = overlay
        .repo_scope_suggestions
        .iter()
        .filter(|s| s.status == RepoScopeSuggestionStatus::Pending && s.paused_planning)
        .count();

    if pending_paused_count > 0 {
        content = content.child(
            h_flex()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .gap(px(8.0))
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
                        .child(format!("规划已暂停，等待确认仓库范围 ({pending_paused_count})")),
                )
                .child(
                    Button::new("design-repos-resume-paused")
                        .primary()
                        .with_size(Size::XSmall)
                        .disabled(app.is_ws_repo_op_busy(ws_id))
                        .icon(LucideIcon::Play)
                        .label("按当前范围续跑")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.resume_paused_planning_now(ws_id, window, cx);
                        })),
                ),
        );
    }

    let selected_sugs: Vec<&arbiter_swarm::RepoScopeSuggestion> = match selected_entry {
        Some(entry) => visible_sugs
            .into_iter()
            .filter(|s| s.repo_name == entry.name)
            .collect(),
        None => visible_sugs,
    };

    for sug in selected_sugs {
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
        let status_label = match (sug.kind, sug.status) {
            (_, RepoScopeSuggestionStatus::Pending) if paused => "待确认·已暂停",
            (_, RepoScopeSuggestionStatus::Pending) => "待处理",
            (RepoScopeSuggestionKind::Redundant, RepoScopeSuggestionStatus::Applied) => "已移除",
            (_, RepoScopeSuggestionStatus::Applied) => "已挂载",
            (_, RepoScopeSuggestionStatus::ConvertedToRef) => "已转为只读参考仓",
            (_, RepoScopeSuggestionStatus::Reverted) => "已撤销",
            (_, RepoScopeSuggestionStatus::Dismissed) => "保持不变",
        };

        let mut sug_card = v_flex()
            .w_full()
            .p(px(14.0))
            .gap(px(10.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(if is_pending {
                tokens.warning.border
            } else {
                tokens.border_default
            })
            .bg(if is_pending {
                tokens.warning.bg
            } else {
                tokens.surface_elevated
            })
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child(format!("仓库范围建议 · {kind_label}")),
                    )
                    .child(ui_tokens::status_pill(
                        status_label,
                        if is_pending {
                            &tokens.warning
                        } else {
                            &tokens.info
                        },
                    )),
            )
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_primary)
                    .child(if sug.reason.trim().is_empty() {
                        "（未提供详细原因）".to_string()
                    } else {
                        sug.reason.clone()
                    }),
            );

        if is_pending {
            let mut btn_row = h_flex().flex_wrap().gap(px(8.0));
            match sug.kind {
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
                            Button::new(SharedString::from(format!("design-sug-rm-{sid}")))
                                .danger()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label(if busy { "处理中" } else { "移除 Worktree" })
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
                            Button::new(SharedString::from(format!("design-sug-tref-{sid}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("转为只读参考仓")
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
                            Button::new(SharedString::from(format!("design-sug-keep-{sid}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("保持不变")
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
                            Button::new(SharedString::from(format!("design-sug-mount-{sid}")))
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label(if busy { "处理中" } else { "挂载到 Worktree" })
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
                            Button::new(SharedString::from(format!("design-sug-ref-{sid}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("转为只读参考仓")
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
                            Button::new(SharedString::from(format!("design-sug-dismiss-{sid}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("保持不变")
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
                            Button::new(SharedString::from(format!("design-sug-setref-{sid}")))
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("转为只读参考仓")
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
                            Button::new(SharedString::from(format!("design-sug-tomount-{sid}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label(if busy { "处理中" } else { "挂载到 Worktree" })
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
                            Button::new(SharedString::from(format!("design-sug-refkeep-{sid}")))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("保持不变")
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
                            Button::new(SharedString::from(format!("design-sug-autokeep-{sid}")))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label("保持不变")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.acknowledge_repo_scope_suggestion(
                                        ws_id,
                                        sid1.clone(),
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("design-sug-revert-{sid}")))
                                .danger()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .label(if busy { "处理中" } else { "移除 Worktree" })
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
            }
            sug_card = sug_card.child(btn_row);
        }

        content = content.child(sug_card);
    }

    // 调整子仓面板（由右上角「调整子仓」按钮展开）
    if app.show_design_repo_adjust_popover
        && let Some(project) = project_opt
    {
        let has_spec_hub = wt_spec.mounted_repos.iter().any(|r| r.is_spec_hub);
        let spec_hub_name = project
            .spec_hub
            .as_ref()
            .and_then(|h| h.repo_name.as_deref());
        let mut adjust_box = v_flex()
            .w_full()
            .p(px(12.0))
            .gap(px(6.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child("调整 Worktree 关联子仓"),
            );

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
                .w_full()
                .py(px(4.0))
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_xs()
                        .text_color(tokens.text_primary)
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
                        Button::new(SharedString::from(format!("design-adj-toref-{rname}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .disabled(is_busy)
                            .label("转参考")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.convert_sub_repo_to_ref(
                                    ws_id,
                                    r_ref.clone(),
                                    has_spec_hub,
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
                        Button::new(SharedString::from(format!("design-adj-unmount-{rname}")))
                            .ghost()
                            .with_size(Size::XSmall)
                            .disabled(is_busy)
                            .label("卸载")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.unmount_sub_repo_ex(
                                    ws_id,
                                    r_un.clone(),
                                    false,
                                    has_spec_hub,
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
                        Button::new(SharedString::from(format!("design-adj-refmount-{rname}")))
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
                        Button::new(SharedString::from(format!("design-adj-rmref-{rname}")))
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
                        Button::new(SharedString::from(format!("design-adj-mount-{rname}")))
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
                        Button::new(SharedString::from(format!("design-adj-setref-{rname}")))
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

        content = content.child(adjust_box);
    }

    // 可持久化「自动补充漏选仓」开关
    content = content.child(
        h_flex()
            .w_full()
            .px(px(14.0))
            .py(px(10.0))
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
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
                    .text_color(tokens.text_muted)
                    .tooltip(|window, cx| {
                        Tooltip::new("开启后 AI 确认漏选需改代码的业务仓将自动挂载；关闭则暂停等待确认")
                            .build(window, cx)
                    })
                    .child(if cfg.auto_mount_missing_repos {
                        "自动挂载"
                    } else {
                        "手动确认"
                    }),
            ),
    );

    v_flex()
        .size_full()
        .min_w(px(0.))
        .overflow_hidden()
        .child(top_bar)
        .child(
            div()
                .id("design-repos-detail-scroll")
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_y_scroll()
                .child(content),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbiter_swarm::CriticOutcome::{Block, Pass};

    fn legacy_input(
        running: bool,
        verdict: Option<(arbiter_swarm::CriticOutcome, u32)>,
        skip: bool,
        dispatched: Option<u32>,
    ) -> CriticStepInput {
        CriticStepInput {
            running,
            plan_revising: false,
            verdict,
            verdict_design_rev: 0,
            skip_marked: skip,
            dispatched_version: dispatched,
            dispatched_design_rev: None,
            reviewed_version: None,
            reviewed_design_rev: None,
            cur_ver: 2,
            cur_design_rev: 0,
        }
    }

    fn dual_input(
        running: bool,
        verdict: Option<(arbiter_swarm::CriticOutcome, u32)>,
        verdict_design_rev: u32,
        dispatched_version: Option<u32>,
        dispatched_design_rev: Option<u32>,
        reviewed_version: Option<u32>,
        reviewed_design_rev: Option<u32>,
        cur_ver: u32,
        cur_design_rev: u32,
    ) -> CriticStepInput {
        CriticStepInput {
            running,
            plan_revising: false,
            verdict,
            verdict_design_rev,
            skip_marked: false,
            dispatched_version,
            dispatched_design_rev,
            reviewed_version,
            reviewed_design_rev,
            cur_ver,
            cur_design_rev,
        }
    }

    #[::core::prelude::v1::test]
    fn critic_badge_priority_and_done() {
        // 存量兼容（cur_design_rev == 0）
        assert_eq!(legacy_input(true, Some((Pass, 2)), true, None).badge(), None);
        assert_eq!(
            legacy_input(false, Some((Block, 2)), true, None).badge(),
            Some("已跳过")
        );
        assert!(legacy_input(false, None, true, None).step_done());

        let blocked = legacy_input(false, Some((Block, 2)), false, Some(2));
        assert_eq!(blocked.badge(), Some("挑刺阻塞"));
        assert!(!blocked.step_done());

        let passed = legacy_input(false, Some((Pass, 2)), false, Some(2));
        assert_eq!(passed.badge(), Some("已通过"));
        assert!(passed.step_done());

        // 版本不对齐但当前版本已派发：已挑刺·待确认
        let stale_pass_dispatched = legacy_input(false, Some((Pass, 1)), false, Some(2));
        assert_eq!(stale_pass_dispatched.badge(), Some("已挑刺·待确认"));
        assert!(!stale_pass_dispatched.step_done());

        // 历史 verdict 与当前版本不匹配且当前版本未派发：区分 Block（已修订 · 待重审）与 Pass（已过期 · 需重审）
        assert_eq!(
            legacy_input(false, Some((Block, 1)), false, None).badge(),
            Some("已修订 · 待重审")
        );
        assert_eq!(
            legacy_input(false, Some((Pass, 1)), false, None).badge(),
            Some("已过期 · 需重审")
        );
        // 无 verdict 且未对齐派发：未审查
        assert_eq!(
            legacy_input(false, None, false, Some(1)).badge(),
            Some("未审查")
        );

        // 双版本严格对齐（cur_design_rev > 0）：仅 design_revision 递增（cur_ver 未变）时旧 Pass 自动失效
        let dual_ok = dual_input(
            false,
            Some((Pass, 2)),
            3,
            Some(2),
            Some(3),
            Some(2),
            Some(3),
            2,
            3,
        );
        assert!(dual_ok.verdict_ok());
        assert!(dual_ok.step_done());
        assert_eq!(dual_ok.badge(), Some("已通过"));

        let design_rev_bumped = dual_input(
            false,
            Some((Pass, 2)),
            3,
            Some(2),
            Some(3),
            None,
            None,
            2,
            4,
        );
        assert!(!design_rev_bumped.verdict_ok());
        assert!(!design_rev_bumped.step_done());
        assert_eq!(design_rev_bumped.badge(), Some("已过期 · 需重审"));

        // 即使 reviewed 字段残留旧值，verdict_design_rev != cur_design_rev 仍判定为失效
        let residual_reviewed = dual_input(
            false,
            Some((Pass, 2)),
            3,
            Some(2),
            Some(3),
            Some(2),
            Some(3),
            2,
            4,
        );
        assert!(!residual_reviewed.verdict_ok());
        assert_eq!(residual_reviewed.badge(), Some("已过期 · 需重审"));

        // 仅派发新修订未确认
        let new_dispatch = dual_input(
            false,
            Some((Pass, 2)),
            3,
            Some(2),
            Some(4),
            None,
            None,
            2,
            4,
        );
        assert!(!new_dispatch.verdict_ok());
        assert_eq!(new_dispatch.badge(), Some("已挑刺·待确认"));

        // 当前双版本对齐 Block
        let dual_block = dual_input(
            false,
            Some((Block, 2)),
            4,
            Some(2),
            Some(4),
            None,
            None,
            2,
            4,
        );
        assert_eq!(dual_block.badge(), Some("挑刺阻塞"));
        assert!(!dual_block.step_done());

        // 历史 Block 在 design_revision 递增后仍清晰标示「已修订 · 待重审」
        let block_revised = dual_input(
            false,
            Some((Block, 2)),
            3,
            Some(2),
            Some(3),
            None,
            None,
            2,
            4,
        );
        assert_eq!(block_revised.badge(), Some("已修订 · 待重审"));
    }

    #[::core::prelude::v1::test]
    fn critic_plan_revising_priority_and_short_labels() {
        // plan_revising 低于 running，高于 skip_marked / verdict_block_aligned / verdict_ok
        let mut input = legacy_input(true, Some((Pass, 2)), true, Some(2));
        input.plan_revising = true;
        assert_eq!(input.badge(), None);

        input.running = false;
        assert_eq!(input.badge(), Some("方案修订中"));

        input.skip_marked = false;
        input.verdict = Some((Block, 2));
        assert_eq!(input.badge(), Some("方案修订中"));

        input.verdict = Some((Pass, 2));
        assert_eq!(input.badge(), Some("方案修订中"));

        // stale_verdict_pill_label 区分历史 Block 与历史 Pass
        assert_eq!(stale_verdict_pill_label(Block), "历史阻塞 · 方案已修订");
        assert_eq!(stale_verdict_pill_label(Pass), "版本已过期");

        // critic_list_short_label 完整覆盖全部状态词
        assert_eq!(critic_list_short_label(None), "挑刺中");
        assert_eq!(critic_list_short_label(Some("方案修订中")), "修订中");
        assert_eq!(critic_list_short_label(Some("已通过")), "已通过");
        assert_eq!(critic_list_short_label(Some("已跳过")), "已跳过");
        assert_eq!(critic_list_short_label(Some("挑刺阻塞")), "阻塞");
        assert_eq!(critic_list_short_label(Some("已挑刺·待确认")), "待确认");
        assert_eq!(critic_list_short_label(Some("已修订 · 待重审")), "待重审");
        assert_eq!(critic_list_short_label(Some("已过期 · 需重审")), "已过期");
        assert_eq!(critic_list_short_label(Some("未审查")), "未审查");
    }

    #[::core::prelude::v1::test]
    fn validate_badge_priority() {
        assert_eq!(validate_sub_badge(None), None);
        assert_eq!(validate_sub_badge(Some((true, false))), Some("校验通过"));
        assert_eq!(validate_sub_badge(Some((false, false))), Some("校验失败"));
        assert_eq!(validate_sub_badge(Some((false, true))), Some("校验失败"));
        assert_eq!(validate_sub_badge(Some((true, true))), Some("已过期"));
    }
}
