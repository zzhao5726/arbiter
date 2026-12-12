use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use arbiter_swarm::{
    AgentState, SwarmTaskStatus,
    terminal::{ManagedTerminal, TerminalNotification},
};
use arbiter_workspace::WorkspaceId;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::*;
use uuid::Uuid;

use crate::state::{
    AppNotification, ArbiterApp, DecisionQueueItem, InlineReviewDraft, NotificationKind,
    NotificationSeverity,
};
use crate::ui_tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TerminalInstance {
    host_id: Option<Uuid>,
    spawned_unix: u64,
    pid: Option<u32>,
}

impl From<&ManagedTerminal> for TerminalInstance {
    fn from(term: &ManagedTerminal) -> Self {
        Self {
            host_id: term.host_terminal_id(),
            spawned_unix: term.spawned_unix,
            pid: term.child_pid(),
        }
    }
}

struct NotificationWorkspace {
    id: WorkspaceId,
    project_name: Option<String>,
    workspace_name: String,
}

/// Wave 2 PTY producer and Wave 4 Inspector subscriber feed this bounded App inbox.
/// Producers should coalesce bursts and use `try_send` (never block the PTY reader).
pub(crate) enum OrcaSourceEvent {
    GatewayFailover {
        workspace_id: Option<WorkspaceId>,
        terminal_instance_id: Option<Uuid>,
        agent_name: Option<String>,
        route: String,
        reason: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrcaOverlay {
    Decisions,
    Notifications,
    Review,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DiffReviewOrigin {
    pub old_side: bool,
    pub commit: Option<String>,
}

#[derive(Clone, Copy)]
struct TerminalObservation {
    instance: TerminalInstance,
    state: AgentState,
    alive: bool,
    stop: bool,
    silent_idle: bool,
    revision: u64,
}

pub(crate) struct ReviewPool {
    pub workspace: WorkspaceId,
    pub drafts: Vec<InlineReviewDraft>,
    pub editing: Option<InlineReviewDraft>,
    pub input: Entity<InputState>,
    pub target: Option<String>,
    /// 已移交但清理写盘失败时，先重试持久化，不重复投递。
    pub cleanup_pending: bool,
}

pub(crate) struct OrcaState {
    pub overlay: Option<OrcaOverlay>,
    pub decisions: Vec<DecisionQueueItem>,
    pub notifications: VecDeque<AppNotification>,
    pub review: Option<ReviewPool>,
    pub parked_reviews: HashMap<WorkspaceId, ReviewPool>,
    observations: HashMap<(WorkspaceId, String), TerminalObservation>,
    source_tx: SyncSender<OrcaSourceEvent>,
    source_rx: Receiver<OrcaSourceEvent>,
    #[cfg(target_os = "macos")]
    last_sound: Option<Instant>,
}

impl Default for OrcaState {
    fn default() -> Self {
        let (source_tx, source_rx) = sync_channel(256);
        Self {
            overlay: None,
            decisions: Vec::new(),
            notifications: VecDeque::new(),
            review: None,
            parked_reviews: HashMap::new(),
            observations: HashMap::new(),
            source_tx,
            source_rx,
            #[cfg(target_os = "macos")]
            last_sound: None,
        }
    }
}

impl OrcaState {
    pub fn close_overlay(&mut self) {
        // 保存的条目在磁盘上，当前未确认的编辑留到再次打开。
        self.overlay = None;
    }

    pub fn close_review(&mut self) {
        if self.overlay == Some(OrcaOverlay::Review) {
            self.overlay = None;
        }
    }
}

fn visible_text(text: &str, limit: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(limit)
        .collect()
}

fn notification(
    kind: NotificationKind,
    title: String,
    body: String,
    workspace: Option<&NotificationWorkspace>,
    terminal: Option<&ManagedTerminal>,
    severity: NotificationSeverity,
) -> AppNotification {
    AppNotification {
        id: Uuid::new_v4(),
        kind,
        title: visible_text(&title, 180),
        body: visible_text(&body, 1400),
        workspace_id: workspace.map(|w| w.id),
        project_name: workspace.and_then(|w| w.project_name.clone()),
        workspace_name: workspace.map(|w| w.workspace_name.clone()),
        session_title: terminal.and_then(ManagedTerminal::resolved_session_title),
        terminal_instance: terminal.map(TerminalInstance::from),
        gateway_terminal_instance_id: None,
        agent_name: terminal.map(|t| t.agent_name.clone()),
        created_at_unix: crate::state::orca_now(),
        read: false,
        severity,
    }
}

fn terminal_excerpt(term: &ManagedTerminal, fallback: &str) -> String {
    let mut lines: Vec<String> = term
        .recent_output_lines(16)
        .into_iter()
        .filter_map(|row| {
            let text = visible_text(row.trim(), 200);
            let line = text.trim();
            let separator = line.chars().all(|ch| {
                ch.is_whitespace() || matches!(ch, '-' | '=' | '_' | '~' | '\u{2500}'..='\u{259f}')
            });
            let prompt = matches!(line, "$" | "#" | "%" | ">" | "❯" | "›" | "➜" | "❯❯❯")
                || (!line.contains(char::is_whitespace)
                    && line.ends_with(['$', '#', '%'])
                    && (line.contains('@') || line.contains('/') || line.starts_with('~')));
            // 终端底部 TUI 快捷键提示行不是任务输出
            let lower = line.to_lowercase();
            let hint = ["ctrl+", "shift+tab", "? for help", "esc to ", "tab to "]
                .iter()
                .any(|noise| lower.contains(noise));
            (!separator && !prompt && !hint).then_some(text)
        })
        .take(4)
        .collect();
    if lines.is_empty() {
        return fallback.to_owned();
    }
    lines.reverse();
    lines.join("\n")
}

impl ArbiterApp {
    /// Clone into a PTY callback or Inspector subscription. Events are drained
    /// on the App entity by the existing background UI refresh, including on global canvases.
    pub(crate) fn orca_event_sender(&self) -> SyncSender<OrcaSourceEvent> {
        self.orca.source_tx.clone()
    }

    pub(crate) fn refresh_orca(&mut self, cx: &mut Context<Self>) {
        let workspaces: Vec<_> = self
            .store
            .lock()
            .map(|s| {
                s.registry
                    .workspaces
                    .iter()
                    .map(|w| NotificationWorkspace {
                        id: w.id,
                        project_name: s
                            .registry
                            .projects
                            .iter()
                            .find(|p| p.id == w.project_id)
                            .map(|p| p.name.clone()),
                        workspace_name: w.name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut prev = std::mem::take(&mut self.orca.observations);
        let mut queue = Vec::new();
        let mut notices = Vec::new();
        for event in self.orca.source_rx.try_iter().take(256) {
            use NotificationKind::*;
            use NotificationSeverity::*;
            notices.push(match event {
                OrcaSourceEvent::GatewayFailover {
                    workspace_id,
                    terminal_instance_id,
                    agent_name,
                    route,
                    reason,
                } => {
                    let workspace = workspaces.iter().find(|w| Some(w.id) == workspace_id);
                    let terminal = workspace_id.zip(terminal_instance_id).and_then(|(ws, id)| {
                        self.hub
                            .workspace_terminals(ws)
                            .into_iter()
                            .find(|term| term.terminal_instance_id() == id)
                    });
                    let mut notice = notification(
                        GatewayFailover,
                        "网关节点熔断 / 冷却".into(),
                        format!("{route}\n{reason}"),
                        workspace,
                        terminal.as_deref(),
                        Warning,
                    );
                    notice.workspace_id = workspace_id;
                    notice.gateway_terminal_instance_id = terminal_instance_id;
                    notice.agent_name = notice.agent_name.or(agent_name);
                    notice
                }
            });
        }
        for workspace in &workspaces {
            let workspace_id = workspace.id;
            for term in self.hub.workspace_terminals(workspace_id) {
                let key = (workspace_id, term.agent_name.clone());
                if term.workspace_id() != workspace_id {
                    continue;
                }
                for event in term.take_pending_notifications() {
                    let (kind, title, body) = match event {
                        TerminalNotification::Bell => (
                            NotificationKind::TerminalBell,
                            "终端响铃".into(),
                            "终端触发 BEL 响铃".into(),
                        ),
                        TerminalNotification::Osc { code, title, body } => (
                            NotificationKind::TerminalOscNotify,
                            title
                                .filter(|t| !t.trim().is_empty())
                                .unwrap_or_else(|| "终端通知".into()),
                            if body.trim().is_empty() {
                                format!("终端发出 OSC {code} 通知")
                            } else {
                                body
                            },
                        ),
                        TerminalNotification::Trigger { title, body } => {
                            (NotificationKind::TerminalOscNotify, title, body)
                        }
                    };
                    notices.push(notification(
                        kind,
                        title,
                        body,
                        Some(workspace),
                        Some(&term),
                        NotificationSeverity::Info,
                    ));
                }
                let curr = TerminalObservation {
                    instance: TerminalInstance::from(term.as_ref()),
                    state: term.agent_state(),
                    alive: term.is_alive(),
                    stop: term.provider_id != "shell" && term.is_in_stop_idle_grace(),
                    silent_idle: term.is_last_idle_silent(),
                    revision: term.revision(),
                };
                let old = prev.remove(&key).filter(|p| p.instance == curr.instance);
                self.orca.observations.insert(key, curr);
                if curr.alive && curr.state != AgentState::Exited {
                    let approval = curr.state == AgentState::WaitingApproval;
                    let priority = if approval {
                        1
                    } else if term.is_waiting_cooldown() {
                        2
                    } else {
                        0
                    };
                    if priority != 0 {
                        let previous = self.orca.decisions.iter().find(|item| {
                            item.workspace_id == workspace_id
                                && item.agent_name == term.agent_name
                                && item.terminal_instance == Some(curr.instance)
                                && item.priority == priority
                        });
                        let summary_line = match previous {
                            Some(p) if old.is_some_and(|old| old.revision == curr.revision) => {
                                p.summary_line.clone()
                            }
                            _ => terminal_excerpt(
                                &term,
                                if approval {
                                    "终端等待审批"
                                } else {
                                    "终端等待人工输入"
                                },
                            ),
                        };
                        if approval && previous.is_none() {
                            notices.push(notification(
                                NotificationKind::ApprovalRequired,
                                "等待审批".into(),
                                summary_line.clone(),
                                Some(workspace),
                                Some(&term),
                                NotificationSeverity::Warning,
                            ));
                        }
                        queue.push(DecisionQueueItem {
                            workspace_id,
                            project_name: workspace.project_name.clone(),
                            workspace_name: workspace.workspace_name.clone(),
                            session_title: term.resolved_session_title(),
                            agent_name: term.agent_name.clone(),
                            provider_id: term.provider_id.clone(),
                            state: curr.state,
                            summary_line,
                            waiting_since_unix: previous
                                .map_or_else(crate::state::orca_now, |p| p.waiting_since_unix),
                            priority,
                            terminal_instance: Some(curr.instance),
                        });
                    }
                    // 冷启动/信任确认后的静音就绪不算任务完成
                    if curr.state == AgentState::Idle
                        && !curr.silent_idle
                        && term.provider_id != "shell"
                        && old.is_some_and(|p| {
                            (curr.stop && !p.stop)
                                || matches!(p.state, AgentState::Busy | AgentState::WaitingApproval)
                        })
                    {
                        if curr.stop && old.is_some_and(|p| !p.stop) {
                            self.distill_completed(&term, cx);
                        }
                        let status = if curr.stop {
                            "任务已完成响应"
                        } else {
                            "终端已恢复空闲"
                        };
                        // 无 Stop Hook 精确摘要时不展示原始输出切片，统一为可读文案
                        let body = if curr.stop {
                            terminal_excerpt(&term, status)
                        } else {
                            "任务已处理完毕，终端已恢复空闲，可点击查看结果".into()
                        };
                        notices.push(notification(
                            NotificationKind::AgentCompleted,
                            status.into(),
                            body,
                            Some(workspace),
                            Some(&term),
                            NotificationSeverity::Info,
                        ));
                    }
                } else if old.is_some_and(|p| p.alive && p.state != AgentState::Exited) {
                    let code = term.exit_code();
                    if code != Some(0) {
                        let body = code.map_or_else(
                            || "PTY 已关闭，未收到退出码".into(),
                            |code| format!("退出码 {code}"),
                        );
                        notices.push(notification(
                            NotificationKind::ProcessExited,
                            "终端异常退出".into(),
                            body,
                            Some(workspace),
                            Some(&term),
                            NotificationSeverity::Error,
                        ));
                    }
                }
            }
        }
        queue.sort_by(|a, b| {
            (
                a.priority,
                a.waiting_since_unix,
                &a.project_name,
                &a.workspace_name,
                &a.agent_name,
                a.workspace_id,
            )
                .cmp(&(
                    b.priority,
                    b.waiting_since_unix,
                    &b.project_name,
                    &b.workspace_name,
                    &b.agent_name,
                    b.workspace_id,
                ))
        });
        if queue != self.orca.decisions {
            self.orca.decisions = queue;
            cx.notify();
        }
        self.archive_orca_notifications(notices, cx);
    }

    fn archive_orca_notifications(
        &mut self,
        notices: Vec<AppNotification>,
        cx: &mut Context<Self>,
    ) {
        if notices.is_empty() {
            return;
        }
        let focused = self
            .active_workspace_id
            .filter(|_| self.active_global_view.is_none())
            .and_then(|ws| {
                let visible = self.active_ws_visible_terminal_names(ws);
                self.hub
                    .workspace_terminals(ws)
                    .into_iter()
                    .find(|term| visible.contains(&term.agent_name) && term.is_focused())
                    .map(|term| (ws, TerminalInstance::from(term.as_ref())))
            });
        let mut latest_popup = None;
        for mut n in notices {
            let prior = if n.terminal_instance.is_some()
                && matches!(
                    n.kind,
                    NotificationKind::AgentCompleted | NotificationKind::ProcessExited
                ) {
                self.orca.notifications.iter().position(|p| {
                    p.kind == n.kind
                        && p.workspace_id == n.workspace_id
                        && p.agent_name == n.agent_name
                        && p.terminal_instance == n.terminal_instance
                })
            } else {
                None
            };
            let mut announce = true;
            if let Some(index) = prior {
                let existing = &self.orca.notifications[index];
                match n.kind {
                    NotificationKind::AgentCompleted if !existing.read => announce = false,
                    NotificationKind::ProcessExited if existing.severity == n.severity => continue,
                    _ => {}
                }
                if !announce || n.kind == NotificationKind::ProcessExited {
                    n.id = existing.id;
                    self.orca.notifications.remove(index);
                }
            }
            let target_focused =
                focused.is_some() && focused == n.workspace_id.zip(n.terminal_instance);
            if announce && !target_focused {
                let title = n.agent_name.as_ref().map_or_else(
                    || n.title.clone(),
                    |agent| format!("@{agent} · {}", n.title),
                );
                latest_popup = Some((n.severity == NotificationSeverity::Error, title));
            }
            self.orca.notifications.push_front(n);
        }
        self.orca.notifications.truncate(200);
        #[cfg(target_os = "macos")]
        if latest_popup.is_some()
            && self.app_prefs.notification_sound
            && self
                .orca
                .last_sound
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.orca.last_sound = Some(Instant::now());
            cx.background_executor()
                .spawn(async {
                    let _ = std::process::Command::new("/usr/bin/afplay")
                        .arg("/System/Library/Sounds/Glass.aiff")
                        .output();
                })
                .detach();
        }
        if self.app_prefs.notification_popup
            && self.status_banner.is_none()
            && let Some((is_error, title)) = latest_popup
        {
            self.set_notice(is_error, title, cx);
        }
        cx.notify();
    }

    fn locate_orca_destination(
        &mut self,
        workspace_id: Option<WorkspaceId>,
        agent: Option<&str>,
        instance: Option<TerminalInstance>,
        gateway_instance_id: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ws) = workspace_id.and_then(|id| self.workspace_by_id(id)) else {
            if workspace_id.is_some() {
                self.set_notice(true, "原工作区已不存在", cx);
            }
            return;
        };
        let terminal = self.hub.workspace_terminals(ws.id).into_iter().find(|t| {
            if let Some(id) = gateway_instance_id {
                t.terminal_instance_id() == id
            } else {
                agent == Some(t.agent_name.as_str())
                    && instance.is_none_or(|i| i == TerminalInstance::from(t.as_ref()))
            }
        });
        if let Some(terminal) = terminal {
            self.close_all_modals();
            self.show_global_search = false;
            self.focus_workspace_terminal(ws.id, &terminal.agent_name, window, cx);
            return;
        }
        self.close_all_modals();
        self.show_global_search = false;
        if self.active_workspace_id != Some(ws.id) || self.active_global_view.is_some() {
            self.select_workspace(ws.project_id, ws.id, cx);
        }
        self.pending_ws_terminal_focus = None;
        if agent.is_some() || gateway_instance_id.is_some() {
            self.set_notice(true, "已定位原工作区；原终端不再可用", cx);
        }
    }
}

pub(crate) fn render_header(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> impl IntoElement {
    let unread = app.orca.notifications.iter().filter(|n| !n.read).count();
    let item = |id, icon, tip, count, overlay, cx: &mut Context<ArbiterApp>| {
        let mut button = Button::new(id)
            .ghost()
            .with_size(Size::XSmall)
            .icon(icon)
            .tooltip(tip);
        if count > 0 {
            button = button.secondary().label(format!("{count}"));
        }
        button.on_click(cx.listener(move |this, _, _, cx| {
            let open = this.orca.overlay != Some(overlay);
            this.close_all_modals();
            this.show_global_search = false;
            this.orca.overlay = open.then_some(overlay);
            cx.notify();
        }))
    };
    h_flex()
        .gap_1()
        .items_center()
        .child(item(
            "orca-decisions",
            LucideIcon::ListChecks,
            "全局决策队列",
            app.orca.decisions.len(),
            OrcaOverlay::Decisions,
            cx,
        ))
        .child(item(
            "orca-notifications",
            LucideIcon::Bell,
            "全局通知",
            unread,
            OrcaOverlay::Notifications,
            cx,
        ))
}

fn notification_origin(
    project: Option<&str>,
    workspace: Option<&str>,
    agent: Option<&str>,
) -> String {
    let mut label = match (project, workspace) {
        (Some(project), Some(workspace)) => format!("{project} / {workspace}"),
        (Some(name), None) | (None, Some(name)) => name.to_owned(),
        (None, None) => String::new(),
    };
    if let Some(agent) = agent {
        if !label.is_empty() {
            label.push_str(" · ");
        }
        label.push('@');
        label.push_str(agent);
    }
    label
}

pub(crate) fn render_overlay(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let overlay = app.orca.overlay?;
    let title = match overlay {
        OrcaOverlay::Decisions => "全局决策队列",
        OrcaOverlay::Notifications => "全局通知",
        OrcaOverlay::Review => "工作区评审草稿池",
    };
    let mut rows = v_flex()
        .id("orca-drawer-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .px_3()
        .pb_3()
        .gap_2();
    match overlay {
        OrcaOverlay::Decisions => {
            if app.orca.decisions.is_empty() {
                rows = rows.child(div().text_sm().child("没有等待审批或人工输入的会话"));
            }
            for item in &app.orca.decisions {
                let (ws, agent, instance) = (
                    item.workspace_id,
                    item.agent_name.clone(),
                    item.terminal_instance,
                );
                let origin = notification_origin(
                    item.project_name.as_deref(),
                    Some(&item.workspace_name),
                    Some(&item.agent_name),
                );
                rows = rows.child(
                    v_flex()
                        .id(SharedString::from(format!("{ws}:{agent}")))
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.accent))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            app.locate_orca_destination(
                                Some(ws),
                                Some(&agent),
                                instance,
                                None,
                                window,
                                cx,
                            )
                        }))
                        .child(
                            div()
                                .text_sm()
                                .child(format!("{origin} · {}", item.provider_id)),
                        )
                        .children(item.session_title.as_ref().map(|title| {
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(title.clone())
                        }))
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui_tokens::semantic_warning(theme))
                                .child(format!(
                                    "{} · 等待 {} 秒",
                                    if item.priority == 1 {
                                        "待审批"
                                    } else {
                                        "待人工输入"
                                    },
                                    crate::state::orca_now()
                                        .saturating_sub(item.waiting_since_unix)
                                )),
                        )
                        .child(div().text_xs().child(item.summary_line.clone())),
                );
            }
        }
        OrcaOverlay::Notifications => {
            if app.orca.notifications.is_empty() {
                rows = rows.child(div().text_sm().child("暂无通知"));
            }
            for n in &app.orca.notifications {
                let id = n.id;
                let origin = notification_origin(
                    n.project_name.as_deref(),
                    n.workspace_name.as_deref(),
                    n.agent_name.as_deref(),
                );
                let elapsed = crate::state::orca_now().saturating_sub(n.created_at_unix);
                rows = rows.child(
                    v_flex()
                        .id(SharedString::from(id.to_string()))
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|el| el.bg(theme.accent))
                        .on_click(cx.listener(move |app, _, window, cx| {
                            if let Some(n) = app.orca.notifications.iter_mut().find(|n| n.id == id)
                            {
                                n.read = true;
                                let (ws, instance, gateway_instance) = (
                                    n.workspace_id,
                                    n.terminal_instance,
                                    n.gateway_terminal_instance_id,
                                );
                                let agent = n
                                    .agent_name
                                    .clone()
                                    .filter(|_| n.kind != NotificationKind::GatewayFailover);
                                app.locate_orca_destination(
                                    ws,
                                    agent.as_deref(),
                                    instance,
                                    gateway_instance,
                                    window,
                                    cx,
                                );
                                cx.notify();
                            }
                        }))
                        .child(
                            h_flex()
                                .justify_between()
                                .items_start()
                                .child(div().text_sm().child(format!(
                                    "{}{}",
                                    if n.read { "" } else { "● " },
                                    n.title
                                )))
                                .child(
                                    Button::new(SharedString::from(format!("orca-del-{id}")))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::X)
                                        .tooltip("删除")
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            // 阻止冒泡，避免触发卡片跳转终端；未读徽标由 render_header 实时重算
                                            cx.stop_propagation();
                                            app.orca.notifications.retain(|n| n.id != id);
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(div().text_xs().text_color(theme.muted_foreground).child(
                            if origin.is_empty() {
                                format!("{elapsed} 秒前")
                            } else {
                                format!("{origin} · {elapsed} 秒前")
                            },
                        ))
                        .children(n.session_title.as_ref().map(|title| {
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(title.clone())
                        }))
                        .child(div().text_xs().child(n.body.clone())),
                );
            }
        }
        OrcaOverlay::Review => rows = rows.child(render_review(app, theme, cx)?),
    }

    Some(
        deferred(
            div()
                .absolute()
                .top(px(ui_tokens::TITLE_BAR_H))
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .justify_end()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|app, _, _, cx| {
                        app.orca.close_overlay();
                        cx.notify();
                    }),
                )
                .child(
                    v_flex()
                        .w(px(470.))
                        .max_w_full()
                        .h_full()
                        .min_h(px(0.))
                        .occlude()
                        .bg(theme.sidebar)
                        .border_l_1()
                        .border_color(theme.border)
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .px_3()
                                .py_2()
                                .gap_2()
                                .justify_between()
                                .child(div().text_sm().child(title))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .children((overlay == OrcaOverlay::Notifications
                                            && !app.orca.notifications.is_empty())
                                        .then(|| {
                                            Button::new("orca-clear-all")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .label("清空")
                                                .on_click(cx.listener(|app, _, _, cx| {
                                                    app.orca.notifications.clear();
                                                    cx.notify();
                                                }))
                                        }))
                                        .children((overlay == OrcaOverlay::Notifications).then(
                                            || {
                                                Button::new("orca-read-all")
                                                    .ghost()
                                                    .with_size(Size::XSmall)
                                                    .label("全部已读")
                                                    .on_click(cx.listener(|app, _, _, cx| {
                                                        for n in &mut app.orca.notifications {
                                                            n.read = true;
                                                        }
                                                        cx.notify();
                                                    }))
                                            },
                                        ))
                                        .child(
                                            Button::new("orca-drawer-close")
                                                .ghost()
                                                .with_size(Size::XSmall)
                                                .icon(LucideIcon::X)
                                                .tooltip("关闭")
                                                .on_click(cx.listener(|app, _, _, cx| {
                                                    app.orca.close_overlay();
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(rows),
                ),
        )
        .with_priority(8)
        .into_any_element(),
    )
}

pub(crate) fn draft_location(d: &InlineReviewDraft) -> String {
    let lines = if d.start_line == d.end_line {
        format!("L{}", d.start_line)
    } else {
        format!("L{}–L{}", d.start_line, d.end_line)
    };
    let suffix = d.diff_origin.as_ref().map_or(String::new(), |origin| {
        format!(
            " · Diff {}{}",
            if origin.old_side { "旧侧" } else { "新侧" },
            origin
                .commit
                .as_ref()
                .map(|c| format!(" @{c}"))
                .unwrap_or_default()
        )
    });
    format!("{}/{}:{lines}{suffix}", d.repo, d.rel_path)
}

fn render_review(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    let pool = app
        .orca
        .review
        .as_ref()
        .filter(|pool| app.active_workspace_id == Some(pool.workspace))?;
    let mut body = v_flex().gap_2();
    if pool.drafts.is_empty() && pool.editing.is_none() {
        body = body.child(
            div()
                .text_sm()
                .child("暂无草稿；从 Diff 或代码编辑器行号添加批注。"),
        );
    }
    if let Some(draft) = &pool.editing {
        body = body.child(
            v_flex()
                .gap_2()
                .p_2()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .child(div().text_sm().child(draft_location(draft)))
                .child(
                    div()
                        .max_h(px(108.))
                        .id("orca-review-snippet")
                        .overflow_y_scroll()
                        .text_xs()
                        .font_family("Menlo")
                        .child(draft.snippet.clone()),
                )
                .child(Input::new(&pool.input))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("orca-review-save")
                                .primary()
                                .with_size(Size::Small)
                                .label("保存草稿")
                                .on_click(cx.listener(|app, _, _, cx| app.save_inline_review(cx))),
                        )
                        .child(
                            Button::new("orca-review-cancel")
                                .ghost()
                                .with_size(Size::Small)
                                .label("取消编辑")
                                .on_click(cx.listener(|app, _, _, cx| {
                                    if let Some(pool) = &mut app.orca.review {
                                        pool.editing = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }
    for draft in &pool.drafts {
        let id = draft.id;
        body = body.child(
            v_flex()
                .id(SharedString::from(id.to_string()))
                .gap_1()
                .p_2()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .child(div().text_sm().child(draft_location(draft)))
                .child(div().text_xs().child(draft.comment.clone()))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("orca-review-edit")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("查看 / 编辑")
                                .on_click(cx.listener(move |app, _, window, cx| {
                                    app.edit_inline_review(id, window, cx)
                                })),
                        )
                        .child(
                            Button::new("orca-review-delete")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("删除")
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.delete_inline_review(id, cx)
                                })),
                        ),
                ),
        );
    }
    if pool.cleanup_pending {
        body = body.child(
            Button::new("orca-review-cleanup")
                .secondary()
                .label("重试保存已发送状态")
                .on_click(cx.listener(|app, _, _, cx| app.retry_inline_review_cleanup(cx))),
        );
    } else if !pool.drafts.is_empty() {
        let weak = cx.weak_entity();
        let weak_task = weak.clone();
        let selected = pool.target.clone();
        let label = selected
            .as_ref()
            .map_or("选择目标 Agent".into(), |name| format!("@{name}"));
        let ws_id = pool.workspace;
        let task = app.inline_review_task(ws_id).map(str::to_owned);
        let has_task = task.is_some();
        let terms = app.hub.workspace_terminals(ws_id);
        let tasks: Vec<_> = app
            .active_flow_tasks(ws_id)
            .into_iter()
            .filter(|t| t.status == SwarmTaskStatus::Review)
            .collect();
        let task_label = task.as_ref().map_or("仅回流 Agent".into(), |k| {
            format!("打回 #{k} · 看板返工路由")
        });
        body = body.child(
            v_flex()
                .gap_2()
                .child(
                    Button::new("orca-review-task")
                        .secondary()
                        .label(task_label)
                        .dropdown_menu(move |mut menu, _, _| {
                            for (label, key) in std::iter::once(("仅回流 Agent".to_string(), None))
                                .chain(tasks.iter().map(|t| {
                                    (
                                        format!("打回 #{} · {}", t.key, t.title),
                                        Some(t.key.clone()),
                                    )
                                }))
                            {
                                let weak = weak_task.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(label).checked(task == key).on_click(
                                        move |_, _, cx| {
                                            if let Some(entity) = weak.upgrade() {
                                                entity.update(cx, |app, cx| {
                                                    app.set_inline_review_task(
                                                        ws_id,
                                                        key.clone(),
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
                .children((!has_task).then(|| {
                    Button::new("orca-review-target")
                        .secondary()
                        .label(label)
                        .dropdown_menu(move |mut menu, _, _| {
                            for t in terms
                                .iter()
                                .filter(|t| t.is_alive() && t.provider_id != "shell")
                            {
                                let weak = weak.clone();
                                let name = t.agent_name.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("@{name}"))
                                        .checked(selected.as_ref() == Some(&name))
                                        .on_click(move |_, _, cx| {
                                            if let Some(entity) = weak.upgrade() {
                                                entity.update(cx, |app, cx| {
                                                    if let Some(pool) = &mut app.orca.review
                                                        && pool.workspace == ws_id
                                                    {
                                                        pool.target = Some(name.clone());
                                                        cx.notify();
                                                    }
                                                });
                                            }
                                        }),
                                );
                            }
                            menu
                        })
                }))
                .child(
                    Button::new("orca-review-send")
                        .primary()
                        .label(if has_task {
                            "批量批注并打回"
                        } else {
                            "一键回流 Agent"
                        })
                        .on_click(cx.listener(|app, _, _, cx| app.send_inline_reviews(cx))),
                ),
        );
    }
    Some(body.into_any_element())
}
