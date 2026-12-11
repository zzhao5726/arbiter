use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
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

/// Capture at source; an agent name alone can be reused after a terminal closes.
#[derive(Clone)]
pub(crate) struct TerminalDestination {
    pub workspace_id: WorkspaceId,
    pub agent_name: String,
    pub instance: TerminalInstance,
}

impl From<&ManagedTerminal> for TerminalDestination {
    fn from(term: &ManagedTerminal) -> Self {
        Self {
            workspace_id: term.workspace_id(),
            agent_name: term.agent_name.clone(),
            instance: term.into(),
        }
    }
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
    workspace_id: Option<WorkspaceId>,
    terminal: Option<TerminalDestination>,
    severity: NotificationSeverity,
) -> AppNotification {
    AppNotification {
        id: Uuid::new_v4(),
        kind,
        title: visible_text(&title, 180),
        body: visible_text(&body, 1400),
        workspace_id: terminal.as_ref().map(|t| t.workspace_id).or(workspace_id),
        terminal_instance: terminal.as_ref().map(|t| t.instance),
        gateway_terminal_instance_id: None,
        agent_name: terminal.map(|t| t.agent_name),
        created_at_unix: crate::state::orca_now(),
        read: false,
        severity,
    }
}

fn decision_summary(term: &ManagedTerminal, approval: bool) -> String {
    let snap = term.snapshot_arc();
    let lines: Vec<String> = snap
        .lines
        .iter()
        .rev()
        .take(16)
        .filter_map(|row| {
            let line: String = row
                .spans
                .iter()
                .filter(|s| !s.hidden)
                .map(|s| s.text.as_str())
                .collect();
            let line = line.trim();
            (!line.is_empty()).then(|| visible_text(line, 200))
        })
        .collect();
    lines
        .iter()
        .take(4)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
        .nonempty_or(if approval {
            "终端等待审批"
        } else {
            "终端等待人工输入"
        })
}

trait NonemptyString {
    fn nonempty_or(self, fallback: &str) -> String;
}

impl NonemptyString for String {
    fn nonempty_or(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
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
                    .map(|w| (w.id, w.name.clone()))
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
                    let mut notice = notification(
                        GatewayFailover,
                        "网关节点熔断 / 冷却".into(),
                        format!("{route}\n{reason}"),
                        workspace_id,
                        None,
                        Warning,
                    );
                    notice.gateway_terminal_instance_id = terminal_instance_id;
                    notice.agent_name = agent_name;
                    notice
                }
            });
        }
        for (workspace_id, workspace_name) in workspaces {
            for term in self.hub.workspace_terminals(workspace_id) {
                let key = (workspace_id, term.agent_name.clone());
                let terminal = TerminalDestination::from(term.as_ref());
                if terminal.workspace_id != workspace_id {
                    continue;
                }
                for event in term.take_pending_notifications() {
                    use NotificationSeverity::Info;
                    notices.push(match event {
                        TerminalNotification::Bell => notification(
                            NotificationKind::TerminalBell,
                            format!("@{} 终端响铃", terminal.agent_name),
                            String::new(),
                            None,
                            Some(terminal.clone()),
                            Info,
                        ),
                        TerminalNotification::Osc { title, body, .. } => notification(
                            NotificationKind::TerminalOscNotify,
                            title.unwrap_or_else(|| "终端通知".into()),
                            body,
                            None,
                            Some(terminal.clone()),
                            Info,
                        ),
                        TerminalNotification::Trigger { title, body } => notification(
                            NotificationKind::TerminalOscNotify,
                            title,
                            body,
                            None,
                            Some(terminal.clone()),
                            Info,
                        ),
                    });
                }
                let curr = TerminalObservation {
                    instance: terminal.instance,
                    state: term.agent_state(),
                    alive: term.is_alive(),
                    stop: term.provider_id != "shell" && term.is_in_stop_idle_grace(),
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
                            _ => decision_summary(&term, approval),
                        };
                        if approval && previous.is_none() {
                            notices.push(notification(
                                NotificationKind::ApprovalRequired,
                                format!("@{} 等待审批", term.agent_name),
                                summary_line.clone(),
                                None,
                                Some(terminal.clone()),
                                NotificationSeverity::Warning,
                            ));
                        }
                        queue.push(DecisionQueueItem {
                            workspace_id,
                            workspace_name: workspace_name.clone(),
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
                    if curr.state == AgentState::Idle
                        && term.provider_id != "shell"
                        && old.is_some_and(|p| {
                            (curr.stop && !p.stop)
                                || matches!(p.state, AgentState::Busy | AgentState::WaitingApproval)
                        })
                    {
                        if curr.stop && old.is_some_and(|p| !p.stop) {
                            self.distill_completed(&term, cx);
                        }
                        notices.push(notification(
                            NotificationKind::AgentCompleted,
                            format!(
                                "@{} {}",
                                term.agent_name,
                                if curr.stop {
                                    "已完成响应"
                                } else {
                                    "已恢复空闲"
                                }
                            ),
                            workspace_name.clone(),
                            None,
                            Some(terminal),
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
                            format!("@{} 终端退出", term.agent_name),
                            body,
                            None,
                            Some(terminal),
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
                &a.workspace_name,
                &a.agent_name,
                a.workspace_id,
            )
                .cmp(&(
                    b.priority,
                    b.waiting_since_unix,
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
        let mut fresh = Vec::new();
        for n in notices {
            if n.kind == NotificationKind::ProcessExited
                && n.terminal_instance.is_some()
                && let Some(existing) = self.orca.notifications.iter_mut().find(|p| {
                    p.kind == n.kind
                        && p.workspace_id == n.workspace_id
                        && p.agent_name == n.agent_name
                        && p.terminal_instance == n.terminal_instance
                })
            {
                if n.severity == NotificationSeverity::Error && existing.severity != n.severity {
                    existing.title = n.title.clone();
                    existing.body = n.body.clone();
                    existing.severity = n.severity;
                    existing.read = false;
                } else {
                    continue;
                }
            } else {
                self.orca.notifications.push_front(n.clone());
            }
            fresh.push(n);
        }
        if fresh.is_empty() {
            return;
        }
        self.orca.notifications.truncate(200);
        if self.app_prefs.notification_popup
            && self.status_banner.is_none()
            && let Some(n) = fresh.last()
        {
            self.set_notice(
                n.severity == NotificationSeverity::Error,
                n.title.clone(),
                cx,
            );
        }
        #[cfg(target_os = "macos")]
        {
            let native = self.app_prefs.system_notifications;
            let sound = self.app_prefs.notification_sound
                && self
                    .orca
                    .last_sound
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if sound {
                self.orca.last_sound = Some(Instant::now());
            }
            if native || sound {
                cx.background_executor().spawn(async move {
                    if sound {
                        let _ = std::process::Command::new("/usr/bin/afplay")
                            .arg("/System/Library/Sounds/Glass.aiff").output();
                    }
                    if native && let Some(n) = fresh.last() {
                        let title = if fresh.len() == 1 { n.title.clone() } else { format!("{}（另 {} 条通知）", n.title, fresh.len() - 1) };
                        // Pass payload as argv, not interpolated AppleScript source.
                        let _ = std::process::Command::new("/usr/bin/osascript")
                            .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", "--", &title, &n.body]).output();
                    }
                }).detach();
            }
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
                        .child(div().text_sm().child(format!(
                            "{} · @{} · {}",
                            item.workspace_name, item.agent_name, item.provider_id
                        )))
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
                let origin = n
                    .workspace_id
                    .and_then(|id| app.workspace_by_id(id))
                    .map(|ws| ws.name);
                rows =
                    rows.child(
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
                                if let Some(n) =
                                    app.orca.notifications.iter_mut().find(|n| n.id == id)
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
                            .child(div().text_sm().child(format!(
                                "{}{}",
                                if n.read { "" } else { "● " },
                                n.title
                            )))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "{}{}{} 秒前",
                                    origin.map(|w| format!("{w} · ")).unwrap_or_default(),
                                    n.agent_name
                                        .as_ref()
                                        .map(|a| format!("@{a} · "))
                                        .unwrap_or_default(),
                                    crate::state::orca_now().saturating_sub(n.created_at_unix)
                                ),
                            ))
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
