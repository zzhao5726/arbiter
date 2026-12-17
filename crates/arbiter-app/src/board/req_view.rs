use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use arbiter_plugin::{compute_sha256_hex, parse_proposal_version_header, OpenSpecWorkspaceSnapshot};
use arbiter_swarm::{
    flow::PendingAmendExplore, is_proposal_design_drifted, FlowMode, FlowRuntimeOverlay,
    WorkspaceFlowConfig,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Icon, Sizable as _, Size, Theme};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::board::subbar::{
    has_active_dispatch_bar, render_board_subbar,
    render_compact_list_row, render_drift_banner, render_dual_pane_workspace, SubbarItem,
};
use crate::state::{
    extract_amend_short_summary, ArbiterApp, BoardSubView, DiscoveryRecord,
    ExternalProposalDriftState, ReqSubTab, SpecCollabMode,
};
use crate::ui_tokens::{self, UiTokens};

pub(crate) const SHARED_PHYSICAL_REPO_NOTICE_COMPACT: &str =
    "共享物理仓提示：与正式版共用磁盘仓，建议新建 Worktree 或切换测试分支。";

pub(crate) fn render_shared_physical_repo_compact_banner(
    id: impl Into<SharedString>,
    tokens: &UiTokens,
) -> Option<AnyElement> {
    if !arbiter_workspace::is_test_flavor() {
        return None;
    }
    let id_str: SharedString = id.into();
    Some(
        h_flex()
            .id(id_str)
            .w_full()
            .flex_shrink_0()
            .px(px(16.0))
            .py(px(6.0))
            .gap(px(8.0))
            .items_center()
            .bg(tokens.warning.bg)
            .border_b_1()
            .border_color(tokens.warning.border)
            .child(
                Icon::new(LucideIcon::TriangleAlert)
                    .size(px(13.0))
                    .text_color(tokens.warning.fg),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_xs()
                    .line_height(px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.warning.fg)
                    .child(SHARED_PHYSICAL_REPO_NOTICE_COMPACT),
            )
            .into_any_element(),
    )
}

#[derive(Clone)]
struct HistoryListEntry {
    key: String,
    ver_badge: String,
    title: String,
    reason: String,
    actor: String,
    timestamp: Option<i64>,
    only_proposal: bool,
    bug_ids: Vec<u32>,
}

fn resolve_proposal_path(
    spec_root: &Path,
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

fn format_relative_time(ts_secs: i64) -> String {
    if ts_secs <= 0 {
        return "-".to_string();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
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

fn discovery_display_title(rec: &DiscoveryRecord) -> String {
    rec.final_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if rec.title.trim().is_empty() {
                "未命名孵化".to_string()
            } else {
                rec.title.clone()
            }
        })
}

fn is_image_attachment(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
            )
        })
        .unwrap_or(false)
}

fn collab_mode_description(mode: SpecCollabMode) -> &'static str {
    match mode {
        SpecCollabMode::LocalDir => {
            "本地目录模式：提案文档保存在本地规范目录并锁定内容指纹基线，不触发 Git 提交与推送。"
        }
        SpecCollabMode::RemoteBranchPr => {
            "远程分支模式：需求变更在独立规范分支维护，可在交付页按「需求」作用域单独提交并推送审查。"
        }
        SpecCollabMode::RemoteMainDirect => {
            "直连主干模式：推送前自动校验远端领先状态并快进拉取，提交范围严格限定为当前变更提案文件。"
        }
        SpecCollabMode::SingleRepoRemote => {
            "单仓远程模式：提案文档位于当前业务仓内，可在交付页单独勾选提案文件提交推送，与代码改动隔离。"
        }
    }
}

fn build_history_entries(
    cfg: &WorkspaceFlowConfig,
    proposal_content: &str,
) -> Vec<HistoryListEntry> {
    let vinfo = parse_proposal_version_header(proposal_content);
    let mut entries = Vec::new();
    let mut covered_versions = HashSet::new();

    for amend in cfg.amendments.iter().rev() {
        let ver_badge = if amend.proposal_version > 0 {
            covered_versions.insert(amend.proposal_version);
            format!("v{}", amend.proposal_version)
        } else {
            format!("r{}", amend.revision)
        };
        entries.push(HistoryListEntry {
            key: format!("amend-{}-{}", amend.revision, amend.proposal_version),
            ver_badge,
            title: extract_amend_short_summary(&amend.reason),
            reason: amend.reason.clone(),
            actor: amend.actor.clone(),
            timestamp: Some(amend.timestamp),
            only_proposal: amend.only_proposal,
            bug_ids: amend.source_bug_ids.clone(),
        });
    }

    for (ver, desc) in vinfo.history.iter().rev() {
        if covered_versions.contains(ver) {
            continue;
        }
        entries.push(HistoryListEntry {
            key: format!("ver-{ver}"),
            ver_badge: format!("v{ver}"),
            title: desc.clone(),
            reason: desc.clone(),
            actor: String::new(),
            timestamp: None,
            only_proposal: false,
            bug_ids: Vec::new(),
        });
    }

    entries
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExternalExploreVersionState {
    SyncedTarget,
    PendingSync,
    VersionMismatch,
}

fn short_sha256(sha: &str) -> &str {
    sha.get(..8).unwrap_or(sha)
}

fn classify_external_explore_version(
    pending: &PendingAmendExplore,
    disk_sha256: Option<&str>,
) -> ExternalExploreVersionState {
    let Some(disk) = disk_sha256 else {
        return ExternalExploreVersionState::VersionMismatch;
    };
    if let Some(target) = pending.target_proposal_sha256.as_deref() {
        if disk == target {
            ExternalExploreVersionState::SyncedTarget
        } else if disk == pending.proposal_sha256 {
            ExternalExploreVersionState::PendingSync
        } else {
            ExternalExploreVersionState::VersionMismatch
        }
    } else if disk == pending.proposal_sha256 {
        ExternalExploreVersionState::SyncedTarget
    } else {
        ExternalExploreVersionState::VersionMismatch
    }
}

fn external_explore_version_pill<'a>(
    pending: &PendingAmendExplore,
    disk_sha256: Option<&str>,
    state: ExternalExploreVersionState,
    tokens: &'a UiTokens,
) -> (String, &'a ui_tokens::SemanticTone) {
    match state {
        ExternalExploreVersionState::SyncedTarget => {
            if let Some(target) = pending.target_proposal_sha256.as_deref() {
                (format!("目标 #{} · 已同步", short_sha256(target)), &tokens.success)
            } else {
                (
                    format!(
                        "基线 v{} · #{} · 已同步",
                        pending.proposal_version,
                        short_sha256(&pending.proposal_sha256)
                    ),
                    &tokens.success,
                )
            }
        }
        ExternalExploreVersionState::PendingSync => {
            let sync_tag = match pending.target_sync_source.as_deref() {
                Some("upstream_pull") => "远端上游待拉取",
                Some("default_branch_sync") => "默认分支待同步",
                _ => "远端待同步",
            };
            if let Some(target) = pending.target_proposal_sha256.as_deref() {
                (format!("目标 #{} · {sync_tag}", short_sha256(target)), &tokens.warning)
            } else {
                (format!("v{} · {sync_tag}", pending.proposal_version), &tokens.warning)
            }
        }
        ExternalExploreVersionState::VersionMismatch => {
            let cur_tag = disk_sha256.map(short_sha256).unwrap_or("缺失");
            if let Some(target) = pending.target_proposal_sha256.as_deref() {
                (
                    format!(
                        "起点 #{} / 目标 #{} ≠ 当前 #{cur_tag}",
                        short_sha256(&pending.proposal_sha256),
                        short_sha256(target)
                    ),
                    &tokens.danger,
                )
            } else {
                (
                    format!(
                        "起点 #{} ≠ 当前 #{cur_tag}",
                        short_sha256(&pending.proposal_sha256)
                    ),
                    &tokens.danger,
                )
            }
        }
    }
}

fn external_sync_source_hint(
    source: Option<&str>,
    state: ExternalExploreVersionState,
) -> &'static str {
    match state {
        ExternalExploreVersionState::SyncedTarget => {
            "本地提案已同步至评估目标，确认后将携结论直接增量重算方案（不修改外部总仓 proposal.md）"
        }
        ExternalExploreVersionState::PendingSync => match source {
            Some("upstream_pull") => {
                "远端上游待安全拉取，确认重算时将先拉取至目标提案再携结论重算方案（不修改外部总仓 proposal.md）"
            }
            Some("default_branch_sync") => {
                "远端默认分支待同步，确认重算时将先同步至目标提案再携结论重算方案（不修改外部总仓 proposal.md）"
            }
            _ => {
                "远端目标提案待同步，确认重算时将先同步至目标提案再携结论重算方案（不修改外部总仓 proposal.md）"
            }
        },
        ExternalExploreVersionState::VersionMismatch => {
            "本地 proposal.md 已演进为其他版本（既非评估起点也非目标版本），已阻断直接重算，请对最新提案重新只读评估或放弃旧评估"
        }
    }
}

fn read_explore_summary_preview(path: &Path, max_chars: usize) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let compact = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if compact.is_empty() {
        return None;
    }
    let mut chars = compact.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        Some(format!("{preview}…"))
    } else {
        Some(preview)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_external_explore_card(
    ws_id: uuid::Uuid,
    pending: &PendingAmendExplore,
    running: bool,
    ready: bool,
    live: bool,
    disk_sha256: Option<&str>,
    version_state: ExternalExploreVersionState,
    tokens: &UiTokens,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let is_mismatch = ready && version_state == ExternalExploreVersionState::VersionMismatch;
    let card_border = if is_mismatch {
        tokens.danger.border
    } else if ready {
        tokens.info.border
    } else {
        tokens.border_default
    };
    let card_bg = if is_mismatch {
        tokens.danger.bg
    } else {
        tokens.surface_elevated
    };
    let title = if running {
        "外部提案只读影响评估（运行中）"
    } else if is_mismatch {
        "外部提案影响评估（版本已演进失配）"
    } else {
        "外部提案影响评估结论（已就绪）"
    };
    let (pill_label, pill_tone) = if running {
        ("评估中".to_string(), &tokens.info)
    } else {
        external_explore_version_pill(pending, disk_sha256, version_state, tokens)
    };
    let mut meta_parts = vec![format!(
        "起点 v{} · #{}",
        pending.proposal_version,
        short_sha256(&pending.proposal_sha256)
    )];
    if let Some(target_sha) = pending.target_proposal_sha256.as_deref() {
        meta_parts.push(format!("目标 #{}", short_sha256(target_sha)));
    }
    if is_mismatch {
        let cur = disk_sha256.map(short_sha256).unwrap_or("缺失");
        meta_parts.push(format!("当前 #{cur}"));
    }
    let agent_name = pending.agent_name.clone();
    let agent_label = format!("@{}", pending.agent_name);
    let hint_text = if running {
        "只读核查代码与既有方案影响，严禁修改外部规范总仓 proposal.md"
    } else {
        external_sync_source_hint(pending.target_sync_source.as_deref(), version_state)
    };
    let summary_preview = ready
        .then(|| read_explore_summary_preview(&pending.summary_path, 480))
        .flatten();

    let mut card = v_flex()
        .id("req-hist-ext-explore-card")
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(card_border)
        .bg(card_bg)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(
                            Icon::new(if is_mismatch {
                                LucideIcon::TriangleAlert
                            } else {
                                LucideIcon::Compass
                            })
                            .size(px(13.0))
                            .text_color(if is_mismatch {
                                tokens.danger.fg
                            } else {
                                tokens.info.fg
                            }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_mismatch {
                                    tokens.danger.fg
                                } else {
                                    tokens.text_primary
                                })
                                .child(title),
                        )
                        .child(ui_tokens::status_pill(pill_label, pill_tone)),
                )
                .child(
                    div()
                        .id("req-hist-ext-explore-agent")
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(tokens.text_muted)
                        .when(live, |el| {
                            el.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                                this.focus_workspace_terminal(ws_id, &agent_name, window, cx);
                            }))
                        })
                        .child(agent_label),
                ),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(tokens.text_muted)
                .child(meta_parts.join(" · ")),
        )
        .child(
            div()
                .text_xs()
                .line_height(px(18.0))
                .text_color(if is_mismatch {
                    tokens.danger.fg
                } else {
                    tokens.text_secondary
                })
                .child(hint_text),
        );

    if let Some(summary) = summary_preview {
        card = card.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .border_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.surface_elevated)
                .text_xs()
                .line_height(px(18.0))
                .text_color(tokens.text_primary)
                .child(summary),
        );
    }

    card.into_any_element()
}

/// 需求工作台视图（提案 / 孵化 / 变更记录三子视图 100% 同构双栏）。
pub(crate) fn render_req_view(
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
                LucideIcon::FileText,
                "请先选择工作区",
                "选择工作区后查看",
                &theme,
            ))
            .into_any_element();
    };

    app.ensure_discovery_history_loaded(ws_id);

    let cfg = app.hub.workspace_flow_config(ws_id);
    let overlay = app.hub.flow_get_overlay(ws_id);
    let snap = app
        .openspec_snapshot
        .as_ref()
        .filter(|_| app.openspec_snapshot_ws_id == Some(ws_id))
        .cloned();
    let subtab = app.board_req_subtab.get(&ws_id).copied().unwrap_or_default();
    let collab_mode = app.current_spec_collab_mode();

    let has_active_change = cfg.mode != FlowMode::Scratch && cfg.active_change.is_some();
    let active_slug = snap
        .as_ref()
        .and_then(|s| s.selected_change.clone())
        .or_else(|| has_active_change.then(|| cfg.active_change.clone()).flatten());
    let active_spec_root = snap
        .as_ref()
        .and_then(|s| s.spec_root.clone())
        .or_else(|| has_active_change.then(|| cfg.spec_root.clone()).flatten());

    let prop_path = active_spec_root
        .as_ref()
        .zip(active_slug.as_ref())
        .map(|(root, slug)| resolve_proposal_path(root, slug, snap.as_ref()));
    let prop_exists = prop_path.as_ref().is_some_and(|p| p.is_file());
    let proposal_content = prop_path
        .as_ref()
        .filter(|p| p.is_file())
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();

    let drift_opt = app
        .external_proposal_drift
        .as_ref()
        .filter(|d| {
            active_slug.as_deref() == Some(d.change_slug.as_str())
                && active_spec_root.as_deref().is_some_and(|root| {
                    crate::state::same_normalized_path(root, &d.spec_root)
                })
        })
        .cloned();
    let has_local_drift = drift_opt
        .as_ref()
        .is_some_and(|d| d.local_drifted || !d.diff_unified.trim().is_empty());
    let mut history_tab = SubbarItem::new(
        "req-subtab-history",
        "变更记录",
        subtab == ReqSubTab::History,
        move |this, _, cx| {
            this.board_req_subtab.insert(ws_id, ReqSubTab::History);
            cx.notify();
        },
    );
    history_tab.status_dot = has_local_drift.then_some(tokens.danger.fg);
    let subbar_items = vec![
        SubbarItem::new(
            "req-subtab-proposal",
            "提案",
            subtab == ReqSubTab::Proposal,
            move |this, _, cx| {
                this.board_req_subtab.insert(ws_id, ReqSubTab::Proposal);
                cx.notify();
            },
        ),
        SubbarItem::new(
            "req-subtab-discovery",
            "孵化",
            subtab == ReqSubTab::Discovery,
            move |this, _, cx| {
                this.board_req_subtab.insert(ws_id, ReqSubTab::Discovery);
                cx.notify();
            },
        ),
        history_tab,
    ];

    let collab_slot = h_flex()
        .gap_1p5()
        .items_center()
        .px_2()
        .py(px(2.0))
        .rounded(px(ui_tokens::RADIUS_SM))
        .bg(tokens.surface_elevated)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(
            Icon::new(match collab_mode {
                SpecCollabMode::LocalDir => LucideIcon::Folder,
                _ => LucideIcon::GitBranch,
            })
            .size(px(11.0))
            .text_color(tokens.text_muted),
        )
        .child(
            div()
                .text_xs()
                .text_color(tokens.text_secondary)
                .child(collab_mode.label()),
        )
        .into_any_element();

    let subbar = render_board_subbar(subbar_items, Some(collab_slot), &theme, cx);
    // 外部提案评估唯一入口：需求页顶部状态横幅（运行态统一由全局派发轻条承接，此处仅保留结论就绪/版本失配待拍板横幅）
    let req_dispatch_visible = has_active_dispatch_bar(app, ws_id);
    let amend_explore_banner: Option<AnyElement> = (|| {
        let pending = overlay.pending_amend_explore.as_ref()?;
        let (running, ready, live) = app.amend_explore_status(ws_id, pending);
        if !ready {
            return None;
        }
        if !pending.external_drift {
            if pending.banner_dismissed {
                return None;
            }
            let agent_name = pending.agent_name.clone();
            let text = format!("探索结论已就绪 · @{agent_name}");
            return Some(
                h_flex()
                    .id("req-amend-explore-status")
                    .w_full()
                    .h(px(crate::board::subbar::DRIFT_BANNER_H))
                    .flex_shrink_0()
                    .justify_between()
                    .items_center()
                    .px_4()
                    .border_b_1()
                    .border_color(tokens.info.border)
                    .bg(tokens.info.bg)
                    .child(
                        div()
                            .id("req-amend-explore-terminal")
                            .text_xs()
                            .text_color(tokens.info.fg)
                            .when(live, |el| {
                                el.cursor_pointer().on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.focus_workspace_terminal(
                                            ws_id,
                                            &agent_name,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                            })
                            .child(text),
                    )
                    .when(!running, |el| {
                        el.child(
                            Button::new("req-amend-explore-dismiss")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .tooltip("隐藏探索状态")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_pending_amend_explore_banner(cx);
                                })),
                        )
                    })
                    .into_any_element(),
            );
        }

        let disk_sha = prop_exists.then(|| compute_sha256_hex(&proposal_content));
        let version_state = classify_external_explore_version(pending, disk_sha.as_deref());
        let is_mismatch = ready && version_state == ExternalExploreVersionState::VersionMismatch;
        if pending.banner_dismissed && !is_mismatch {
            return None;
        }
        let agent_name = pending.agent_name.clone();
        if running {
            let running_text = format!(
                "外部提案影响评估中 · @{agent_name}（只读，不修改外部总仓 proposal.md）"
            );
            let target_pill = pending
                .target_proposal_sha256
                .as_deref()
                .map(|sha| format!("目标 #{}", short_sha256(sha)));
            return Some(
                h_flex()
                    .id("req-amend-explore-status")
                    .w_full()
                    .h(px(crate::board::subbar::DRIFT_BANNER_H))
                    .flex_shrink_0()
                    .justify_between()
                    .items_center()
                    .px_4()
                    .gap_2()
                    .border_b_1()
                    .border_color(tokens.info.border)
                    .bg(tokens.info.bg)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(LucideIcon::Compass)
                                    .size(px(13.0))
                                    .text_color(tokens.info.fg),
                            )
                            .child(
                                div()
                                    .id("req-amend-explore-terminal")
                                    .text_xs()
                                    .text_color(tokens.info.fg)
                                    .truncate()
                                    .when(live, |el| {
                                        el.cursor_pointer().on_click(cx.listener(
                                            move |this, _, window, cx| {
                                                this.focus_workspace_terminal(
                                                    ws_id,
                                                    &agent_name,
                                                    window,
                                                    cx,
                                                );
                                            },
                                        ))
                                    })
                                    .child(running_text),
                            )
                            .when_some(target_pill, |el, pill| {
                                el.child(ui_tokens::status_pill(pill, &tokens.info))
                            }),
                    )
                    .into_any_element(),
            );
        }

        let tone = if is_mismatch {
            &tokens.danger
        } else {
            &tokens.info
        };
        let (ver_pill_text, ver_pill_tone) =
            external_explore_version_pill(pending, disk_sha.as_deref(), version_state, &tokens);
        let sync_hint =
            external_sync_source_hint(pending.target_sync_source.as_deref(), version_state);
        let summary_preview = read_explore_summary_preview(&pending.summary_path, 160);
        let can_open_diff = drift_opt.is_some();
        let title_text = if is_mismatch {
            format!("外部评估版本已演进失配 · @{agent_name}")
        } else {
            format!("外部提案影响评估已就绪 · @{agent_name}")
        };

        let right_actions = if is_mismatch {
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new("req-ext-explore-rerun")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Compass)
                        .label("重新评估最新提案")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let choice = this.amend_explore_session_choice_for(ws_id);
                            this.trigger_external_drift_explore_with_choice(choice, window, cx);
                        })),
                )
                .child(
                    Button::new("req-ext-explore-abandon")
                        .secondary()
                        .with_size(Size::XSmall)
                        .label("放弃旧评估")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.abandon_pending_amend_explore(window, cx);
                        })),
                )
        } else {
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new("req-ext-explore-recompute")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Sparkles)
                        .label("携结论重算方案")
                        .tooltip("打开确认弹窗，携带本次外部评估结论直接增量重算方案（不修改外部总仓 proposal.md）")
                        .disabled(app.is_amend_finalize_in_flight(ws_id))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_amend_requirement_modal_restoring_pending(window, cx);
                        })),
                )
                .when(can_open_diff, |el| {
                    el.child(
                        Button::new("req-ext-explore-open-diff")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::FileDiff)
                            .label("查看对比")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_external_drift_diff_modal = true;
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Button::new("req-amend-explore-dismiss")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .tooltip("隐藏探索状态")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_pending_amend_explore_banner(cx);
                        })),
                )
        };

        Some(
            v_flex()
                .id("req-amend-explore-status")
                .w_full()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .gap_1()
                .border_b_1()
                .border_color(tone.border)
                .bg(tone.bg)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    Icon::new(if is_mismatch {
                                        LucideIcon::TriangleAlert
                                    } else {
                                        LucideIcon::Compass
                                    })
                                    .size(px(13.0))
                                    .text_color(tone.fg),
                                )
                                .child(
                                    div()
                                        .id("req-amend-explore-terminal")
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tone.fg)
                                        .when(live, |el| {
                                            el.cursor_pointer().on_click(cx.listener(
                                                move |this, _, window, cx| {
                                                    this.focus_workspace_terminal(
                                                        ws_id,
                                                        &agent_name,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ))
                                        })
                                        .child(title_text),
                                )
                                .child(ui_tokens::status_pill(ver_pill_text, ver_pill_tone)),
                        )
                        .child(right_actions),
                )
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .text_color(tone.fg)
                        .child(sync_hint),
                )
                .when_some(summary_preview, |el, preview| {
                    el.child(
                        div()
                            .w_full()
                            .truncate()
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .child(format!("评估摘要：{preview}")),
                    )
                })
                .into_any_element(),
        )
    })();
    let can_safe_pull = drift_opt.as_ref().is_some_and(|drift| drift.can_pull_upstream());
    let has_remote_update = drift_opt.as_ref().is_some_and(|drift| {
        drift.has_upstream_update() || drift.has_default_branch_update()
    });

    let has_req_top_banner = req_dispatch_visible || amend_explore_banner.is_some();
    let drift_banner = if !has_req_top_banner
        && can_safe_pull
        && subtab != ReqSubTab::History
    {
        Some(render_drift_banner(
            "req-external-drift-banner",
            &tokens.warning,
            "检测到外部需求更新",
            "拉取同步",
            |this, _, cx| {
                this.safe_pull_external_spec_repo(cx);
            },
            cx,
        ))
    } else if has_remote_update && !has_req_top_banner && subtab != ReqSubTab::History {
        Some(render_drift_banner(
            "req-external-drift-banner",
            &tokens.warning,
            "检测到外部需求更新",
            "查看变更",
            move |this, _, cx| {
                this.board_req_subtab.insert(ws_id, ReqSubTab::History);
                cx.notify();
            },
            cx,
        ))
    } else {
        None
    };

    let body = match subtab {
        ReqSubTab::Proposal => render_proposal_subtab(
            app,
            ws_id,
            &cfg,
            &overlay,
            snap.as_ref(),
            active_spec_root.as_deref(),
            active_slug.as_deref(),
            prop_path.as_deref(),
            prop_exists,
            &proposal_content,
            collab_mode,
            drift_opt.as_ref(),
            &theme,
            window,
            cx,
        ),
        ReqSubTab::Discovery => render_discovery_subtab(app, ws_id, &theme, window, cx),
        ReqSubTab::History => render_history_subtab(
            app,
            ws_id,
            &cfg,
            &overlay,
            active_spec_root.as_deref(),
            active_slug.as_deref(),
            prop_exists,
            &proposal_content,
            drift_opt.as_ref(),
            &theme,
            window,
            cx,
        ),
    };

    v_flex()
        .size_full()
        .overflow_hidden()
        .child(subbar)
        .when_some(amend_explore_banner, |el, bar| el.child(bar))
        .when_some(drift_banner, |el, bar| el.child(bar))
        .child(div().flex_1().min_h(px(0.)).overflow_hidden().child(body))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_proposal_subtab(
    app: &mut ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    overlay: &FlowRuntimeOverlay,
    snap: Option<&OpenSpecWorkspaceSnapshot>,
    spec_root: Option<&Path>,
    slug_opt: Option<&str>,
    prop_path_opt: Option<&Path>,
    prop_exists: bool,
    proposal_content: &str,
    collab_mode: SpecCollabMode,
    drift_opt: Option<&ExternalProposalDriftState>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let sel_state = window.use_keyed_state(
        SharedString::from(format!("req-prop-sel-{ws_id}")),
        cx,
        |_, _| 0usize,
    );
    let selected_idx = *sel_state.read(cx);

    let has_active_change = cfg.mode != FlowMode::Scratch && slug_opt.is_some();
    let prop_nonempty = !proposal_content.trim().is_empty();
    let disk_ver = if prop_nonempty {
        parse_proposal_version_header(proposal_content).version
    } else {
        0
    };
    let display_ver = if prop_nonempty {
        overlay.proposal_version.max(disk_ver).max(1)
    } else {
        overlay.proposal_version
    };
    let is_drifted = is_proposal_design_drifted(overlay)
        || drift_opt.is_some_and(|d| d.local_drifted || !d.diff_unified.trim().is_empty());

    let doc_trailing = if !has_active_change {
        "未绑定".to_string()
    } else if prop_nonempty {
        format!("v{display_ver}")
    } else {
        "待定稿".to_string()
    };

    let sel_doc = sel_state.clone();
    let sel_base = sel_state.clone();
    let list_body = v_flex()
        .w_full()
        .py_1()
        .child(render_compact_list_row(
            "req-prop-row-doc",
            selected_idx == 0,
            Some(if !has_active_change {
                tokens.text_muted
            } else if prop_nonempty {
                tokens.success.fg
            } else {
                tokens.warning.fg
            }),
            None,
            "proposal.md",
            Some(
                div()
                    .font_family("Menlo")
                    .child(doc_trailing)
                    .into_any_element(),
            ),
            theme,
            move |_, _, cx| {
                sel_doc.update(cx, |idx, cx| {
                    *idx = 0;
                    cx.notify();
                });
            },
            cx,
        ))
        .child(render_compact_list_row(
            "req-prop-row-baseline",
            selected_idx == 1,
            Some(if is_drifted {
                tokens.warning.fg
            } else {
                tokens.info.fg
            }),
            None,
            "基线与协同",
            None,
            theme,
            move |_, _, cx| {
                sel_base.update(cx, |idx, cx| {
                    *idx = 1;
                    cx.notify();
                });
            },
            cx,
        ))
        .into_any_element();

    let display_title = slug_opt
        .map(|s| app.resolve_change_display_title(spec_root, s))
        .unwrap_or_else(|| "需求文档".to_string());
    let slug_label = slug_opt
        .filter(|s| *s != display_title)
        .map(ToString::to_string);

    let baseline_meta = if let Some(bl) = overlay.proposal_baseline.as_ref() {
        format!("基线 v{}", bl.version)
    } else {
        "尚无基线".to_string()
    };
    let meta_text = if selected_idx == 0 && prop_nonempty {
        format!("v{display_ver} · {baseline_meta}")
    } else {
        baseline_meta
    };

    let open_path = prop_path_opt.map(Path::to_path_buf);
    let detail_header = h_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2p5()
        .gap_3()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .truncate()
                                .child(if selected_idx == 0 {
                                    display_title
                                } else {
                                    "基线与协同说明".to_string()
                                }),
                        )
                        .when_some(slug_label.filter(|_| selected_idx == 0), |el, s| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .bg(tokens.surface_elevated)
                                    .border_1()
                                    .border_color(tokens.border_subtle)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .child(s),
                            )
                        }),
                )
                .child(
                    div()
                        .id("req-proposal-version-history")
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .truncate()
                        .when(has_active_change, |el| {
                            el.cursor_pointer()
                                .tooltip(|window, cx| Tooltip::new("查看变更记录").build(window, cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_req_subtab.insert(ws_id, ReqSubTab::History);
                                    cx.notify();
                                }))
                        })
                        .child(meta_text),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .when_some(open_path.filter(|_| prop_exists), |el, p| {
                    el.child(
                        Button::new("req-detail-open-external-btn")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ExternalLink)
                            .label("外部打开")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_file_location(&p, 1, 1, window, cx);
                            })),
                    )
                }),
        );

    let has_unpromoted_discovery = app.board_discovery_history.get(&ws_id).is_some_and(|list| {
        list.iter()
            .any(|r| r.promoted_change.is_none() && r.status != "promoted")
    });

    let detail_body: AnyElement = if selected_idx == 1 {
        render_baseline_collab_detail(
            spec_root,
            prop_path_opt,
            overlay,
            collab_mode,
            is_drifted,
            theme,
        )
    } else if !has_active_change {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "当前工作区未绑定需求变更",
                "",
                theme,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Button::new("req-prop-new-requirement")
                            .primary()
                            .with_size(Size::Small)
                            .icon(LucideIcon::Plus)
                            .label("新建需求")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_new_req_modal(None, window, cx);
                            })),
                    )
                    .when(has_unpromoted_discovery, |el| {
                        el.child(
                            Button::new("req-prop-goto-disc")
                                .secondary()
                                .with_size(Size::Small)
                                .label("查看孵化记录")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.board_req_subtab.insert(ws_id, ReqSubTab::Discovery);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .into_any_element()
    } else if app.openspec_loading && snap.is_none() {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::RefreshCw,
                "正在加载需求文档",
                "",
                theme,
            ))
            .into_any_element()
    } else if let Some(path) = prop_path_opt.filter(|_| prop_nonempty) {
        crate::code_view::render_rich_doc_preview(
            SharedString::from(format!("board-req-proposal-md-{}", path.display())),
            path,
            proposal_content.to_string(),
            theme,
            cx,
        )
        .into_any_element()
    } else {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(ui_tokens::empty_state_view(
                LucideIcon::FileText,
                "尚未生成 proposal.md",
                "请点击右上角定稿需求",
                theme,
            ))
            .into_any_element()
    };

    let detail_pane = v_flex()
        .size_full()
        .overflow_hidden()
        .child(detail_header)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .child(detail_body),
        )
        .into_any_element();

    render_dual_pane_workspace("需求文档", None, list_body, detail_pane, theme)
}

fn render_baseline_collab_detail(
    spec_root: Option<&Path>,
    prop_path_opt: Option<&Path>,
    overlay: &FlowRuntimeOverlay,
    collab_mode: SpecCollabMode,
    is_drifted: bool,
    theme: &Theme,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let mut col = v_flex()
        .id("req-baseline-detail-scroll")
        .size_full()
        .overflow_y_scroll()
        .p_5()
        .gap_4();

    col = col.child(
        v_flex()
            .p_4()
            .gap_2()
            .rounded(px(ui_tokens::RADIUS_LG))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child("协同模式"),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_secondary)
                    .child(collab_mode_description(collab_mode)),
            ),
    );

    let mut base_card = v_flex()
        .p_4()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("基线快照"),
                )
                .child(ui_tokens::status_pill(
                    if is_drifted { "待同步" } else { "已对齐" },
                    if is_drifted {
                        &tokens.warning
                    } else {
                        &tokens.success
                    },
                )),
        );

    if let Some(bl) = overlay.proposal_baseline.as_ref() {
        let short_sha: String = bl.content_sha256.chars().take(12).collect();
        let rows: Vec<(&str, String)> = vec![
            ("基线版本", format!("v{}", bl.version)),
            ("内容摘要", short_sha),
            ("记录时间", format_relative_time(bl.recorded_at)),
            (
                "基准提交",
                bl.git_commit
                    .clone()
                    .unwrap_or_else(|| "未关联提交".to_string()),
            ),
        ];
        for (k, v) in rows {
            base_card = base_card.child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(tokens.text_muted)
                            .child(k),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(tokens.text_primary)
                            .child(v),
                    ),
            );
        }
    } else {
        base_card = base_card.child(
            div()
                .text_xs()
                .text_color(tokens.text_secondary)
                .child("定稿提案后将自动锁定内容指纹与版本基线，用于后续漂移探测与增量同步。"),
        );
    }

    if let Some(sr) = spec_root {
        base_card = base_card.child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(72.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("规范目录"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(sr.display().to_string()),
                ),
        );
    }
    if let Some(pp) = prop_path_opt {
        base_card = base_card.child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .w(px(72.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("提案路径"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .child(pp.display().to_string()),
                ),
        );
    }

    col.child(base_card).into_any_element()
}

fn render_discovery_subtab(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    theme: &Theme,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let unpromoted: Vec<DiscoveryRecord> = app
        .board_discovery_history
        .get(&ws_id)
        .map(|list| {
            list.iter()
                .filter(|r| r.promoted_change.is_none() && r.status != "promoted")
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let selected_rec = app
        .board_discovery_selected_id
        .as_deref()
        .and_then(|sid| unpromoted.iter().find(|r| r.id == sid))
        .or_else(|| unpromoted.iter().find(|r| r.status == "ready"))
        .or_else(|| unpromoted.first())
        .cloned();
    let selected_id = selected_rec.as_ref().map(|r| r.id.clone());

    let list_title = format!("孵化记录 ({})", unpromoted.len());

    let list_body = if unpromoted.is_empty() {
        div()
            .p_4()
            .text_xs()
            .text_color(tokens.text_muted)
            .child("暂无未转正的孵化记录")
            .into_any_element()
    } else {
        let mut col = v_flex().w_full().py_1();
        for (idx, rec) in unpromoted.iter().enumerate() {
            let rid = rec.id.clone();
            let is_sel = selected_id.as_deref() == Some(rec.id.as_str());
            let is_ready = rec.status == "ready";
            col = col.child(render_compact_list_row(
                SharedString::from(format!("req-disc-row-{idx}")),
                is_sel,
                Some(if is_ready {
                    tokens.info.fg
                } else {
                    tokens.purple.fg
                }),
                None,
                discovery_display_title(rec),
                Some(
                    div()
                        .child(if is_ready { "已定型" } else { "孵化中" })
                        .into_any_element(),
                ),
                theme,
                move |this, _, cx| {
                    this.board_discovery_selected_id = Some(rid.clone());
                    this.confirming_delete_discovery_id = None;
                    cx.notify();
                },
                cx,
            ));
        }
        col.into_any_element()
    };

    let detail_pane: AnyElement = if let Some(rec) = selected_rec {
        let rid = rec.id.clone();
        let rid_promote = rec.id.clone();
        let rid_del_ask = rec.id.clone();
        let rid_del_ok = rec.id.clone();
        let is_ready = rec.status == "ready";
        let is_promoting = app.promoting_discovery_id.as_deref() == Some(rid.as_str());
        let is_confirming_del = app.confirming_delete_discovery_id.as_deref() == Some(rid.as_str());
        let title = discovery_display_title(&rec);
        let rel_time = format_relative_time(rec.created_at as i64);
        let meta_line = if rec.agent_name.is_empty() {
            rel_time
        } else {
            format!("{rel_time} · @{}", rec.agent_name)
        };

        let result_path = rec
            .result_file
            .as_ref()
            .filter(|p| p.is_file())
            .cloned();
        let ext_path = result_path
            .clone()
            .or_else(|| rec.prompt_file.as_ref().filter(|p| p.is_file()).cloned());

        let header = h_flex()
            .w_full()
            .flex_shrink_0()
            .px_4()
            .py_2p5()
            .gap_3()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(tokens.border_default)
            .bg(ui_tokens::surface_main(theme))
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tokens.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(ui_tokens::status_pill(
                                if is_ready { "已定型" } else { "孵化中" },
                                if is_ready { &tokens.info } else { &tokens.purple },
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(tokens.text_secondary)
                            .truncate()
                            .child(meta_line),
                    ),
            )
            .child(if is_confirming_del {
                h_flex()
                    .flex_shrink_0()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("req-disc-del-cancel")
                            .ghost()
                            .with_size(Size::XSmall)
                            .label("取消")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirming_delete_discovery_id = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("req-disc-del-confirm")
                            .danger()
                            .with_size(Size::XSmall)
                            .label("确认删除")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_discovery_record(&rid_del_ok, cx);
                            })),
                    )
            } else {
                h_flex()
                    .flex_shrink_0()
                    .gap_1p5()
                    .items_center()
                    .child(
                        Button::new("req-disc-promote-btn")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ArrowRight)
                            .label("转正为正式需求")
                            .disabled(is_promoting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.quick_promote_discovery_now(&rid_promote, window, cx);
                                if !this.show_new_req_modal {
                                    this.board_req_subtab.insert(ws_id, ReqSubTab::Proposal);
                                    cx.notify();
                                }
                            })),
                    )
                    .when_some(ext_path, |el, p| {
                        el.child(
                            Button::new("req-disc-open-ext-btn")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::ExternalLink)
                                .label("外部打开")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.jump_to_file_location(&p, 1, 1, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("req-disc-del-btn")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Trash)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.confirming_delete_discovery_id = Some(rid_del_ask.clone());
                                cx.notify();
                            })),
                    )
            });

        let summary_text = rec
            .final_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let slug_hint = rec
            .suggested_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let conclusion_box = (summary_text.is_some() || slug_hint.is_some()).then(|| {
            v_flex()
                .flex_shrink_0()
                .mx_4()
                .mt_3()
                .p_3()
                .gap_1p5()
                .rounded(px(ui_tokens::RADIUS_MD))
                .border_1()
                .border_color(tokens.info.border)
                .bg(tokens.info.bg)
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.info.fg)
                                .child("孵化结论"),
                        )
                        .when_some(slug_hint.clone(), |el, slug| {
                            el.child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(tokens.info.fg)
                                    .child(format!("建议标识: {slug}")),
                            )
                        }),
                )
                .when_some(summary_text, |el, sum| {
                    el.child(
                        div()
                            .text_xs()
                            .line_height(px(18.0))
                            .text_color(tokens.text_primary)
                            .child(sum),
                    )
                })
        });

        let report_source = result_path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| rec.body.clone());
        let virtual_md_path = result_path
            .or_else(|| rec.dir_path.as_ref().map(|d| d.join("report.md")))
            .unwrap_or_else(|| PathBuf::from(format!("{}.md", rec.id)));

        let report_body: AnyElement = if !report_source.trim().is_empty() {
            crate::code_view::render_rich_doc_preview(
                SharedString::from(format!("board-req-disc-md-{}", rec.id)),
                &virtual_md_path,
                report_source,
                theme,
                cx,
            )
            .into_any_element()
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(ui_tokens::empty_state_view(
                    LucideIcon::Compass,
                    "暂无孵化报告正文",
                    "孵化完成后在此展示",
                    theme,
                ))
                .into_any_element()
        };

        let attachments_bar = (!rec.attachments.is_empty()).then(|| {
            let mut row = h_flex()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .gap_1p5()
                .flex_wrap()
                .items_center()
                .border_t_1()
                .border_color(tokens.border_subtle)
                .bg(tokens.surface_elevated)
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child("附件:"),
                );
            for (ai, att) in rec.attachments.iter().enumerate() {
                let name = att
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("附件")
                    .to_string();
                let att_path = att.clone();
                let is_img = is_image_attachment(att);
                row = row.child(
                    Button::new(SharedString::from(format!("req-disc-att-{ai}")))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(if is_img {
                            LucideIcon::Image
                        } else {
                            LucideIcon::Paperclip
                        })
                        .label(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if is_img {
                                this.attachment_image_preview = Some(att_path.clone());
                                cx.notify();
                            } else {
                                this.open_path_in_os(&att_path, cx);
                            }
                        })),
                );
            }
            row
        });

        v_flex()
            .size_full()
            .overflow_hidden()
            .child(header)
            .when_some(conclusion_box, |el, box_el| el.child(box_el))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .overflow_hidden()
                    .child(report_body),
            )
            .when_some(attachments_bar, |el, bar| el.child(bar))
            .into_any_element()
    } else {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(ui_tokens::empty_state_view(
                LucideIcon::Compass,
                "暂无孵化记录",
                "",
                theme,
            ))
            .child(
                Button::new("req-discovery-new-requirement")
                    .primary()
                    .with_size(Size::Small)
                    .icon(LucideIcon::Plus)
                    .label("新建需求")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_new_req_modal(None, window, cx);
                    })),
            )
            .into_any_element()
    };

    render_dual_pane_workspace(
        list_title,
        None,
        list_body,
        detail_pane,
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_history_subtab(
    app: &ArbiterApp,
    ws_id: uuid::Uuid,
    cfg: &WorkspaceFlowConfig,
    overlay: &FlowRuntimeOverlay,
    spec_root: Option<&Path>,
    slug_opt: Option<&str>,
    prop_exists: bool,
    proposal_content: &str,
    drift_opt: Option<&ExternalProposalDriftState>,
    theme: &Theme,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = UiTokens::from_theme(theme);
    let entries = build_history_entries(cfg, proposal_content);
    let sel_state = window.use_keyed_state(
        SharedString::from(format!("req-hist-sel-{ws_id}")),
        cx,
        |_, _| Option::<String>::None,
    );
    let stored_key = sel_state.read(cx).clone();
    let selected_entry = stored_key
        .as_deref()
        .and_then(|k| entries.iter().find(|e| e.key == k))
        .or_else(|| entries.first())
        .cloned();
    let selected_key = selected_entry.as_ref().map(|e| e.key.clone());

    let list_title = format!("变更记录 ({})", entries.len());
    let list_body = if entries.is_empty() {
        div()
            .p_4()
            .text_xs()
            .text_color(tokens.text_muted)
            .child("暂无历史修订记录")
            .into_any_element()
    } else {
        let mut col = v_flex().w_full().py_1();
        for (idx, entry) in entries.iter().enumerate() {
            let key_click = entry.key.clone();
            let sel_clone = sel_state.clone();
            let is_sel = selected_key.as_deref() == Some(entry.key.as_str());
            let trailing = if !entry.bug_ids.is_empty() {
                let bug_lbl = if entry.bug_ids.len() == 1 {
                    format!("BUG-{}", entry.bug_ids[0])
                } else {
                    format!("BUG-{} +{}", entry.bug_ids[0], entry.bug_ids.len() - 1)
                };
                Some(ui_tokens::status_pill(bug_lbl, &tokens.purple).into_any_element())
            } else if entry.only_proposal {
                Some(div().child("仅提案").into_any_element())
            } else {
                entry
                    .timestamp
                    .map(|ts| div().child(format_relative_time(ts)).into_any_element())
            };
            col = col.child(render_compact_list_row(
                SharedString::from(format!("req-hist-row-{idx}")),
                is_sel,
                None,
                Some(entry.ver_badge.clone().into()),
                entry.title.clone(),
                trailing,
                theme,
                move |_, _, cx| {
                    sel_clone.update(cx, |s, cx| {
                        *s = Some(key_click.clone());
                        cx.notify();
                    });
                },
                cx,
            ));
        }
        col.into_any_element()
    };

    let has_active_change = cfg.mode != FlowMode::Scratch && slug_opt.is_some();
    let probe = drift_opt.and_then(|d| d.remote_probe.as_ref());
    let behind_count = probe.map_or(0, |p| p.behind_count);
    let can_safe_pull = drift_opt.is_some_and(|drift| drift.can_pull_upstream());
    let default_branch_ref = probe.and_then(|p| p.default_branch_ref.clone());
    let default_diff = probe
        .map(|p| p.default_branch_proposal_diff.clone())
        .unwrap_or_default();
    let has_default_branch_drift =
        drift_opt.is_some_and(|drift| drift.has_default_branch_update());
    let has_local_diff =
        drift_opt.is_some_and(|d| d.local_drifted || !d.diff_unified.trim().is_empty());
    let is_drifted = is_proposal_design_drifted(overlay)
        || overlay.design_sync_in_progress
        || has_local_diff
        || behind_count > 0
        || has_default_branch_drift;

    let compare_default = has_default_branch_drift && !can_safe_pull;
    let pending_explore = overlay.pending_amend_explore.as_ref();
    let (explore_running, explore_ready, explore_live) = pending_explore
        .map(|pending| app.amend_explore_status(ws_id, pending))
        .unwrap_or_default();
    let external_explore_active =
        pending_explore.filter(|p| p.external_drift && (explore_running || explore_ready));
    let external_explore_ready = pending_explore.filter(|p| p.external_drift && explore_ready);
    let disk_sha = prop_exists.then(|| compute_sha256_hex(proposal_content));
    let external_version_state = external_explore_active
        .map(|p| classify_external_explore_version(p, disk_sha.as_deref()));
    let probing = app.external_drift_probing;
    let app_weak = cx.weak_entity();

    let detail_header_title = selected_entry
        .as_ref()
        .map(|e| e.title.clone())
        .unwrap_or_else(|| "变更与漂移状态".to_string());

    let detail_header = h_flex()
        .w_full()
        .flex_shrink_0()
        .px_4()
        .py_2p5()
        .gap_2()
        .flex_wrap()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_2()
                .items_center()
                .when_some(selected_entry.as_ref(), |el, e| {
                    el.child(ui_tokens::status_pill(e.ver_badge.clone(), &tokens.info))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .truncate()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child(detail_header_title),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .flex_wrap()
                .items_center()
                .when(external_explore_ready.is_none() && can_safe_pull, |el| {
                    el.child(
                        Button::new("req-hist-safe-pull")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ArrowDownToLine)
                            .label("安全拉取")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.safe_pull_external_spec_repo(cx);
                            })),
                    )
                })
                .when(external_explore_ready.is_none() && compare_default, |el| {
                    el.child(
                        Button::new("req-hist-compare-default")
                            .primary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::GitBranch)
                            .label("查看远端提案")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_external_drift_diff_modal = true;
                                cx.notify();
                            })),
                    )
                })
                .when(
                    external_explore_ready.is_none()
                        && has_active_change
                        && is_drifted
                        && !can_safe_pull
                        && !compare_default,
                    |el| {
                        el.child(
                            Button::new("req-hist-recompute")
                                .primary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Sparkles)
                                .label("增量同步")
                                .disabled(overlay.design_sync_in_progress)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.trigger_incremental_design_recompute(window, cx);
                                })),
                        )
                    },
                )
                .child(
                    Button::new("req-hist-tools")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Ellipsis)
                        .tooltip("变更记录工具")
                        .dropdown_menu(move |mut menu, _, _| {
                            let app = app_weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(if probing { "探测中" } else { "刷新探测" })
                                    .disabled(probing)
                                    .on_click(move |_, _, cx| {
                                        if let Some(app) = app.upgrade() {
                                            app.update(cx, |this, cx| {
                                                this.check_external_proposal_drift(true, cx);
                                            });
                                        }
                                    }),
                            );
                            if has_active_change && is_drifted {
                                let app = app_weak.clone();
                                menu = menu.item(PopupMenuItem::new("确认方案已同步").on_click(
                                    move |_, _, cx| {
                                        if let Some(app) = app.upgrade() {
                                            app.update(cx, |this, cx| {
                                                this.confirm_mark_design_synced(cx);
                                            });
                                        }
                                    },
                                ));
                            }
                            menu
                        }),
                ),
        );

    let mut scroll_col = v_flex()
        .id("req-hist-detail-scroll")
        .size_full()
        .overflow_y_scroll()
        .p_4()
        .gap_3();

    if let (Some(pending), Some(version_state)) = (external_explore_active, external_version_state) {
        scroll_col = scroll_col.child(render_external_explore_card(
            ws_id,
            pending,
            explore_running,
            explore_ready,
            explore_live,
            disk_sha.as_deref(),
            version_state,
            &tokens,
            cx,
        ));
    }

    if let Some(entry) = selected_entry {
        let mut meta_parts = Vec::new();
        if !entry.actor.trim().is_empty() {
            meta_parts.push(entry.actor.clone());
        }
        if let Some(ts) = entry.timestamp {
            meta_parts.push(format_relative_time(ts));
        }
        if entry.only_proposal {
            meta_parts.push("仅变更提案".to_string());
        }

        let mut amend_card = v_flex()
            .p_3()
            .gap_2()
            .rounded(px(ui_tokens::RADIUS_LG))
            .border_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tokens.text_primary)
                            .child("修订说明"),
                    )
                    .when(!meta_parts.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(meta_parts.join(" · ")),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_secondary)
                    .child(entry.reason),
            );

        if !entry.bug_ids.is_empty() {
            let mut bug_row = h_flex().gap_1p5().flex_wrap().items_center().child(
                div()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child("关联缺陷:"),
            );
            for bug_id in entry.bug_ids {
                bug_row = bug_row.child(
                    div()
                        .id(SharedString::from(format!("req-hist-bug-link-{bug_id}")))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.board_selected_bug_id.insert(ws_id, bug_id);
                            this.set_board_sub_view_for(ws_id, BoardSubView::Bugs);
                            cx.notify();
                        }))
                        .child(ui_tokens::status_pill(
                            format!("BUG-{bug_id}"),
                            &tokens.purple,
                        )),
                );
            }
            amend_card = amend_card.child(bug_row);
        }
        scroll_col = scroll_col.child(amend_card);
    }

    scroll_col = scroll_col.child(render_probe_status_card(
        spec_root,
        drift_opt,
        has_default_branch_drift,
        &tokens,
    ));

    scroll_col = scroll_col.child(render_diff_card(
        drift_opt,
        &default_diff,
        default_branch_ref.as_deref(),
        behind_count,
        has_default_branch_drift,
        theme,
        &tokens,
    ));

    let detail_pane = v_flex()
        .size_full()
        .overflow_hidden()
        .child(detail_header)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .child(scroll_col),
        )
        .into_any_element();

    render_dual_pane_workspace(
        list_title,
        None,
        list_body,
        detail_pane,
        theme,
    )
}

fn render_probe_status_card(
    spec_root: Option<&Path>,
    drift_opt: Option<&ExternalProposalDriftState>,
    has_default_branch_drift: bool,
    tokens: &UiTokens,
) -> AnyElement {
    let mut card = v_flex()
        .p_3()
        .gap_2()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(tokens.surface_elevated);

    let checked_hint = drift_opt
        .map(|d| format!("最近探测: {}", format_relative_time(d.checked_at)))
        .unwrap_or_else(|| "尚未探测远端".to_string());

    card = card
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_primary)
                        .child("外部规范仓探测"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child(checked_hint),
                ),
        )
        .when_some(spec_root, |el, sr| {
            el.child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .truncate()
                    .child(sr.display().to_string()),
            )
        });

    let Some(probe) = drift_opt.and_then(|d| d.remote_probe.as_ref()) else {
        return card
            .child(
                div()
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .child("通过「···」中的「刷新探测」可检查远端上游分支与默认分支的需求更新。"),
            )
            .into_any_element();
    };

    if probe.dirty_worktree {
        card = card.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(tokens.danger.bg)
                .border_1()
                .border_color(tokens.danger.border)
                .text_xs()
                .text_color(tokens.danger.fg)
                .child(format!(
                    "本地规范仓存在未提交改动，已禁用自动拉取（上游领先 {} · 默认分支领先 {}）",
                    probe.behind_count, probe.default_branch_behind_count
                )),
        );
    } else if probe.behind_count > 0 {
        card = card.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(tokens.warning.bg)
                .border_1()
                .border_color(tokens.warning.border)
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(format!(
                    "远端上游分支有 {} 个新提交更新了 proposal.md（工作树干净，可安全拉取）",
                    probe.behind_count
                )),
        );
    } else if !has_default_branch_drift && probe.error.as_deref().is_none_or(|e| e.trim().is_empty()) {
        card = card.child(
            div()
                .text_xs()
                .text_color(tokens.success.fg)
                .child(if probe.is_git_repo {
                    "远端规范仓状态正常，工作树与上游一致"
                } else {
                    "当前规范目录非 Git 仓库，仅执行本地基线校验"
                }),
        );
    }

    if has_default_branch_drift && !probe.dirty_worktree {
        let ref_lbl = probe.default_branch_ref.as_deref().unwrap_or("默认分支");
        card = card.child(
            div()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(tokens.info.bg)
                .border_1()
                .border_color(tokens.info.border)
                .text_xs()
                .text_color(tokens.info.fg)
                .child(format!(
                    "远端 {ref_lbl} 有 {} 个提案更新提交，可查看差异后决定是否同步",
                    probe.default_branch_behind_count
                )),
        );
    }

    if !probe.remote_commits.is_empty() {
        let mut commit_list = v_flex().gap_0p5();
        for line in probe.remote_commits.iter().take(6) {
            commit_list = commit_list.child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .truncate()
                    .child(line.clone()),
            );
        }
        card = card.child(commit_list);
    }

    if !probe.default_branch_commits.is_empty() {
        let mut commit_list = v_flex().gap_0p5();
        for line in probe.default_branch_commits.iter().take(6) {
            commit_list = commit_list.child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(tokens.text_secondary)
                    .truncate()
                    .child(line.clone()),
            );
        }
        card = card.child(commit_list);
    }

    if let Some(err) = probe.error.as_deref().filter(|s| !s.trim().is_empty()) {
        card = card.child(
            div()
                .text_xs()
                .text_color(tokens.warning.fg)
                .child(format!("探测提示: {err}")),
        );
    }

    card.into_any_element()
}

fn append_diff_lines(
    mut container: Div,
    prefix: &str,
    header: String,
    diff_text: &str,
    theme: &Theme,
    tokens: &UiTokens,
) -> Div {
    container = container.child(
        div()
            .px_3()
            .py_1p5()
            .border_b_1()
            .border_color(tokens.border_subtle)
            .bg(tokens.surface_elevated)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tokens.text_primary)
            .child(header),
    );

    for (idx, line) in diff_text.lines().enumerate() {
        let (bg, fg, is_bold) = if line.starts_with("@@") {
            (tokens.info.bg, tokens.info.fg, true)
        } else if line.starts_with("+++") || line.starts_with("---") {
            (tokens.surface_elevated, tokens.text_muted, true)
        } else if line.starts_with('+') {
            (tokens.diff_add_bg, tokens.diff_add_fg, false)
        } else if line.starts_with('-') {
            (tokens.diff_del_bg, tokens.diff_del_fg, false)
        } else {
            (theme.transparent, tokens.text_primary, false)
        };

        container = container.child(
            div()
                .id(SharedString::from(format!("{prefix}-{idx}")))
                .w_full()
                .px_3()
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
}

fn render_diff_card(
    drift_opt: Option<&ExternalProposalDriftState>,
    default_diff: &str,
    default_branch_ref: Option<&str>,
    behind_count: usize,
    has_default_branch_drift: bool,
    theme: &Theme,
    tokens: &UiTokens,
) -> AnyElement {
    let local_diff = drift_opt
        .map(|d| d.diff_unified.as_str())
        .unwrap_or_default();
    let has_local_diff = !local_diff.trim().is_empty();
    let has_def_diff = !default_diff.trim().is_empty();

    let mut card = v_flex()
        .rounded(px(ui_tokens::RADIUS_LG))
        .border_1()
        .border_color(tokens.border_default)
        .bg(ui_tokens::surface_main(theme))
        .overflow_hidden();

    let stats_el = drift_opt
        .filter(|d| d.added_lines > 0 || d.removed_lines > 0)
        .map(|d| {
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(tokens.diff_add_fg)
                        .child(format!("+{}", d.added_lines)),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(tokens.diff_del_fg)
                        .child(format!("-{}", d.removed_lines)),
                )
        });

    card = card.child(
        h_flex()
            .px_3()
            .py_2()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(tokens.border_default)
            .bg(tokens.surface_elevated)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tokens.text_primary)
                    .child("行级变更对比"),
            )
            .when_some(stats_el, |el, s| el.child(s)),
    );

    if !has_local_diff && !has_def_diff {
        let msg = if behind_count > 0 {
            "远端存在未拉取新提交，点击「安全拉取」后可查看完整行级 Diff。"
        } else if has_default_branch_drift {
            "远端默认分支存在新提交，暂无文本行级差异。"
        } else {
            "当前本地 proposal.md 与已锁定基线一致，暂无行级差异。"
        };
        return card
            .child(
                div()
                    .p_4()
                    .text_xs()
                    .text_color(tokens.text_muted)
                    .child(msg),
            )
            .into_any_element();
    }

    let mut diff_body = v_flex().w_full();
    if has_local_diff {
        let hdr = drift_opt
            .map(|d| d.diff_source_label.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("{s}差异（相对方案基线）"))
            .unwrap_or_else(|| "本地 proposal.md 与基线差异".to_string());
        diff_body = append_diff_lines(diff_body, "req-diff-local", hdr, local_diff, theme, tokens);
    }
    if has_def_diff {
        let ref_lbl = default_branch_ref.unwrap_or("默认分支");
        diff_body = append_diff_lines(
            diff_body,
            "req-diff-default",
            format!("远端 {ref_lbl} 与本地差异"),
            default_diff,
            theme,
            tokens,
        );
    }

    card.child(diff_body).into_any_element()
}
