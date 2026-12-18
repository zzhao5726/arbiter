use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};

use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arbiter_plugin::contains_cjk;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, GridCell, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Flags, LineLength};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{
    ClipboardType, Config as TermConfig, Osc52, TermMode, point_to_viewport,
};
use alacritty_terminal::vte::ansi::{
    self, Attr, CharsetIndex, ClearMode, Color, CursorShape, CursorStyle, Handler, Hyperlink,
    KeyboardModes, KeyboardModesApplyBehavior, LineClearMode, Mode, NamedColor, NamedPrivateMode,
    PrivateMode, Rgb, StandardCharset, TabulationClearMode,
};

pub const DEFAULT_SCROLLBACK_LINES: usize = 5_000;
pub const BACKGROUND_SCROLLBACK_LINES: usize = 500;
pub const BACKGROUND_TRIM_GRACE_SECS: u64 = 120;
const OSC52_MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyLineJoinMode {
    Raw,
    Smart,
}

pub(crate) enum InboxWriteStatus {
    Deferred,
    Confirmed,
    SentWithoutAck,
    SubmissionUncertain(Option<anyhow::Error>),
}

/// 程序化 PTY 投递策略：区分「仅空闲」「运行中已就绪自动直投」「人工强制旁路」
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteDeliveryPolicy {
    /// 仅允许 `Idle` 终端接收，且受 10s 聚焦输入冷却等全部安全护栏约束。
    IdleOnly,
    /// 允许 `Idle` 或「运行中已就绪（非备用屏、已开启括号粘贴、非 shell）」的 `Busy` 终端自动直投，
    /// 仍受 10s 聚焦输入冷却与全部安全护栏约束。
    AllowBusyRespectCooldown,
    /// 人工显式放行：仅跳过 `Busy` 与 10s 聚焦输入冷却限制，
    /// 仍受审批/Starting/未确认就绪/草稿脏锁/写入中互斥/已退出等安全护栏约束。
    ForcedBypassCooldown,
}

enum PendingInboxPaste {
    AwaitingEnter(u64),
    UserSubmitted(Option<PtyWriteReceipt>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerminalSearchOptions {
    pub case_sensitive: bool,
    pub use_regex: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSearchMatch {
    pub abs_line: isize,
    pub start_col: usize,
    pub end_col: usize,
}
use anyhow::{Context, Result};
use arbiter_pty_host::client::PtyWriteReceipt;
use arbiter_pty_host::{
    CreateTerminalRequest, HostTerminalInfo, HostTerminalMeta, PtyHostClient, TerminalStreamEvent,
    clamp_pty_size,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use sysinfo::{Pid, ProcessStatus, ProcessesToUpdate, System};
use uuid::Uuid;

const DEFAULT_CLEAR_DRAFT_SEQ: &[u8] = b"\x1b\x05\x15\x0b";

/// 程序化 PTY 注入失败分类（供 `SwarmHub` 精准判定状态回滚与手动锁定）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteInjectError {
    DraftDirtyManualCheckRequired,
    BracketedPasteRequiredForMultiline,
    TerminalExited,
    IoError(String),
}

impl std::fmt::Display for PasteInjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DraftDirtyManualCheckRequired => {
                write!(f, "终端草稿状态待人工确认，已锁定所有程序化注入")
            }
            Self::BracketedPasteRequiredForMultiline => {
                write!(f, "未开启 Bracketed Paste 时严禁直写多行文本")
            }
            Self::TerminalExited => write!(f, "目标终端已退出"),
            Self::IoError(e) => write!(f, "终端写入失败: {e}"),
        }
    }
}

impl std::error::Error for PasteInjectError {}

/// 精确判定显式取消按键（仅孤立 Esc `0x1b` 或 Ctrl+C `0x03`，放行方向键等多字节序列）
pub fn is_explicit_cancel_input(bytes: &[u8]) -> bool {
    bytes == b"\x1b" || bytes == b"\x03"
}

use crate::protocol::AgentState;

#[cfg(unix)]
mod shell_integration;
pub mod side_chat;
mod stream;
mod triggers;
pub use side_chat::SideChatDelivery;
use stream::TerminalStream;
pub use stream::local_file_uri_path;
pub use triggers::{TerminalTriggerRule, TriggerAction};
use triggers::{ApprovalDeliveryCheck, TriggerEngine, screen_lines};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCursorShape {
    Block,
    Beam,
    Underline,
    Hidden,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UnderlineStyle {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MouseTrackingMode {
    #[default]
    None,
    Click,
    Drag,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressState {
    Hidden,
    Normal,
    Error,
    Indeterminate,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalProgress {
    pub state: ProgressState,
    pub percent: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptMarkKind {
    PromptStart,
    CommandStart,
    OutputStart,
    CommandEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptMark {
    /// 与选区/搜索同一坐标：evicted_lines + history_size + 光标行。
    pub abs_line: usize,
    pub kind: PromptMarkKind,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalNotification {
    Bell,
    Trigger {
        title: String,
        body: String,
    },
    Osc {
        code: u16,
        title: Option<String>,
        body: String,
    },
}

/// 主题 RGB（0xRRGGBB）。PTY 的 OSC 颜色覆盖优先于主题。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalPalette {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

impl Default for TerminalPalette {
    fn default() -> Self {
        Self {
            fg: 0xe6edf3,
            bg: 0x14171f,
            cursor: 0x60a5fa,
            ansi: [
                0x1a1d24, 0xe07070, 0x5dba80, 0xd4a44a, 0x6a9de0, 0xb07ad0, 0x4aabb8, 0xd4d8e0,
                0x646a78, 0xe89090, 0x7ecf9a, 0xe0be6e, 0x8ab4e8, 0xc49ae0, 0x6ec2cc, 0xf4f6f9,
            ],
        }
    }
}

#[derive(Debug, Clone)]
pub struct TerminalSpan {
    pub start_col: usize,
    pub col_len: usize,
    pub text: String,
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub underline_style: UnderlineStyle,
    pub underline_color: Option<u32>,
    pub hyperlink: Option<String>,
    pub strikethrough: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub struct TerminalRow {
    pub spans: Vec<TerminalSpan>,
    /// 逐列原始字符与列宽（1=半角，2=全角首列，0=全角占位格）
    pub cells: Vec<(char, u8)>,
    /// 零宽后缀按物理首列索引；与 `cells[col].0` 拼接得到该格完整文本。
    pub cell_suffixes: Vec<(usize, String)>,
}

impl TerminalRow {
    pub fn cell_text(&self, col: usize) -> Option<String> {
        let &(base, width) = self.cells.get(col)?;
        if width == 0 {
            return None;
        }
        let mut text = base.to_string();
        if let Ok(idx) = self
            .cell_suffixes
            .binary_search_by_key(&col, |&(col, _)| col)
        {
            text.push_str(&self.cell_suffixes[idx].1);
        }
        Some(text)
    }
}

#[derive(Debug, Clone)]
pub struct TerminalSnapshot {
    pub revision: u64,
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<TerminalRow>,
    pub cursor_col: usize,
    pub cursor_row: usize,
    pub cursor_shape: TerminalCursorShape,
    pub display_offset: usize,
    pub history_size: usize,
    pub evicted_lines: u64,
    pub layout_epoch: u64,
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
    pub mouse_mode: bool,
    pub sgr_mouse: bool,
    pub alternate_scroll: bool,
    pub kitty_keyboard_flags: u8,
    pub focus_reporting: bool,
    pub mouse_tracking: MouseTrackingMode,
    pub synchronized_output: bool,
    pub dynamic_cwd: Option<PathBuf>,
    pub progress: Option<TerminalProgress>,
    pub prompt_marks: Vec<PromptMark>,
    pub state: AgentState,
    pub is_focused: bool,
    pub waiting_user_cooldown: bool,
}

#[derive(Clone, Copy)]
struct PtyDimensions {
    cols: usize,
    rows: usize,
}

impl Dimensions for PtyDimensions {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

#[derive(Debug, Clone, Default)]
pub struct TerminalTitleState {
    pub osc_title: Option<String>,
    pub session_title: Option<String>,
    pub custom_title: Option<String>,
    pub auto_titled: bool,
    /// 当前 session_title 来自 AI 提炼，纯英文探针不可覆盖。
    pub ai_refined: bool,
    /// 自动标题对应的完整标题详情（侧栏 Tooltip 用；纯运行态，不进入 arbiter-pty-host 协议）
    pub title_detail: Option<String>,
}


fn blocks_non_cjk_title_probe(state: &TerminalTitleState, incoming: Option<&str>) -> bool {
    // 已 AI 提炼的短标题不接受后台原生探针回写（含 64 字中文截断首句）；显式改名与 AI 回刷分别走 explicit/mark_ai
    if state.ai_refined {
        return true;
    }
    let protected = state.session_title.as_deref().is_some_and(contains_cjk)
        || state.osc_title.as_deref().is_some_and(contains_cjk);
    protected && !incoming.is_some_and(contains_cjk)
}


#[derive(Clone)]
struct PtyEventListener {
    title_state: Arc<Mutex<TerminalTitleState>>,
    revision: Arc<AtomicU64>,
    pty_write_tx: Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>,
    pending_clipboard: Arc<Mutex<Option<String>>>,
    replaying: Arc<AtomicBool>,
    suppress_title_events: Arc<AtomicBool>,
    shared: Arc<Mutex<PtyEventState>>,
    on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Default)]
struct PtyEventState {
    /// None 时保留旧调用方自身绘制的默认前景和背景。
    palette: Option<TerminalPalette>,
    notifications: VecDeque<TerminalNotification>,
}

impl PtyEventListener {
    fn try_send_pty(&self, bytes: Vec<u8>) {
        if let Ok(guard) = self.pty_write_tx.lock()
            && let Some(tx) = guard.as_ref()
        {
            let _ = tx.try_send(bytes);
        }
    }

    fn notify(&self, notification: TerminalNotification) {
        if !self.replaying.load(Ordering::Acquire)
            && let Ok(mut shared) = self.shared.lock()
        {
            const MAX_PENDING_NOTIFICATIONS: usize = 64;
            if shared.notifications.len() == MAX_PENDING_NOTIFICATIONS {
                shared.notifications.pop_front();
            }
            shared.notifications.push_back(notification);
        }
    }

    fn palette(&self) -> Option<TerminalPalette> {
        self.shared.lock().ok().and_then(|shared| shared.palette)
    }

    fn reply_color(
        &self,
        index: usize,
        override_rgb: Option<Rgb>,
        fmt: impl FnOnce(Rgb) -> String,
    ) {
        if !self.replaying.load(Ordering::Acquire) {
            let rgb = override_rgb.unwrap_or_else(|| {
                let value = self.palette().unwrap_or_default().color_at(index);
                Rgb {
                    r: (value >> 16) as u8,
                    g: (value >> 8) as u8,
                    b: value as u8,
                }
            });
            self.try_send_pty(fmt(rgb).into_bytes());
        }
    }
}

impl EventListener for PtyEventListener {
    fn send_event(&self, event: TermEvent) {
        let is_replaying = self.replaying.load(Ordering::Acquire);
        match event {
            TermEvent::Title(raw) => {
                if self.suppress_title_events.load(Ordering::Acquire) {
                    return;
                }
                let clean = normalize_osc_title(&raw);
                if let Ok(mut g) = self.title_state.lock() {
                    let keep_existing_cjk = g.osc_title.as_deref().is_some_and(contains_cjk)
                        && !clean.as_deref().is_some_and(contains_cjk);
                    if !keep_existing_cjk && g.osc_title != clean {
                        g.osc_title = clean;
                        self.revision.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            TermEvent::ResetTitle => {
                if self.suppress_title_events.load(Ordering::Acquire) {
                    return;
                }
                if let Ok(mut g) = self.title_state.lock()
                    && g.osc_title.is_some()
                    && !g.osc_title.as_deref().is_some_and(contains_cjk)
                {
                    g.osc_title = None;
                    self.revision.fetch_add(1, Ordering::Relaxed);
                }
            }
            TermEvent::PtyWrite(text) => {
                if is_replaying {
                    return;
                }
                self.try_send_pty(text.into_bytes());
            }
            TermEvent::ColorRequest(idx, fmt) => {
                self.reply_color(idx, None, |rgb| fmt(rgb));
            }
            TermEvent::Bell => self.notify(TerminalNotification::Bell),
            TermEvent::ClipboardStore(ClipboardType::Clipboard, text) => {
                if is_replaying {
                    return;
                }
                if !text.is_empty() && text.len() <= OSC52_MAX_CLIPBOARD_BYTES {
                    if let Ok(mut g) = self.pending_clipboard.lock() {
                        *g = Some(text);
                    }
                    if let Some(wakeup) = &self.on_wakeup {
                        wakeup();
                    }
                }
            }
            TermEvent::ClipboardStore(ClipboardType::Selection, _) => {}
            _ => {}
        }
    }
}

fn normalize_osc_title(raw: &str) -> Option<String> {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let t = first_line
        .trim_start_matches(|c: char| {
            c.is_whitespace()
                || ('\u{2800}'..='\u{28FF}').contains(&c)
                || matches!(c, '✳' | '✦' | '●' | '○' | '◆' | '▸' | '▶' | '⏳')
        })
        .trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let base_lower = lower.trim_end_matches(['.', '…']).trim();
    if matches!(
        base_lower,
        "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "pwsh"
            | "powershell"
            | "agy"
            | "claude"
            | "claude code"
            | "codex"
            | "opencode"
            | "opencode cli"
            | "cursor-agent"
            | "cursor"
            | "agent"
            | "grok"
            | "copilot"
            | "qwen"
            | "kimi"
            | "cline"
            | "pi"
            | "codebuddy"
            | "hermes"
            | "hermes-agent"
            | "mimo"
            | "mimo-code"
            | "qodercli"
            | "node"
            | "antigravity"
            | "antigravity cli"
            | "working"
            | "thinking"
            | "ready"
            | "idle"
    ) {
        return None;
    }
    if t.starts_with('/') || t.starts_with("~/") || t.contains('\\') {
        return None;
    }
    let single_line: String = t.chars().take(64).collect();
    let trimmed = single_line.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

struct TermState {
    term: Term<PtyEventListener>,
    events: PtyEventListener,
    osc: stream::OscState,
    synchronized_output: bool,
    pixel_width: u16,
    pixel_height: u16,
    cols: usize,
    rows: usize,
    max_scrollback: usize,
    evicted_lines: u64,
    scroll_region: std::ops::Range<usize>,
    primary_history_before_alt: usize,
    layout_epoch: u64,
    state: AgentState,
    last_output_at: Instant,
    is_focused: bool,
    last_unsubmitted_keystroke_at: Option<Instant>,
    waiting_user_cooldown: bool,
    // 旁聊静止窗口观察双向 I/O，分段投递只把新的输入当作竞争写入。
    pty_io_revision: u64,
    pty_input_revision: u64,
    pending_inbox_paste: Option<PendingInboxPaste>,
    side_chat_receipt: Option<side_chat::Receipt>,
    triggers: TriggerEngine,
    rewritten_screen_rows: Vec<bool>,
    reset_epoch: u64,
    first_message_sent: bool,
    has_stop_hook: bool,
    explicit_ready: bool,
    revalidate_amend_explore: bool,
    ctrl_c_interrupt_at: Option<Instant>,
    stop_idle_at: Option<Instant>,
    // 非 shell 终端首次就绪前统一拦截所有投递；仅就绪路径/真实 Turn 清零。
    awaiting_initial_ready: bool,
    // 最近一次 Idle 为静音就绪（非 Turn 结束），供通知抑制。
    last_idle_silent: bool,
    // SessionStart Hook 上报时刻，经短防抖后静音结算。
    session_ready_at: Option<Instant>,
    idle_prompt_stable_since: Option<Instant>,
    // 无 Stop-Hook CLI 经静默结算进入 Idle 时的屏幕快照与时刻，供抗抖动守卫使用。
    idle_screen: Option<Vec<String>>,
    idle_since: Option<Instant>,
    // 主会话 ID、活跃子 Agent 计数、未完全空闲信号与同回合延后 Stop 复核令牌。
    main_conversation_id: Option<String>,
    active_subagent_ids: HashSet<String>,
    active_subagent_anonymous: usize,
    main_turn_incomplete: bool,
    turn_seq: u64,
    deferred_stop_idle_turn: Option<u64>,
}

impl TermState {
    fn has_active_subagents(&self) -> bool {
        !self.active_subagent_ids.is_empty() || self.active_subagent_anonymous > 0
    }

    fn clear_turn_tracking_state(&mut self) {
        self.active_subagent_ids.clear();
        self.active_subagent_anonymous = 0;
        self.main_turn_incomplete = false;
        self.deferred_stop_idle_turn = None;
    }

    fn advance_new_turn(&mut self) {
        self.turn_seq = self.turn_seq.wrapping_add(1);
        self.deferred_stop_idle_turn = None;
        self.main_turn_incomplete = false;
        self.ctrl_c_interrupt_at = None;
    }

    fn matches_main_conversation(&self, incoming_conversation_id: Option<&str>) -> bool {
        let Some(main_id) = self.main_conversation_id.as_deref() else {
            return true;
        };
        let Some(incoming) = incoming_conversation_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return true;
        };
        main_id == incoming
    }

    /// Idle 抗抖动守卫：屏蔽提示符区（最后 4 个非空行）内的状态栏/占位符局部重绘；
    /// 上方任何行变化、存在活跃后台屏显或提示符消失都视为真实新活动（纯 ANSI 已由 `has_visible_text_change` 过滤）。
    fn idle_output_is_noise(&mut self) -> bool {
        let Some(base) = self.idle_screen.as_ref() else {
            return false;
        };
        let lines = screen_lines(&self.term);
        if has_active_background_work_on_screen(self, &lines) {
            return false;
        }
        let floor = base
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, line)| !line.is_empty())
            .nth(3)
            .map_or(base.len(), |(row, _)| row); // 非空行不足 4 时整屏严格比较
        let noise = lines.len() == base.len()
            && lines[..floor] == base[..floor]
            && has_idle_input_prompt_with_lines(self, &lines);
        if noise {
            self.idle_screen = Some(lines);
        }
        noise
    }

    fn record_pty_input(&mut self) {
        self.pty_input_revision = self.pty_input_revision.wrapping_add(1);
        self.pty_io_revision = self.pty_io_revision.wrapping_add(1);
    }

    fn has_main_screen_bracketed_paste(&self) -> bool {
        let mode = self.term.mode();
        mode.contains(TermMode::BRACKETED_PASTE) && !mode.contains(TermMode::ALT_SCREEN)
    }

    /// Pi 等常驻备用屏的终端仅靠括号粘贴确认首次就绪；agy 的目录信任弹窗也在备用屏显示，不能作为就绪证据。
    fn initial_ready_bracketed_paste_evidence(&self, provider_id: &str) -> bool {
        let mode = self.term.mode();
        mode.contains(TermMode::BRACKETED_PASTE)
            && (provider_id != "agy" || !mode.contains(TermMode::ALT_SCREEN))
    }

    /// 投递与人工提交只在识别到新审批时更新基线。
    fn check_approval_before_delivery(&mut self) -> ApprovalDeliveryCheck {
        if !matches!(self.state, AgentState::WaitingApproval | AgentState::Exited)
            && self.rewritten_screen_rows.iter().any(|&rewritten| rewritten)
        {
            let lines = screen_lines(&self.term);
            let check = self
                .triggers
                .approval_before_delivery(&lines, &self.rewritten_screen_rows);
            if matches!(check, ApprovalDeliveryCheck::Detected) {
                self.state = AgentState::WaitingApproval;
                self.rewritten_screen_rows.fill(false);
            }
            check
        } else {
            ApprovalDeliveryCheck::Clear
        }
    }
}

fn term_config_with_scrollback(max_scrollback: usize) -> TermConfig {
    TermConfig {
        scrolling_history: max_scrollback,
        osc52: Osc52::OnlyCopy,
        kitty_keyboard: true,
        ..Default::default()
    }
}

#[cfg(test)]
fn default_term_config() -> TermConfig {
    term_config_with_scrollback(DEFAULT_SCROLLBACK_LINES)
}

struct EvictionTrackingHandler<'a> {
    term: &'a mut Term<PtyEventListener>,
    events: &'a PtyEventListener,
    pixel_width: u16,
    pixel_height: u16,
    prompt_marks: &'a mut VecDeque<PromptMark>,
    max_scrollback: usize,
    evicted_lines: &'a mut u64,
    scroll_region: &'a mut std::ops::Range<usize>,
    primary_history_before_alt: &'a mut usize,
    rewritten_screen_rows: &'a mut [bool],
}

impl EvictionTrackingHandler<'_> {
    #[inline]
    fn mark_current_row_rewritten(&mut self) {
        let row = self.term.grid().cursor.point.line.0.max(0) as usize;
        if let Some(rewritten) = self.rewritten_screen_rows.get_mut(row) {
            *rewritten = true;
        }
    }

    #[inline]
    fn record_push(&mut self, before_hist: usize, pushed: usize) {
        *self.evicted_lines +=
            (before_hist + pushed).saturating_sub(self.max_scrollback) as u64;
    }
}

impl Handler for EvictionTrackingHandler<'_> {
    #[inline]
    fn input(&mut self, c: char) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let line_wrap = self.term.mode().contains(TermMode::LINE_WRAP);
        let before_hist = self.term.grid().history_size();
        let cols = self.term.columns();
        let before_cursor = &self.term.grid().cursor;
        let before_line = before_cursor.point.line.0.max(0) as usize;
        let before_col = before_cursor.point.column.0;
        let before_needs_wrap = before_cursor.input_needs_wrap;

        // 记录可能接收零宽字符的目标格，用于满缓冲时区分 width == 0 与宽字符换行
        let track_bottom_wrap = !alt
            && self.scroll_region.start == 0
            && line_wrap
            && before_line + 1 == self.scroll_region.end;
        let (zw_line, zw_col, before_zw_len) = if track_bottom_wrap && before_hist == self.max_scrollback
        {
            let mut zc = before_col;
            if !before_needs_wrap {
                zc = zc.saturating_sub(1);
            }
            let zl = Line(before_line as i32);
            if self.term.grid()[zl][Column(zc)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
            {
                zc = zc.saturating_sub(1);
            }
            let len = self.term.grid()[zl][Column(zc)]
                .zerowidth()
                .map_or(0, |z| z.len());
            (zl, Column(zc), len)
        } else {
            (Line(0), Column(0), 0)
        };

        self.term.input(c);
        self.mark_current_row_rewritten();

        if track_bottom_wrap {
            let pushed = if before_hist < self.max_scrollback {
                self.term.grid().history_size().saturating_sub(before_hist)
            } else {
                let after_cursor = &self.term.grid().cursor;
                let after_col = after_cursor.point.column.0;
                let after_needs_wrap = after_cursor.input_needs_wrap;
                let after_zw_len = self.term.grid()[zw_line][zw_col]
                    .zerowidth()
                    .map_or(0, |z| z.len());
                if before_needs_wrap {
                    if after_col != before_col || after_needs_wrap != before_needs_wrap {
                        1
                    } else if c.is_control() || after_zw_len > before_zw_len {
                        0
                    } else if cols <= 2 {
                        1
                    } else {
                        0
                    }
                } else if before_col + 1 >= cols {
                    if c.is_control() || after_zw_len > before_zw_len {
                        0
                    } else if cols >= 3 {
                        usize::from(
                            !after_needs_wrap
                                && after_col == 2
                                && self.term.grid()[Line(before_line as i32)][Column(0)]
                                    .flags
                                    .contains(Flags::WIDE_CHAR),
                        )
                    } else if cols == 2 {
                        let wrapped_spacer =
                            if before_line > 0 || self.term.grid().history_size() > 0 {
                                self.term.grid()[Line(before_line as i32 - 1)][Column(cols - 1)]
                                    .flags
                                    .contains(Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE)
                            } else {
                                self.term.grid()[Line(0)][Column(1)]
                                    .flags
                                    .contains(Flags::WIDE_CHAR_SPACER)
                                    && self.term.grid()[Line(0)][Column(0)].c == c
                            };
                        usize::from(wrapped_spacer)
                    } else {
                        0
                    }
                } else {
                    0
                }
            };
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn decaln(&mut self) {
        self.term.decaln();
    }

    #[inline]
    fn goto(&mut self, line: i32, col: usize) {
        self.term.goto(line, col);
    }

    #[inline]
    fn goto_line(&mut self, line: i32) {
        self.term.goto_line(line);
    }

    #[inline]
    fn goto_col(&mut self, col: usize) {
        self.term.goto_col(col);
    }

    #[inline]
    fn insert_blank(&mut self, count: usize) {
        self.term.insert_blank(count);
    }

    #[inline]
    fn move_up(&mut self, lines: usize) {
        self.term.move_up(lines);
    }

    #[inline]
    fn move_down(&mut self, lines: usize) {
        self.term.move_down(lines);
    }

    #[inline]
    fn move_forward(&mut self, cols: usize) {
        self.term.move_forward(cols);
    }

    #[inline]
    fn move_backward(&mut self, cols: usize) {
        self.term.move_backward(cols);
    }

    #[inline]
    fn identify_terminal(&mut self, intermediate: Option<char>) {
        self.term.identify_terminal(intermediate);
    }

    #[inline]
    fn report_keyboard_mode(&mut self) {
        self.term.report_keyboard_mode();
    }

    #[inline]
    fn push_keyboard_mode(&mut self, mode: KeyboardModes) {
        self.term.push_keyboard_mode(mode);
    }

    #[inline]
    fn pop_keyboard_modes(&mut self, to_pop: u16) {
        self.term.pop_keyboard_modes(to_pop);
    }

    #[inline]
    fn set_keyboard_mode(&mut self, mode: KeyboardModes, apply: KeyboardModesApplyBehavior) {
        self.term.set_keyboard_mode(mode, apply);
    }

    #[inline]
    fn device_status(&mut self, arg: usize) {
        self.term.device_status(arg);
    }

    #[inline]
    fn move_down_and_cr(&mut self, lines: usize) {
        self.term.move_down_and_cr(lines);
    }

    #[inline]
    fn move_up_and_cr(&mut self, lines: usize) {
        self.term.move_up_and_cr(lines);
    }

    #[inline]
    fn put_tab(&mut self, count: u16) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let line_wrap = self.term.mode().contains(TermMode::LINE_WRAP);
        let before_hist = self.term.grid().history_size();
        let cursor = &self.term.grid().cursor;
        let pushed = usize::from(
            !alt && self.scroll_region.start == 0
                && line_wrap
                && cursor.input_needs_wrap
                && usize::try_from(cursor.point.line.0)
                    .is_ok_and(|l| l + 1 == self.scroll_region.end),
        );
        self.term.put_tab(count);
        if pushed > 0 {
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn backspace(&mut self) {
        self.term.backspace();
    }

    #[inline]
    fn carriage_return(&mut self) {
        self.term.carriage_return();
    }

    #[inline]
    fn linefeed(&mut self) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        let cursor_line = self.term.grid().cursor.point.line.0;
        let pushed = usize::from(
            !alt && self.scroll_region.start == 0
                && usize::try_from(cursor_line).is_ok_and(|l| l + 1 == self.scroll_region.end),
        );
        self.term.linefeed();
        if pushed > 0 {
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn bell(&mut self) {
        self.term.bell();
    }

    #[inline]
    fn substitute(&mut self) {
        self.term.substitute();
    }

    #[inline]
    fn newline(&mut self) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        let cursor_line = self.term.grid().cursor.point.line.0;
        let pushed = usize::from(
            !alt && self.scroll_region.start == 0
                && usize::try_from(cursor_line).is_ok_and(|l| l + 1 == self.scroll_region.end),
        );
        self.term.newline();
        if pushed > 0 {
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn set_horizontal_tabstop(&mut self) {
        self.term.set_horizontal_tabstop();
    }

    #[inline]
    fn scroll_up(&mut self, lines: usize) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        let pushed = if !alt && self.scroll_region.start == 0 {
            lines.min(self.scroll_region.end.saturating_sub(self.scroll_region.start))
        } else {
            0
        };
        self.term.scroll_up(lines);
        if pushed > 0 {
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn scroll_down(&mut self, lines: usize) {
        self.term.scroll_down(lines);
    }

    #[inline]
    fn insert_blank_lines(&mut self, lines: usize) {
        self.term.insert_blank_lines(lines);
    }

    #[inline]
    fn delete_lines(&mut self, lines: usize) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        let cursor_line = self.term.grid().cursor.point.line.0;
        let pushed = if !alt
            && self.scroll_region.start == 0
            && cursor_line == 0
            && self.scroll_region.contains(&0)
        {
            lines
                .min(self.term.screen_lines())
                .min(self.scroll_region.end.saturating_sub(self.scroll_region.start))
        } else {
            0
        };
        self.term.delete_lines(lines);
        if pushed > 0 {
            self.record_push(before_hist, pushed);
        }
    }

    #[inline]
    fn erase_chars(&mut self, count: usize) {
        self.term.erase_chars(count);
        self.mark_current_row_rewritten();
    }

    #[inline]
    fn delete_chars(&mut self, count: usize) {
        self.term.delete_chars(count);
    }

    #[inline]
    fn move_backward_tabs(&mut self, count: u16) {
        self.term.move_backward_tabs(count);
    }

    #[inline]
    fn move_forward_tabs(&mut self, count: u16) {
        self.term.move_forward_tabs(count);
    }

    #[inline]
    fn save_cursor_position(&mut self) {
        self.term.save_cursor_position();
    }

    #[inline]
    fn restore_cursor_position(&mut self) {
        self.term.restore_cursor_position();
    }

    #[inline]
    fn clear_line(&mut self, mode: LineClearMode) {
        self.term.clear_line(mode);
        self.mark_current_row_rewritten();
    }

    #[inline]
    fn set_color(&mut self, index: usize, color: Rgb) {
        self.term.set_color(index, color);
    }

    #[inline]
    fn dynamic_color_sequence(&mut self, prefix: String, index: usize, terminator: &str) {
        // 查询发生在解析线程，直接取同一位置的覆盖值，无需重新锁终端。
        self.events
            .reply_color(index, self.term.colors()[index], |rgb| {
                let Rgb { r, g, b } = rgb;
                format!(
                    "\x1b]{prefix};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}{terminator}"
                )
            });
    }

    #[inline]
    fn reset_color(&mut self, index: usize) {
        self.term.reset_color(index);
    }

    #[inline]
    fn clipboard_store(&mut self, clipboard: u8, base64: &[u8]) {
        self.term.clipboard_store(clipboard, base64);
    }

    #[inline]
    fn clipboard_load(&mut self, clipboard: u8, terminator: &str) {
        self.term.clipboard_load(clipboard, terminator);
    }

    #[inline]
    fn clear_screen(&mut self, mode: ClearMode) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        if !alt {
            match mode {
                ClearMode::All => {
                    let screen_lines = self.term.screen_lines();
                    let cols = self.term.columns();
                    let grid = self.term.grid();
                    let mut pushed = 0usize;
                    'outer: for r in (0..screen_lines).rev() {
                        let row = &grid[Line(r as i32)];
                        for c in (0..cols).rev() {
                            if !row[Column(c)].is_empty() {
                                pushed = r + 1;
                                break 'outer;
                            }
                        }
                    }
                    self.term.clear_screen(mode);
                    // alacritty_terminal 0.26.0 的 Grid::clear_viewport 在 history_size == 0 且全屏全空时，
                    // GridIterator::prev 会在 Line(0) 提前停止，导致 positions = 1 误向历史推入 1 个空行
                    if before_hist == 0 && pushed == 0 {
                        self.term.grid_mut().clear_history();
                    }
                    self.record_push(before_hist, pushed);
                }
                ClearMode::Saved => {
                    self.term.clear_screen(mode);
                    *self.evicted_lines += before_hist as u64;
                }
                _ => self.term.clear_screen(mode),
            }
        } else {
            self.term.clear_screen(mode);
        }
    }

    #[inline]
    fn clear_tabs(&mut self, mode: TabulationClearMode) {
        self.term.clear_tabs(mode);
    }

    #[inline]
    fn reset_state(&mut self) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        let before_hist = self.term.grid().history_size();
        let cleared = if alt {
            *self.primary_history_before_alt
        } else {
            before_hist
        };
        self.term.reset_state();
        for index in 0..alacritty_terminal::term::color::COUNT {
            self.term.reset_color(index);
        }
        self.prompt_marks.clear();
        *self.evicted_lines += cleared as u64;
        *self.primary_history_before_alt = 0;
        *self.scroll_region = 0..self.term.screen_lines();
    }

    #[inline]
    fn reverse_index(&mut self) {
        self.term.reverse_index();
    }

    #[inline]
    fn set_hyperlink(&mut self, hyperlink: Option<Hyperlink>) {
        self.term.set_hyperlink(hyperlink);
    }

    #[inline]
    fn terminal_attribute(&mut self, attr: Attr) {
        self.term.terminal_attribute(attr);
    }

    #[inline]
    fn set_private_mode(&mut self, mode: PrivateMode) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        if !alt {
            *self.primary_history_before_alt = self.term.grid().history_size();
        }
        self.term.set_private_mode(mode);
        if matches!(mode, PrivateMode::Named(NamedPrivateMode::ColumnMode)) {
            *self.scroll_region = 0..self.term.screen_lines();
        }
    }

    #[inline]
    fn unset_private_mode(&mut self, mode: PrivateMode) {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        if !alt {
            *self.primary_history_before_alt = self.term.grid().history_size();
        }
        self.term.unset_private_mode(mode);
        if matches!(mode, PrivateMode::Named(NamedPrivateMode::ColumnMode)) {
            *self.scroll_region = 0..self.term.screen_lines();
        }
    }

    #[inline]
    fn report_private_mode(&mut self, mode: PrivateMode) {
        self.term.report_private_mode(mode);
    }

    #[inline]
    fn set_mode(&mut self, mode: Mode) {
        self.term.set_mode(mode);
    }

    #[inline]
    fn unset_mode(&mut self, mode: Mode) {
        self.term.unset_mode(mode);
    }

    #[inline]
    fn report_mode(&mut self, mode: Mode) {
        self.term.report_mode(mode);
    }

    #[inline]
    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        self.term.set_scrolling_region(top, bottom);
        let screen_lines = self.term.screen_lines();
        let b = bottom.unwrap_or(screen_lines);
        if top < b {
            *self.scroll_region = top.saturating_sub(1).min(screen_lines)..b.min(screen_lines);
        }
    }

    #[inline]
    fn set_keypad_application_mode(&mut self) {
        self.term.set_keypad_application_mode();
    }

    #[inline]
    fn unset_keypad_application_mode(&mut self) {
        self.term.unset_keypad_application_mode();
    }

    #[inline]
    fn configure_charset(&mut self, index: CharsetIndex, charset: StandardCharset) {
        self.term.configure_charset(index, charset);
    }

    #[inline]
    fn set_active_charset(&mut self, index: CharsetIndex) {
        self.term.set_active_charset(index);
    }

    #[inline]
    fn set_cursor_style(&mut self, style: Option<CursorStyle>) {
        self.term.set_cursor_style(style);
    }

    #[inline]
    fn set_cursor_shape(&mut self, shape: CursorShape) {
        self.term.set_cursor_shape(shape);
    }

    #[inline]
    fn set_title(&mut self, title: Option<String>) {
        self.term.set_title(title);
    }

    #[inline]
    fn push_title(&mut self) {
        self.term.push_title();
    }

    #[inline]
    fn pop_title(&mut self) {
        self.term.pop_title();
    }

    #[inline]
    fn text_area_size_pixels(&mut self) {
        let (width, height) = (self.pixel_width, self.pixel_height);
        self.events
            .send_event(TermEvent::PtyWrite(format!("\x1b[4;{height};{width}t")));
    }

    #[inline]
    fn text_area_size_chars(&mut self) {
        self.term.text_area_size_chars();
    }
}

fn feed_bytes<T: ansi::Timeout>(
    state: &mut TermState,
    processor: &mut ansi::Processor<T>,
    chunk: &[u8],
) {
    let mut handler = EvictionTrackingHandler {
        term: &mut state.term,
        events: &state.events,
        pixel_width: state.pixel_width,
        pixel_height: state.pixel_height,
        prompt_marks: &mut state.osc.prompt_marks,
        max_scrollback: state.max_scrollback,
        evicted_lines: &mut state.evicted_lines,
        scroll_region: &mut state.scroll_region,
        primary_history_before_alt: &mut state.primary_history_before_alt,
        rewritten_screen_rows: &mut state.rewritten_screen_rows,
    };
    processor.advance(&mut handler, chunk);
}

#[derive(Clone)]
enum TerminalWriter {
    Local(Arc<Mutex<Box<dyn Write + Send>>>),
    Hosted {
        terminal_id: Uuid,
        client: Arc<PtyHostClient>,
    },
}

impl TerminalWriter {
    fn begin_delivery_write(&self, bytes: &[u8]) -> Result<Option<PtyWriteReceipt>> {
        match self {
            Self::Local(_) => {
                self.write_bytes(bytes)?;
                Ok(None)
            }
            Self::Hosted { terminal_id, client } => client.begin_pty_write(*terminal_id, bytes).map(Some),
        }
    }

    fn write_bytes(&self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        match self {
            Self::Local(writer) => {
                let mut w = writer
                    .lock()
                    .map_err(|e| anyhow::anyhow!("PTY writer 锁异常: {e}"))?;
                w.write_all(bytes)?;
                w.flush()?;
                Ok(())
            }
            Self::Hosted {
                terminal_id,
                client,
            } => client.write_pty_data(*terminal_id, bytes),
        }
    }
}

enum TerminalBackend {
    Local {
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        child: Mutex<Option<Box<dyn Child + Send + Sync>>>,
    },
    Hosted {
        host_terminal_id: Uuid,
        client: Arc<PtyHostClient>,
        exit_code: Arc<Mutex<Option<i32>>>,
    },
}

struct ResolvedLaunch {
    bin: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: HashMap<String, String>,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn resolve_launch_params(cfg: &TerminalSpawnConfig) -> ResolvedLaunch {
    let clean_cwd = arbiter_workspace::strip_windows_verbatim_prefix(cfg.cwd.clone());
    #[cfg(target_os = "windows")]
    let (resolved_bin, resolved_args) = resolve_windows_launch(&cfg.bin, &cfg.args, &cfg.env);
    #[cfg(not(target_os = "windows"))]
    let (resolved_bin, resolved_args) = (resolve_shell_or_bin(&cfg.bin), cfg.args.clone());

    let mut env = HashMap::new();
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    env.insert("COLORTERM".to_string(), "truecolor".to_string());
    env.insert("TERM_PROGRAM".to_string(), "Arbiter".to_string());

    let has_utf8_lang = cfg
        .env
        .get("LANG")
        .cloned()
        .or_else(|| std::env::var("LANG").ok())
        .is_some_and(|v| {
            let up = v.to_ascii_uppercase();
            up.contains("UTF-8") || up.contains("UTF8")
        });
    if !has_utf8_lang {
        env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
    }

    #[cfg(unix)]
    {
        let has_utf8_ctype = cfg
            .env
            .get("LC_CTYPE")
            .cloned()
            .or_else(|| std::env::var("LC_CTYPE").ok())
            .is_some_and(|v| {
                let up = v.to_ascii_uppercase();
                up.contains("UTF-8") || up.contains("UTF8")
            });
        if !has_utf8_ctype {
            env.insert("LC_CTYPE".to_string(), "UTF-8".to_string());
        }
    }

    for (k, v) in &cfg.env {
        env.insert(k.clone(), v.clone());
    }

    let launch = ResolvedLaunch {
        bin: resolved_bin,
        args: resolved_args,
        cwd: clean_cwd,
        env,
    };
    #[cfg(unix)]
    let launch = {
        let mut launch = launch;
        if cfg.provider_id == "shell"
            && cfg.shell_integration
            && let Err(error) = shell_integration::apply(&mut launch)
        {
            eprintln!("[arbiter-swarm] 配置 Shell Integration 失败: {error:#}");
        }
        launch
    };
    launch
}

fn clean_optional_text(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn clean_provider_display_name(provider_id: &str, provider_name: &str) -> String {
    let trimmed = provider_name.trim();
    if trimmed.is_empty() {
        provider_id.to_string()
    } else {
        trimmed.to_string()
    }
}

fn spawn_pty_writeback_thread(
    writer: TerminalWriter,
    rx: mpsc::Receiver<Vec<u8>>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if writer.write_bytes(&bytes).is_err() {
                break;
            }
        }
    })
}

fn process_live_pty_batch(
    state_ref: &Mutex<TermState>,
    stream: &mut TerminalStream,
    bytes: &[u8],
    finish: bool,
    approval_scan: &mut ApprovalScan,
    revision: &AtomicU64,
) -> bool {
    let Ok(mut guard) = state_ref.lock() else {
        return false;
    };
    let was_synchronized = guard.synchronized_output;
    let output = stream.advance(&mut guard, bytes, finish);
    if let Some(mut receipt) = guard.side_chat_receipt.take() {
        if finish {
            receipt.fail("终端已退出或断开".into());
        } else {
            receipt.observe_bytes(bytes);
            if output.changed {
                receipt.observe(&guard.term);
            }
        }
        guard.side_chat_receipt = Some(receipt);
    }
    if output.visible {
        guard.last_output_at = Instant::now();
    }
    let mut state_changed = false;
    if !finish {
        let now = Instant::now();
        if output.changed && guard.triggers.rewrote_approval_action(&guard.rewritten_screen_rows) {
            // 同一局部重绘可能跨多个读取批次，等待完整命令文本后比较。
            approval_scan.repaint_due.get_or_insert(now + APPROVAL_REPAINT_DEBOUNCE);
        }
        let should_check_approval = !guard.synchronized_output
            && match approval_scan.repaint_due {
                Some(due) => now >= due,
                None => output.changed
                    && (now.duration_since(approval_scan.last_check) >= Duration::from_millis(120)
                        || output.approval_hint),
            };
        if should_check_approval {
            approval_scan.last_check = now;
            approval_scan.repaint_due = None;
        }
        let mut approval = false;
        if should_check_approval || (output.changed && guard.triggers.has_notices()) {
            let lines = screen_lines(&guard.term);
            if should_check_approval {
                let state = &mut *guard;
                approval = state.triggers.approval_matches(&lines, &state.rewritten_screen_rows);
                state.rewritten_screen_rows.fill(false);
            }
            for notice in guard.triggers.notices(&lines) {
                guard.events.notify(notice);
            }
        }
        if approval {
            state_changed = guard.state != AgentState::WaitingApproval;
            guard.state = AgentState::WaitingApproval;
        } else if guard.has_stop_hook && guard.state == AgentState::Idle && output.visible {
            let lines = screen_lines(&guard.term);
            if has_active_background_work_on_screen(&guard, &lines) {
                guard.state = AgentState::Busy;
                guard.last_output_at = Instant::now();
                guard.stop_idle_at = None;
                guard.idle_screen = None;
                guard.idle_since = None;
                state_changed = true;
            }
        } else if !guard.has_stop_hook
            && guard.state != AgentState::WaitingApproval
            // 冷启动首波输出不抢转 Busy，等正向就绪门控
            && (guard.state != AgentState::Starting || !guard.awaiting_initial_ready)
            && output.visible
            && !(guard.state == AgentState::Idle && guard.idle_output_is_noise())
        {
            state_changed = guard.state != AgentState::Busy;
            guard.state = AgentState::Busy;
            guard.idle_screen = None;
            guard.idle_since = None;
        }
    }
    let changed = output.changed || state_changed || was_synchronized != guard.synchronized_output;
    if changed {
        revision.fetch_add(1, Ordering::Relaxed);
    }
    changed && !guard.synchronized_output
}

fn finalize_terminal_exit(
    alive_ref: &Arc<AtomicBool>,
    pty_write_tx_ref: &Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>,
    state_ref: &Arc<Mutex<TermState>>,
    rev_ref: &Arc<AtomicU64>,
    on_wakeup: Option<&Arc<dyn Fn() + Send + Sync>>,
) {
    alive_ref.store(false, Ordering::SeqCst);
    if let Ok(mut tx) = pty_write_tx_ref.lock() {
        let _ = tx.take();
    }
    if let Ok(mut guard) = state_ref.lock() {
        guard.state = AgentState::Exited;
        guard.clear_turn_tracking_state();
    }
    rev_ref.fetch_add(1, Ordering::Relaxed);
    if let Some(cb) = on_wakeup {
        cb();
    }
}

const READ_BATCH_WINDOW: Duration = Duration::from_millis(4);
const READ_BATCH_MAX: usize = 64 * 1024;
const APPROVAL_REPAINT_DEBOUNCE: Duration = Duration::from_millis(20);

struct ApprovalScan {
    last_check: Instant,
    repaint_due: Option<Instant>,
}

// Local 的阻塞读取与 Host 的事件接收都进入这条可按截止时间唤醒的路径。
// 有剩余输入时仍会检查时间，避免持续有数据导致窗口不断延后。
fn recv_pty<T>(
    rx: &mpsc::Receiver<T>,
    deadline: Option<Instant>,
) -> Result<T, mpsc::RecvTimeoutError> {
    match deadline {
        Some(deadline) if Instant::now() >= deadline => Err(mpsc::RecvTimeoutError::Timeout),
        Some(deadline) => rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_pty_output_loop(
    mut recv: impl FnMut(Option<Instant>) -> Result<Option<Vec<u8>>, mpsc::RecvTimeoutError>
    + Send
    + 'static,
    mut stream: TerminalStream,
    state_ref: Arc<Mutex<TermState>>,
    alive_ref: Arc<AtomicBool>,
    detached_ref: Arc<AtomicBool>,
    rev_ref: Arc<AtomicU64>,
    pty_write_tx_ref: Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>,
    on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    thread::spawn(move || {
        let mut approval_scan = ApprovalScan {
            last_check: Instant::now() - Duration::from_secs(1),
            repaint_due: None,
        };
        let mut batch = Vec::with_capacity(READ_BATCH_MAX);
        let mut batch_deadline = None;
        while !detached_ref.load(Ordering::SeqCst) {
            let deadline = batch_deadline.into_iter()
                .chain(stream.deadline().or(approval_scan.repaint_due))
                .min();
            let finish = match recv(deadline) {
                Ok(Some(bytes)) => {
                    if let Ok(mut state) = state_ref.lock() {
                        state.pty_io_revision = state.pty_io_revision.wrapping_add(1);
                    }
                    batch.extend_from_slice(&bytes);
                    if batch.len() < READ_BATCH_MAX {
                        batch_deadline.get_or_insert_with(|| Instant::now() + READ_BATCH_WINDOW);
                        continue;
                    }
                    false
                }
                Ok(None) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
                Err(mpsc::RecvTimeoutError::Disconnected) => true,
            };
            if detached_ref.load(Ordering::SeqCst) {
                break;
            }
            let wake = process_live_pty_batch(
                &state_ref,
                &mut stream,
                &batch,
                finish,
                &mut approval_scan,
                &rev_ref,
            );
            if finish {
                finalize_terminal_exit(
                    &alive_ref,
                    &pty_write_tx_ref,
                    &state_ref,
                    &rev_ref,
                    on_wakeup.as_ref(),
                );
                break;
            }
            if wake && let Some(cb) = &on_wakeup {
                cb();
            }
            batch.clear();
            batch_deadline = None;
        }
    });
}

fn host_pty_receiver(
    events: mpsc::Receiver<TerminalStreamEvent>,
    exit_code: Arc<Mutex<Option<i32>>>,
) -> impl FnMut(Option<Instant>) -> Result<Option<Vec<u8>>, mpsc::RecvTimeoutError> {
    move |deadline| match recv_pty(&events, deadline)? {
        TerminalStreamEvent::LiveData(bytes) => Ok(Some(bytes)),
        TerminalStreamEvent::Exited { exit_code: code } => {
            if let Ok(mut status) = exit_code.lock() {
                *status = code;
            }
            Err(mpsc::RecvTimeoutError::Disconnected)
        }
        TerminalStreamEvent::Disconnected { .. } => Err(mpsc::RecvTimeoutError::Disconnected),
        TerminalStreamEvent::AttachBegin { .. }
        | TerminalStreamEvent::ReplayData { .. }
        | TerminalStreamEvent::AttachReady { .. } => Ok(None),
    }
}

fn local_pty_receiver(
    mut reader: Box<dyn Read + Send>,
) -> impl FnMut(Option<Instant>) -> Result<Option<Vec<u8>>, mpsc::RecvTimeoutError> {
    let (tx, rx) = mpsc::sync_channel(8);
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    move |deadline| recv_pty(&rx, deadline).map(Some)
}

/// 附着已托管终端的参数配置
pub struct HostedAttachConfig {
    pub info: HostTerminalInfo,
    pub client: Arc<PtyHostClient>,
    pub arbiter_home: PathBuf,
    pub fallback_cwd: PathBuf,
    pub approval_patterns: Vec<String>,
    pub ready_patterns: Vec<String>,
    pub has_stop_hook: bool,
    pub revalidate_amend_explore: bool,
    pub scrollback_lines: usize,
    pub palette: Option<TerminalPalette>,
    pub on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Debug, Clone, Default)]
pub struct TerminalSpawnConfig {
    pub workspace_id: Uuid,
    pub terminal_instance_id: Option<Uuid>,
    pub agent_name: String,
    pub role: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub phase_tag: Option<String>,
    pub phase_tag_migrated: bool,
    pub session_id: Option<String>,
    pub session_title: Option<String>,
    pub custom_title: Option<String>,
    pub auto_titled: bool,
    /// 自动标题对应的完整标题详情（侧栏 Tooltip 用；纯运行态，不进入 arbiter-pty-host 协议）
    pub title_detail: Option<String>,
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub approval_patterns: Vec<String>,
    pub ready_patterns: Vec<String>,
    pub shell_integration: bool,
    pub palette: Option<TerminalPalette>,
    pub use_first_message_hint: bool,
    pub first_message_hint: String,
    pub initial_first_message_sent: bool,
    pub has_stop_hook: bool,
    pub cols: u16,
    pub rows: u16,
    /// 会话首次创建时间（秒）；`0` 表示未知，spawn 时填当前时间
    pub created_at_unix: u64,
    /// 是否显式恢复自既有会话（--resume / --continue）
    pub resumed_from_existing: bool,
    /// 是否在启动时显式指定有效会话 ID 且 Provider 支持按 ID 恢复（--resume <sid>）
    pub resumed_by_explicit_id: bool,
}

struct TermRuntimeInit {
    title_state: Arc<Mutex<TerminalTitleState>>,
    pty_write_tx: Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>,
    pty_write_rx: mpsc::Receiver<Vec<u8>>,
    pending_clipboard: Arc<Mutex<Option<String>>>,
    state: Arc<Mutex<TermState>>,
    revision: Arc<AtomicU64>,
    suppress_title_events: Arc<AtomicBool>,
}

#[allow(clippy::too_many_arguments)]
fn build_term_runtime(
    size: PtySize,
    max_scrollback: usize,
    session_title: Option<String>,
    custom_title: Option<String>,
    auto_titled: bool,
    title_detail: Option<String>,
    first_message_sent: bool,
    has_stop_hook: bool,
    replaying: Arc<AtomicBool>,
    palette: Option<TerminalPalette>,
    on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
) -> TermRuntimeInit {
    let PtySize {
        cols,
        rows,
        pixel_width,
        pixel_height,
    } = size;
    let dims = PtyDimensions {
        cols: cols as usize,
        rows: rows as usize,
    };
    let revision = Arc::new(AtomicU64::new(1));
    let title_state = Arc::new(Mutex::new(TerminalTitleState {
        osc_title: None,
        session_title: clean_optional_text(session_title),
        custom_title: clean_optional_text(custom_title),
        auto_titled,
        ai_refined: false,
        title_detail: clean_optional_text(title_detail),
    }));
    let (pty_write_tx_raw, pty_write_rx) = mpsc::sync_channel::<Vec<u8>>(64);
    let pty_write_tx = Arc::new(Mutex::new(Some(pty_write_tx_raw)));
    let pending_clipboard = Arc::new(Mutex::new(None));
    let suppress_title_events = Arc::new(AtomicBool::new(false));
    let listener = PtyEventListener {
        title_state: title_state.clone(),
        revision: revision.clone(),
        pty_write_tx: pty_write_tx.clone(),
        pending_clipboard: pending_clipboard.clone(),
        replaying,
        shared: Arc::new(Mutex::new(PtyEventState {
            palette,
            ..Default::default()
        })),
        suppress_title_events: suppress_title_events.clone(),
        on_wakeup,
    };
    let term = Term::new(
        term_config_with_scrollback(max_scrollback),
        &dims,
        listener.clone(),
    );
    let state = Arc::new(Mutex::new(TermState {
        term,
        events: listener,
        osc: Default::default(),
        synchronized_output: false,
        pixel_width,
        pixel_height,
        cols: cols as usize,
        rows: rows as usize,
        max_scrollback,
        evicted_lines: 0,
        scroll_region: 0..rows as usize,
        primary_history_before_alt: 0,
        layout_epoch: 0,
        state: AgentState::Starting,
        last_output_at: Instant::now(),
        is_focused: false,
        last_unsubmitted_keystroke_at: None,
        waiting_user_cooldown: false,
        pty_io_revision: 0,
        pty_input_revision: 0,
        pending_inbox_paste: None,
        side_chat_receipt: None,
        triggers: TriggerEngine::default(),
        rewritten_screen_rows: vec![false; rows as usize],
        reset_epoch: 0,
        first_message_sent,
        has_stop_hook,
        explicit_ready: false,
        revalidate_amend_explore: false,
        ctrl_c_interrupt_at: None,
        stop_idle_at: None,
        awaiting_initial_ready: false,
        last_idle_silent: false,
        session_ready_at: None,
        idle_prompt_stable_since: None,
        idle_screen: None,
        idle_since: None,
        main_conversation_id: None,
        active_subagent_ids: HashSet::new(),
        active_subagent_anonymous: 0,
        main_turn_incomplete: false,
        turn_seq: 0,
        deferred_stop_idle_turn: None,
    }));
    TermRuntimeInit {
        title_state,
        pty_write_tx,
        pty_write_rx,
        pending_clipboard,
        state,
        revision,
        suppress_title_events,
    }
}

/// 托管原生交互式 CLI 终端实例（Local portable-pty 或 Hosted arbiter-pty-host + alacritty_terminal）
#[derive(Default)]
struct BusinessPtyGate {
    state: Mutex<BusinessPtyGateState>,
    close_decided: Condvar,
}

#[derive(Default)]
struct BusinessPtyGateState {
    close: PtyCloseState,
    writes: usize,
}

#[derive(Default, PartialEq, Eq)]
enum PtyCloseState {
    #[default]
    Open,
    Preparing,
    Closing,
}

/// Admit a business write without holding any mutex across PTY I/O or callbacks.
struct BusinessPtyWrite<'a>(&'a BusinessPtyGate);

impl<'a> BusinessPtyWrite<'a> {
    fn begin(gate: &'a BusinessPtyGate) -> Result<Self> {
        let mut state = gate
            .close_decided
            .wait_while(gate.state.lock().map_err(|_| anyhow::anyhow!("PTY 写入状态锁异常"))?, |state| {
                state.close == PtyCloseState::Preparing
            })
            .map_err(|_| anyhow::anyhow!("PTY 写入状态锁异常"))?;
        if state.close == PtyCloseState::Closing {
            return Err(PasteInjectError::TerminalExited.into());
        }
        state.writes += 1;
        Ok(Self(gate))
    }
}

impl Drop for BusinessPtyWrite<'_> {
    fn drop(&mut self) {
        if let Ok(mut gate) = self.0.state.lock() {
            gate.writes -= 1;
        }
    }
}

pub struct ManagedTerminal {
    business_pty_gate: Arc<BusinessPtyGate>,
    workspace_id: Mutex<Uuid>,
    terminal_instance_id: Uuid,
    pub agent_name: String,
    pub role: String,
    pub provider_id: String,
    pub provider_name: String,
    cli_version_at_spawn: OnceLock<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    phase_tag: Mutex<Option<String>>,
    phase_tag_migrated: AtomicBool,
    pub cwd: PathBuf,
    pub spawned_unix: u64,
    /// 启动前采集的毫秒级 Unix 时间戳（旧宿主挂接缺省为 0）
    pub spawned_unix_ms: u64,
    /// 是否显式恢复自既有会话（旧宿主挂接缺省为 false）
    pub resumed_from_existing: bool,
    /// 是否在启动时显式指定有效会话 ID 且 Provider 支持按 ID 恢复（旧宿主挂接缺省为 false）
    pub resumed_by_explicit_id: bool,
    pub spawned_at: Instant,
    /// 会话首次创建时间（秒，跨重启保持），仅用于侧栏排序，与 `spawned_unix` 解耦
    pub created_at_unix: u64,
    pub use_first_message_hint: bool,
    first_message_hint: Mutex<String>,
    session_id: Mutex<Option<String>>,
    /// 仅新建 Pi 预分配且尚未确认落盘的 ID 可以按新建契约重启。
    pub(crate) pi_preassigned_pending: AtomicBool,
    /// 宿主脱离期间的同目录活动不可追溯，重挂后仅匹配此后新写入的文件。
    pub(crate) pi_reattached_at_ms: u64,
    /// 同目录未绑定 Pi 曾并存时，本实例之后只接受进程强证据。
    pub(crate) pi_dir_fallback_blocked: AtomicBool,
    title_state: Arc<Mutex<TerminalTitleState>>,
    approval_patterns: Vec<String>,
    backend: TerminalBackend,
    writer: TerminalWriter,
    child_pid: Option<u32>,
    state: Arc<Mutex<TermState>>,
    pty_write_tx: Arc<Mutex<Option<mpsc::SyncSender<Vec<u8>>>>>,
    pending_clipboard: Arc<Mutex<Option<String>>>,
    cached_snapshot: Mutex<Option<Arc<TerminalSnapshot>>>,
    alive: Arc<AtomicBool>,
    detached: Arc<AtomicBool>,
    /// 本终端私密令牌的 SHA-256 哈希（仅内存，不进入 `HostTerminalMeta`）
    caller_token_hash: Mutex<Option<String>>,
    selected: AtomicBool,
    revision: Arc<AtomicU64>,
    suppress_title_events: Arc<AtomicBool>,
    cold_start_timed_out: Arc<AtomicBool>,
    prompts_dir: PathBuf,
    clear_draft_seq: Arc<Mutex<Vec<u8>>>,
    paste_submitting: Arc<AtomicBool>,
    marker_observed_in_grid: Arc<AtomicBool>,
    deferred_user_inputs: Arc<Mutex<Vec<(Vec<u8>, bool, bool)>>>,
    draft_dirty_needs_manual_check: Arc<AtomicBool>,
    last_inject_at: Arc<Mutex<Option<Instant>>>,
}

impl ManagedTerminal {
    pub fn spawn(
        cfg: TerminalSpawnConfig,
        on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Arc<Self>> {
        Self::spawn_with_pixels(cfg, 0, 0, on_wakeup)
    }

    pub fn spawn_with_pixels(
        cfg: TerminalSpawnConfig,
        pixel_width: u16,
        pixel_height: u16,
        on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Arc<Self>> {
        let pty_system = native_pty_system();
        let size = PtySize {
            cols: cfg.cols.max(40),
            rows: cfg.rows.max(12),
            pixel_width,
            pixel_height,
        };
        let pair = pty_system.openpty(size).context("打开本地 PTY 失败")?;

        let launch = resolve_launch_params(&cfg);

        let mut cmd = CommandBuilder::new(&launch.bin);
        cmd.cwd(&launch.cwd);
        for arg in &launch.args {
            cmd.arg(arg);
        }
        // 移除宿主进程继承的旧 ARBITER_*，随后仅保留本次 launch.env 显式注入的项（确保 Hermes 零残留）
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().to_ascii_uppercase().starts_with("ARBITER_") {
                cmd.env_remove(k);
            }
        }
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let spawned_unix_ms = unix_now_ms();
        let spawned_unix = spawned_unix_ms / 1000;
        let spawned_at = Instant::now();

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("启动原生 CLI 进程失败: {}", launch.bin))?;
        let child_pid = child.process_id();
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .context("克隆 PTY Reader 失败")?;
        let writer = pair.master.take_writer().context("获取 PTY Writer 失败")?;

        let alive = Arc::new(AtomicBool::new(true));
        let replaying = Arc::new(AtomicBool::new(false));
        let detached = Arc::new(AtomicBool::new(false));
        let rt = build_term_runtime(
            size,
            DEFAULT_SCROLLBACK_LINES,
            cfg.session_title,
            cfg.custom_title,
            cfg.auto_titled,
            cfg.title_detail,
            cfg.initial_first_message_sent,
            cfg.has_stop_hook,
            replaying,
            cfg.palette,
            on_wakeup.clone(),
        );

        let writer_arc = Arc::new(Mutex::new(writer));
        let terminal_writer = TerminalWriter::Local(writer_arc);
        let _writeback_thread =
            spawn_pty_writeback_thread(terminal_writer.clone(), rt.pty_write_rx);
        let prompts_dir = resolve_prompts_dir(&cfg.env, cfg.workspace_id, None);

        if let Ok(mut state) = rt.state.lock() {
            state.triggers =
                TriggerEngine::new(&cfg.approval_patterns, &[]).with_ready(&cfg.ready_patterns);
            state.awaiting_initial_ready = cfg.provider_id != "shell";
        }

        spawn_pty_output_loop(
            local_pty_receiver(reader),
            TerminalStream::default(),
            rt.state.clone(),
            alive.clone(),
            detached.clone(),
            rt.revision.clone(),
            rt.pty_write_tx.clone(),
            on_wakeup,
        );

        let clean_provider_name =
            clean_provider_display_name(&cfg.provider_id, &cfg.provider_name);
        let clean_model = clean_optional_text(cfg.model);
        let clean_effort = clean_optional_text(cfg.effort);
        let clean_phase_tag = clean_optional_text(cfg.phase_tag);

        Ok(Arc::new(Self {
            business_pty_gate: Arc::default(),
            workspace_id: Mutex::new(cfg.workspace_id),
            terminal_instance_id: cfg.terminal_instance_id.unwrap_or_else(Uuid::new_v4),
            agent_name: cfg.agent_name,
            role: cfg.role,
            provider_id: cfg.provider_id,
            provider_name: clean_provider_name,
            cli_version_at_spawn: OnceLock::new(),
            model: clean_model,
            effort: clean_effort,
            phase_tag: Mutex::new(clean_phase_tag),
            phase_tag_migrated: AtomicBool::new(cfg.phase_tag_migrated),
            cwd: launch.cwd,
            spawned_unix,
            spawned_unix_ms,
            resumed_from_existing: cfg.resumed_from_existing,
            resumed_by_explicit_id: cfg.resumed_by_explicit_id,
            spawned_at,
            created_at_unix: if cfg.created_at_unix == 0 {
                spawned_unix
            } else {
                cfg.created_at_unix
            },
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: Mutex::new(cfg.first_message_hint),
            session_id: Mutex::new(cfg.session_id),
            pi_preassigned_pending: AtomicBool::new(false),
            pi_reattached_at_ms: 0,
            pi_dir_fallback_blocked: AtomicBool::new(false),
            title_state: rt.title_state,
            approval_patterns: cfg.approval_patterns,
            backend: TerminalBackend::Local {
                master: Mutex::new(Some(pair.master)),
                child: Mutex::new(Some(child)),
            },
            writer: terminal_writer,
            child_pid,
            state: rt.state,
            pty_write_tx: rt.pty_write_tx,
            pending_clipboard: rt.pending_clipboard,
            cached_snapshot: Mutex::new(None),
            alive,
            detached,
            selected: AtomicBool::new(false),
            caller_token_hash: Mutex::new(None),
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            paste_submitting: Arc::new(AtomicBool::new(false)),
            marker_observed_in_grid: Arc::new(AtomicBool::new(false)),
            deferred_user_inputs: Arc::new(Mutex::new(Vec::new())),
            draft_dirty_needs_manual_check: Arc::new(AtomicBool::new(false)),
            last_inject_at: Arc::new(Mutex::new(None)),
        }))
    }

    /// 通过 arbiter-pty-host 创建并托管新终端
    pub fn spawn_hosted(
        cfg: TerminalSpawnConfig,
        client: Arc<PtyHostClient>,
        on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Arc<Self>> {
        Self::spawn_hosted_with_pixels(cfg, client, 0, 0, on_wakeup)
    }

    pub fn spawn_hosted_with_pixels(
        cfg: TerminalSpawnConfig,
        client: Arc<PtyHostClient>,
        pixel_width: u16,
        pixel_height: u16,
        on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Arc<Self>> {
        let (cols, rows) = clamp_pty_size(cfg.cols, cfg.rows);
        let launch = resolve_launch_params(&cfg);
        let clean_provider_name =
            clean_provider_display_name(&cfg.provider_id, &cfg.provider_name);
        let clean_model = clean_optional_text(cfg.model);
        let clean_effort = clean_optional_text(cfg.effort);
        let clean_phase_tag = clean_optional_text(cfg.phase_tag);
        let clean_session_title = clean_optional_text(cfg.session_title);
        let clean_custom_title = clean_optional_text(cfg.custom_title);
        let clean_title_detail = clean_optional_text(cfg.title_detail);
        let clean_session_id = clean_optional_text(cfg.session_id);
        let prompts_dir = resolve_prompts_dir(&cfg.env, cfg.workspace_id, None);
        let spawned_at = Instant::now();

        let spawned_unix_ms = unix_now_ms();
        let now_unix = spawned_unix_ms / 1000;
        let initial_created_at = if cfg.created_at_unix == 0 {
            now_unix
        } else {
            cfg.created_at_unix
        };

        let meta = HostTerminalMeta {
            terminal_id: cfg.terminal_instance_id.unwrap_or_else(Uuid::new_v4),
            workspace_id: cfg.workspace_id,
            agent_name: cfg.agent_name.clone(),
            role: cfg.role.clone(),
            provider_id: cfg.provider_id.clone(),
            provider_name: clean_provider_name.clone(),
            cli_version_at_spawn: None,
            cwd: launch.cwd.to_string_lossy().to_string(),
            model: clean_model.clone(),
            phase_tag: clean_phase_tag.clone(),
            session_id: clean_session_id.clone(),
            session_title: clean_session_title.clone(),
            custom_title: clean_custom_title.clone(),
            auto_titled: cfg.auto_titled,
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: cfg.first_message_hint.clone(),
            first_message_sent: cfg.initial_first_message_sent,
            approval_patterns: cfg.approval_patterns.clone(),
            created_at_unix: initial_created_at,
            spawned_unix: now_unix,
            spawned_unix_ms,
            resumed_from_existing: cfg.resumed_from_existing,
            resumed_by_explicit_id: cfg.resumed_by_explicit_id,
            initial_ready_confirmed: Some(cfg.provider_id == "shell"),
        };

        let handle = client.create_terminal_with_pixels(
            CreateTerminalRequest {
                meta,
                bin: launch.bin,
                args: launch.args,
                cwd: launch.cwd.to_string_lossy().to_string(),
                env: launch.env,
                cols,
                rows,
            },
            pixel_width,
            pixel_height,
        )?;
        let host_terminal_id = handle.terminal_id;
        let spawned_unix = if handle.spawned_unix == 0 {
            now_unix
        } else {
            handle.spawned_unix
        };
        let created_at_unix = if cfg.created_at_unix == 0 {
            spawned_unix
        } else {
            cfg.created_at_unix
        };

        let alive = Arc::new(AtomicBool::new(true));
        let replaying = Arc::new(AtomicBool::new(false));
        let detached = Arc::new(AtomicBool::new(false));
        let rt = build_term_runtime(
            PtySize {
                cols,
                rows,
                pixel_width,
                pixel_height,
            },
            DEFAULT_SCROLLBACK_LINES,
            clean_session_title,
            clean_custom_title,
            cfg.auto_titled,
            clean_title_detail,
            cfg.initial_first_message_sent,
            cfg.has_stop_hook,
            replaying,
            cfg.palette,
            on_wakeup.clone(),
        );

        let terminal_writer = TerminalWriter::Hosted {
            terminal_id: host_terminal_id,
            client: client.clone(),
        };
        let _writeback_thread =
            spawn_pty_writeback_thread(terminal_writer.clone(), rt.pty_write_rx);
        if let Ok(mut state) = rt.state.lock() {
            state.triggers =
                TriggerEngine::new(&cfg.approval_patterns, &[]).with_ready(&cfg.ready_patterns);
            state.awaiting_initial_ready = cfg.provider_id != "shell";
        }

        let exit_code = Arc::new(Mutex::new(None));
        spawn_pty_output_loop(
            host_pty_receiver(handle.events, exit_code.clone()),
            TerminalStream::default(),
            rt.state.clone(),
            alive.clone(),
            detached.clone(),
            rt.revision.clone(),
            rt.pty_write_tx.clone(),
            on_wakeup,
        );

        Ok(Arc::new(Self {
            business_pty_gate: Arc::default(),
            workspace_id: Mutex::new(cfg.workspace_id),
            terminal_instance_id: host_terminal_id,
            agent_name: cfg.agent_name,
            role: cfg.role,
            provider_id: cfg.provider_id,
            provider_name: clean_provider_name,
            cli_version_at_spawn: OnceLock::new(),
            model: clean_model,
            effort: clean_effort,
            phase_tag: Mutex::new(clean_phase_tag),
            phase_tag_migrated: AtomicBool::new(cfg.phase_tag_migrated),
            cwd: launch.cwd,
            spawned_unix,
            spawned_unix_ms,
            resumed_from_existing: cfg.resumed_from_existing,
            resumed_by_explicit_id: cfg.resumed_by_explicit_id,
            spawned_at,
            created_at_unix,
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: Mutex::new(cfg.first_message_hint),
            session_id: Mutex::new(clean_session_id),
            pi_preassigned_pending: AtomicBool::new(false),
            pi_reattached_at_ms: 0,
            pi_dir_fallback_blocked: AtomicBool::new(false),
            title_state: rt.title_state,
            approval_patterns: cfg.approval_patterns,
            backend: TerminalBackend::Hosted {
                host_terminal_id,
                client,
                exit_code,
            },
            writer: terminal_writer,
            child_pid: handle.child_pid,
            state: rt.state,
            pty_write_tx: rt.pty_write_tx,
            pending_clipboard: rt.pending_clipboard,
            cached_snapshot: Mutex::new(None),
            alive,
            detached,
            selected: AtomicBool::new(false),
            caller_token_hash: Mutex::new(None),
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            paste_submitting: Arc::new(AtomicBool::new(false)),
            marker_observed_in_grid: Arc::new(AtomicBool::new(false)),
            deferred_user_inputs: Arc::new(Mutex::new(Vec::new())),
            draft_dirty_needs_manual_check: Arc::new(AtomicBool::new(false)),
            last_inject_at: Arc::new(Mutex::new(None)),
        }))
    }

    /// 附着 arbiter-pty-host 中已存在的托管终端并执行静默历史回放
    pub fn attach_hosted(cfg: HostedAttachConfig) -> Result<Arc<Self>> {
        let meta = cfg.info.meta;
        let host_terminal_id = meta.terminal_id;
        let client = cfg.client;
        let handle = client.attach(host_terminal_id)?;
        let events = handle.events;

        let (cols, rows) = match events.recv_timeout(Duration::from_secs(5)) {
            Ok(TerminalStreamEvent::AttachBegin { cols, rows }) => clamp_pty_size(cols, rows),
            Ok(TerminalStreamEvent::Disconnected { reason }) => {
                anyhow::bail!("附着托管终端 {host_terminal_id} 时连接断开: {reason}");
            }
            Ok(other) => {
                let _ = client.detach(host_terminal_id);
                anyhow::bail!("附着托管终端 {host_terminal_id} 收到非预期首帧事件: {other:?}");
            }
            Err(err) => {
                let _ = client.detach(host_terminal_id);
                anyhow::bail!("等待托管终端 {host_terminal_id} AttachBegin 超时或断连: {err}");
            }
        };

        let max_scrollback = if cfg.scrollback_lines == 0 {
            DEFAULT_SCROLLBACK_LINES
        } else {
            cfg.scrollback_lines
        };
        let replaying = Arc::new(AtomicBool::new(true));
        let detached = Arc::new(AtomicBool::new(false));
        let rt = build_term_runtime(
            PtySize {
                cols,
                rows,
                pixel_width: 0,
                pixel_height: 0,
            },
            max_scrollback,
            meta.session_title,
            meta.custom_title,
            meta.auto_titled,
            // 宿主附着协议不携带 title_detail：先留空，由 hub 在附着成功后按持久化记录回填
            None,
            meta.first_message_sent,
            cfg.has_stop_hook,
            replaying.clone(),
            cfg.palette,
            cfg.on_wakeup.clone(),
        );

        let mut stream = TerminalStream::default();
        let mut saw_exited = false;
        let mut replayed_exit_code = None;
        let ready = loop {
            match events.recv_timeout(Duration::from_secs(10)) {
                Ok(TerminalStreamEvent::ReplayData { data, .. }) => {
                    if !data.is_empty()
                        && let Ok(mut guard) = rt.state.lock()
                    {
                        stream.advance(&mut guard, &data, false);
                    }
                }
                Ok(TerminalStreamEvent::AttachReady {
                    child_pid,
                    alive,
                    exit_code,
                    last_output_age_ms,
                    ..
                }) => {
                    break (child_pid, alive, last_output_age_ms, exit_code);
                }
                Ok(TerminalStreamEvent::Exited { exit_code }) => {
                    saw_exited = true;
                    replayed_exit_code = exit_code;
                }
                Ok(TerminalStreamEvent::LiveData(data)) => {
                    if !data.is_empty()
                        && let Ok(mut guard) = rt.state.lock()
                    {
                        stream.advance(&mut guard, &data, false);
                    }
                }
                Ok(TerminalStreamEvent::AttachBegin { .. }) => {}
                Ok(TerminalStreamEvent::Disconnected { reason }) => {
                    anyhow::bail!("重放托管终端 {host_terminal_id} 历史期间连接断开: {reason}");
                }
                Err(err) => {
                    let _ = client.detach(host_terminal_id);
                    anyhow::bail!("等待托管终端 {host_terminal_id} AttachReady 超时或断连: {err}");
                }
            }
        };

        let (ready_child_pid, ready_alive, last_output_age_ms, ready_exit_code) = ready;
        let exit_code = Arc::new(Mutex::new(replayed_exit_code.or(ready_exit_code)));
        let effective_alive = ready_alive && !saw_exited;
        // 静默阶段的同步尾部应在解除 replaying 之前提交，避免重放历史铃响/写回。
        if let Ok(mut guard) = rt.state.lock() {
            stream.advance(&mut guard, &[], true);
        }
        replaying.store(false, Ordering::Release);
        let effective_approval_patterns = if cfg.approval_patterns.is_empty() {
            meta.approval_patterns
        } else {
            cfg.approval_patterns
        };

        {
            let now = Instant::now();
            let restored_last_output_at = now
                .checked_sub(Duration::from_millis(last_output_age_ms))
                .unwrap_or(now);
            if let Ok(mut guard) = rt.state.lock() {
                guard.triggers = TriggerEngine::new(&effective_approval_patterns, &[])
                    .with_ready(&cfg.ready_patterns);
                guard.last_output_at = restored_last_output_at;
                guard.revalidate_amend_explore = effective_alive && cfg.revalidate_amend_explore;
                let lines = screen_lines(&guard.term);
                guard.last_idle_silent = false;
                let approval = effective_alive && guard.triggers.approval_matches(&lines, &[]);
                let is_shell = meta.provider_id == "shell";
                // 三态恢复：进程存活或静默 3.5s 都不等于首次就绪，None 仅凭重放的正向屏显/模式证据放行。
                // 预分配 session_id 与 resume 预置的 first_message_sent 都不是就绪证据。
                guard.awaiting_initial_ready = effective_alive
                    && !is_shell
                    && match meta.initial_ready_confirmed {
                        Some(confirmed) => !confirmed,
                        None => {
                            approval
                                || !(guard
                                    .initial_ready_bracketed_paste_evidence(&meta.provider_id)
                                    || (last_output_age_ms >= 3500
                                        && guard.triggers.tail_has_ready(&lines))
                                    || has_idle_input_prompt(&guard))
                        }
                    };
                guard.explicit_ready = effective_alive;
                guard.state = if !effective_alive {
                    AgentState::Exited
                } else if approval {
                    AgentState::WaitingApproval
                } else if is_shell {
                    // shell 初始保持 Busy，由后台巡检线程按子进程树精确结算 Idle
                    AgentState::Busy
                } else if guard.awaiting_initial_ready {
                    AgentState::Starting
                } else if guard.revalidate_amend_explore || last_output_age_ms < 3500 {
                    AgentState::Busy
                } else {
                    AgentState::Idle
                };
            }
        }

        let alive = Arc::new(AtomicBool::new(effective_alive));
        let terminal_writer = TerminalWriter::Hosted {
            terminal_id: host_terminal_id,
            client: client.clone(),
        };

        if effective_alive {
            let _writeback_thread =
                spawn_pty_writeback_thread(terminal_writer.clone(), rt.pty_write_rx);
            spawn_pty_output_loop(
                host_pty_receiver(events, exit_code.clone()),
                stream,
                rt.state.clone(),
                alive.clone(),
                detached.clone(),
                rt.revision.clone(),
                rt.pty_write_tx.clone(),
                cfg.on_wakeup,
            );
        } else if let Ok(mut tx) = rt.pty_write_tx.lock() {
            let _ = tx.take();
        }

        let cwd = {
            let raw = meta.cwd.trim();
            let path = if raw.is_empty() {
                cfg.fallback_cwd
            } else {
                PathBuf::from(raw)
            };
            arbiter_workspace::strip_windows_verbatim_prefix(path)
        };
        let clean_provider_name =
            clean_provider_display_name(&meta.provider_id, &meta.provider_name);
        let clean_model = clean_optional_text(meta.model);
        let clean_phase_tag = clean_optional_text(meta.phase_tag);
        let clean_session_id = clean_optional_text(meta.session_id);
        let spawned_unix = if meta.spawned_unix == 0 {
            unix_now_secs()
        } else {
            meta.spawned_unix
        };
        let created_at_unix = if meta.created_at_unix == 0 {
            spawned_unix
        } else {
            meta.created_at_unix
        };

        let legacy_meta = meta.initial_ready_confirmed.is_none();
        let prompts_dir = resolve_prompts_dir(&HashMap::new(), meta.workspace_id, Some(&cfg.arbiter_home));
        let spawned_at = Instant::now();

        let term = Arc::new(Self {
            business_pty_gate: Arc::default(),
            workspace_id: Mutex::new(meta.workspace_id),
            terminal_instance_id: host_terminal_id,
            agent_name: meta.agent_name,
            role: meta.role,
            provider_id: meta.provider_id,
            provider_name: clean_provider_name,
            cli_version_at_spawn: meta
                .cli_version_at_spawn
                .map(OnceLock::from)
                .unwrap_or_default(),
            model: clean_model,
            effort: None,
            phase_tag: Mutex::new(clean_phase_tag),
            phase_tag_migrated: AtomicBool::new(false),
            cwd,
            spawned_unix,
            spawned_unix_ms: meta.spawned_unix_ms,
            resumed_from_existing: meta.resumed_from_existing,
            resumed_by_explicit_id: meta.resumed_by_explicit_id,
            spawned_at,
            created_at_unix,
            use_first_message_hint: meta.use_first_message_hint,
            first_message_hint: Mutex::new(meta.first_message_hint),
            session_id: Mutex::new(clean_session_id),
            // Hub 按宿主 UUID 还原预分配及并发标记后才对巡检可见。
            pi_preassigned_pending: AtomicBool::new(false),
            pi_reattached_at_ms: unix_now_ms(),
            pi_dir_fallback_blocked: AtomicBool::new(false),
            title_state: rt.title_state,
            approval_patterns: effective_approval_patterns,
            backend: TerminalBackend::Hosted {
                host_terminal_id,
                client,
                exit_code,
            },
            writer: terminal_writer,
            child_pid: ready_child_pid.or(cfg.info.child_pid),
            state: rt.state,
            pty_write_tx: rt.pty_write_tx,
            pending_clipboard: rt.pending_clipboard,
            cached_snapshot: Mutex::new(None),
            alive,
            detached,
            selected: AtomicBool::new(false),
            caller_token_hash: Mutex::new(None),
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            paste_submitting: Arc::new(AtomicBool::new(false)),
            marker_observed_in_grid: Arc::new(AtomicBool::new(false)),
            deferred_user_inputs: Arc::new(Mutex::new(Vec::new())),
            draft_dirty_needs_manual_check: Arc::new(AtomicBool::new(false)),
            last_inject_at: Arc::new(Mutex::new(None)),
        });
        // 旧记录凭正向证据判定已就绪后回写 Some(true)，下次挂接不再重新推断。
        if legacy_meta && effective_alive && !term.is_awaiting_initial_ready() {
            term.sync_host_meta();
        }
        Ok(term)
    }

    pub fn workspace_id(&self) -> Uuid {
        self.workspace_id
            .lock()
            .map(|g| *g)
            .unwrap_or_else(|e| *e.into_inner())
    }

    pub fn set_workspace_id(&self, ws_id: Uuid) -> bool {
        let changed = {
            let mut g = self
                .workspace_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *g != ws_id {
                *g = ws_id;
                true
            } else {
                false
            }
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn terminal_instance_id(&self) -> Uuid {
        self.terminal_instance_id
    }

    pub fn host_terminal_id(&self) -> Option<Uuid> {
        match &self.backend {
            TerminalBackend::Hosted {
                host_terminal_id, ..
            } => Some(*host_terminal_id),
            TerminalBackend::Local { .. } => None,
        }
    }

    pub fn set_caller_token_hash(&self, hash: Option<String>) {
        if let Ok(mut g) = self.caller_token_hash.lock() {
            *g = hash;
        }
    }

    pub fn caller_token_hash(&self) -> Option<String> {
        self.caller_token_hash.lock().ok().and_then(|g| g.clone())
    }

    /// 升级前拉起的存量终端没有令牌，审批与审查投递都必须 Fail-Closed
    pub fn has_caller_token(&self) -> bool {
        self.caller_token_hash().is_some()
    }

    pub fn is_hosted(&self) -> bool {
        matches!(self.backend, TerminalBackend::Hosted { .. })
    }

    pub fn first_message_sent(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.first_message_sent)
            .unwrap_or(false)
    }

    pub fn first_message_hint(&self) -> String {
        self.first_message_hint
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn approval_patterns(&self) -> &[String] {
        &self.approval_patterns
    }

    pub fn cli_version_at_spawn(&self) -> Option<&str> {
        self.cli_version_at_spawn.get().map(String::as_str)
    }

    pub(crate) fn record_cli_version_at_spawn(&self, version: String) {
        if self.cli_version_at_spawn.set(version).is_ok() && self.is_alive() {
            self.sync_host_meta();
        }
    }

    pub fn to_host_meta(&self) -> Option<HostTerminalMeta> {
        let terminal_id = self.host_terminal_id()?;
        let (session_title, custom_title, auto_titled) = self
            .title_state
            .lock()
            .map(|g| {
                (
                    g.session_title.clone(),
                    g.custom_title.clone(),
                    g.auto_titled,
                )
            })
            .unwrap_or((None, None, false));
        Some(HostTerminalMeta {
            terminal_id,
            workspace_id: self.workspace_id(),
            agent_name: self.agent_name.clone(),
            role: self.role.clone(),
            provider_id: self.provider_id.clone(),
            provider_name: self.provider_name.clone(),
            cli_version_at_spawn: self.cli_version_at_spawn.get().cloned(),
            cwd: self.cwd.to_string_lossy().to_string(),
            model: self.model.clone(),
            phase_tag: self.phase_tag(),
            session_id: self.session_id(),
            session_title,
            custom_title,
            auto_titled,
            use_first_message_hint: self.use_first_message_hint,
            first_message_hint: self.first_message_hint(),
            first_message_sent: self.first_message_sent(),
            approval_patterns: self.approval_patterns.clone(),
            created_at_unix: self.created_at_unix,
            spawned_unix: self.spawned_unix,
            spawned_unix_ms: self.spawned_unix_ms,
            resumed_from_existing: self.resumed_from_existing,
            resumed_by_explicit_id: self.resumed_by_explicit_id,
            initial_ready_confirmed: Some(!self.is_awaiting_initial_ready()),
        })
    }

    pub fn spawned_unix_ms(&self) -> u64 {
        self.spawned_unix_ms
    }

    pub fn resumed_from_existing(&self) -> bool {
        self.resumed_from_existing
    }

    pub fn resumed_by_explicit_id(&self) -> bool {
        self.resumed_by_explicit_id
    }

    pub fn sync_host_meta(&self) {
        if let TerminalBackend::Hosted {
            host_terminal_id,
            client,
            ..
        } = &self.backend
            && let Some(meta) = self.to_host_meta()
        {
            let _ = client.update_meta(*host_terminal_id, meta);
        }
    }

    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    pub fn model(&self) -> Option<String> {
        self.model.clone()
    }

    pub fn effort(&self) -> Option<String> {
        self.effort.clone()
    }

    pub fn phase_tag(&self) -> Option<String> {
        self.phase_tag.lock().ok().and_then(|g| g.clone())
    }

    pub fn phase_tag_migrated(&self) -> bool {
        self.phase_tag_migrated.load(Ordering::Acquire)
    }

    pub fn set_phase_tag_migrated(&self, migrated: bool) -> bool {
        let prev = self.phase_tag_migrated.swap(migrated, Ordering::AcqRel);
        if prev != migrated {
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn is_cold_start_timed_out(&self) -> bool {
        self.cold_start_timed_out.load(Ordering::Acquire)
    }

    pub fn set_cold_start_timed_out(&self, timed_out: bool) -> bool {
        let prev = self.cold_start_timed_out.swap(timed_out, Ordering::AcqRel);
        if prev != timed_out {
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn is_explicit_ready(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.explicit_ready)
            .unwrap_or(false)
    }

    pub fn set_clear_draft_seq(&self, seq: Vec<u8>) {
        if !seq.is_empty()
            && let Ok(mut g) = self.clear_draft_seq.lock()
        {
            *g = seq;
        }
    }

    pub fn is_paste_submitting(&self) -> bool {
        self.paste_submitting.load(Ordering::Acquire)
    }

    /// 当前终端是否存在正在进行的收件箱写入或待确认回执，供调度与强发预检统一判断。
    pub fn has_active_inbox_write_blocker(&self) -> bool {
        if self.paste_submitting.load(Ordering::Acquire) {
            return true;
        }
        self.state
            .lock()
            .map(|g| g.pending_inbox_paste.is_some() || g.side_chat_receipt.is_some())
            .unwrap_or(true)
    }

    pub fn max_scrollback(&self) -> usize {
        self.state
            .lock()
            .map(|st| st.max_scrollback)
            .unwrap_or(DEFAULT_SCROLLBACK_LINES)
    }

    pub fn clear_cached_snapshot(&self) {
        if let Ok(mut cache) = self.cached_snapshot.lock() {
            *cache = None;
        }
    }

    /// 动态调整终端回滚上限（用于前台 5,000 行与后台非活跃 500 行切换）
    pub fn set_scrollback_limit(&self, new_limit: usize) {
        struct SuppressTitleGuard<'a>(&'a AtomicBool);
        impl Drop for SuppressTitleGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }

        {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            if st.max_scrollback == new_limit {
                return;
            }
            let in_alt = st.term.mode().contains(TermMode::ALT_SCREEN);
            let before_hist = if in_alt {
                st.primary_history_before_alt
            } else {
                st.term.grid().history_size()
            };

            self.suppress_title_events.store(true, Ordering::Release);
            let _guard = SuppressTitleGuard(&self.suppress_title_events);
            st.term.set_options(term_config_with_scrollback(new_limit));
            drop(_guard);

            st.max_scrollback = new_limit;
            let after_hist = before_hist.min(new_limit);
            st.evicted_lines = st
                .evicted_lines
                .saturating_add(before_hist.saturating_sub(after_hist) as u64);
            if in_alt {
                st.primary_history_before_alt = after_hist;
            }
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        self.clear_cached_snapshot();
    }

    pub fn last_inject_elapsed_ms(&self) -> Option<u64> {
        self.last_inject_at
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|ts| Instant::now().saturating_duration_since(ts).as_millis() as u64)
    }

    pub fn is_marker_observed_in_grid(&self) -> bool {
        self.marker_observed_in_grid.load(Ordering::Acquire)
    }

    pub fn deferred_user_inputs_len(&self) -> usize {
        self.deferred_user_inputs
            .lock()
            .map(|g| g.len())
            .unwrap_or(0)
    }

    pub fn is_draft_dirty_needs_manual_check(&self) -> bool {
        self.draft_dirty_needs_manual_check.load(Ordering::Acquire)
    }

    /// 显式解除终端草稿脏锁定（仅人工确认或重启时调用，严禁普通键盘输入自动触发）
    pub fn clear_draft_dirty_lock(&self) -> bool {
        let prev = self
            .draft_dirty_needs_manual_check
            .swap(false, Ordering::AcqRel);
        if prev {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        prev
    }

    pub fn set_phase_tag(&self, tag: Option<String>) -> bool {
        let clean = clean_optional_text(tag);
        let changed = if let Ok(mut g) = self.phase_tag.lock()
            && *g != clean
        {
            *g = clean;
            true
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn last_output_at(&self) -> Instant {
        self.state
            .lock()
            .map(|g| g.last_output_at)
            .unwrap_or_else(|_| Instant::now())
    }

    pub fn session_id(&self) -> Option<String> {
        self.session_id.lock().ok().and_then(|g| g.clone())
    }

    pub fn pi_preassigned_pending(&self) -> bool {
        self.pi_preassigned_pending.load(Ordering::Relaxed)
    }

    pub fn set_session_id(&self, sid: Option<String>) -> bool {
        let clean = clean_optional_text(sid);
        let changed = if let Ok(mut g) = self.session_id.lock()
            && *g != clean
        {
            *g = clean;
            true
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn display_title(&self) -> String {
        self.resolved_session_title()
            .unwrap_or_else(|| self.agent_name.clone())
    }

    pub fn resolved_session_title(&self) -> Option<String> {
        let title = self.title_state.lock().ok()?;
        [&title.custom_title, &title.session_title, &title.osc_title]
            .into_iter()
            .filter_map(Option::as_deref)
            .find(|title| !title.trim().is_empty())
            .map(str::to_owned)
    }

    pub fn session_title(&self) -> Option<String> {
        self.title_state
            .lock()
            .ok()
            .and_then(|g| g.session_title.clone())
    }

    pub fn set_session_title(&self, title: Option<String>) -> bool {
        self.write_session_title(title, false, false)
    }

    /// 人工显式改名：允许覆盖已有中文或 AI 提炼标题。
    pub fn set_explicit_session_title(&self, title: Option<String>) -> bool {
        self.write_session_title(title, true, false)
    }

    pub fn set_ai_refined_session_title(&self, title: &str) -> bool {
        self.write_session_title(Some(title.to_string()), false, true)
    }

    fn write_session_title(&self, title: Option<String>, explicit: bool, mark_ai: bool) -> bool {
        let clean = clean_optional_text(title);
        if mark_ai && clean.is_none() {
            return false;
        }
        let changed = if let Ok(mut g) = self.title_state.lock() {
            // 后台探针不得用纯英文覆盖已有中文或 AI 提炼标题。
            if !explicit && !mark_ai && blocks_non_cjk_title_probe(&g, clean.as_deref()) {
                return false;
            }
            let next_ai = if mark_ai {
                true
            } else if explicit || clean.as_deref().is_some_and(contains_cjk) {
                false
            } else {
                g.ai_refined
            };
            if g.session_title == clean
                && g.ai_refined == next_ai
                && !(explicit && g.title_detail.is_some())
            {
                false
            } else {
                g.session_title = clean;
                g.ai_refined = next_ai;
                // 显式改名（含与当前短标题同名）或标题变更后，旧自动标题的完整详情已不匹配，统一清理
                g.title_detail = None;
                true
            }
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn auto_titled(&self) -> bool {
        self.title_state
            .lock()
            .ok()
            .map(|g| g.auto_titled)
            .unwrap_or(false)
    }

    /// 设置由 Arbiter 自动生成的会话标题（标记 auto_titled 防止后台探针覆写回英文）
    pub fn set_auto_session_title(&self, title: String) -> bool {
        self.set_auto_session_title_with_detail(title, None)
    }

    /// 设置由 Arbiter 自动生成的会话标题与完整标题详情（标记 auto_titled 防止后台探针覆写回英文）
    pub fn set_auto_session_title_with_detail(
        &self,
        title: String,
        title_detail: Option<String>,
    ) -> bool {
        let clean = title.trim().to_string();
        if clean.is_empty() {
            return false;
        }
        let clean_detail = clean_optional_text(title_detail);
        let changed = if let Ok(mut g) = self.title_state.lock() {
            let changed = g.session_title.as_deref() != Some(clean.as_str())
                || !g.auto_titled
                || g.ai_refined
                || g.title_detail != clean_detail;
            if changed {
                g.session_title = Some(clean);
                g.auto_titled = true;
                g.ai_refined = false;
                g.title_detail = clean_detail;
            }
            changed
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn custom_title(&self) -> Option<String> {
        self.title_state
            .lock()
            .ok()
            .and_then(|g| g.custom_title.clone())
    }

    /// 自动标题对应的完整标题详情（侧栏 Tooltip 用；手改标题后自动清理）
    pub fn title_detail(&self) -> Option<String> {
        self.title_state
            .lock()
            .ok()
            .and_then(|g| g.title_detail.clone())
    }

    /// 回填/更新运行态完整标题详情（宿主附着后从持久化记录回填用，不进入 arbiter-pty-host 协议）
    pub fn set_title_detail(&self, detail: Option<String>) -> bool {
        let clean = clean_optional_text(detail);
        let changed = if let Ok(mut g) = self.title_state.lock() {
            if g.title_detail == clean {
                false
            } else {
                g.title_detail = clean;
                true
            }
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// 设置或清除手改标题（`None` 表示恢复跟随会话自动命名），并清理完整标题详情
    pub fn set_custom_title(&self, title: Option<String>) -> bool {
        let clean = clean_optional_text(title);
        let changed = if let Ok(mut g) = self.title_state.lock() {
            let clear_auto = clean.is_none() && g.auto_titled;
            if g.custom_title != clean || clear_auto || g.title_detail.is_some() {
                g.custom_title = clean;
                if clear_auto {
                    g.auto_titled = false;
                }
                g.title_detail = None;
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
            self.sync_host_meta();
            true
        } else {
            false
        }
    }

    pub fn is_focused(&self) -> bool {
        self.state.lock().map(|g| g.is_focused).unwrap_or(false)
    }

    pub fn is_selected(&self) -> bool {
        self.selected.load(Ordering::Relaxed)
    }

    pub fn set_selected(&self, selected: bool) {
        self.selected.store(selected, Ordering::Relaxed);
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn exit_code(&self) -> Option<i32> {
        if self.is_alive() {
            return None;
        }
        match &self.backend {
            TerminalBackend::Local { child, .. } => {
                let mut child = child.lock().ok()?;
                let status = child.as_mut()?.try_wait().ok()??;
                i32::try_from(status.exit_code()).ok()
            }
            TerminalBackend::Hosted { exit_code, .. } => *exit_code.lock().ok()?,
        }
    }

    pub fn agent_state(&self) -> AgentState {
        self.state
            .lock()
            .map(|g| g.state)
            .unwrap_or(AgentState::Exited)
    }

    /// Called under the workspace lock. An admitted write counts as running even
    /// before I/O completes; closing prevents any later admissions.
    pub(crate) fn try_prepare_close(&self, include_running: bool) -> Option<bool> {
        let mut gate = self.business_pty_gate.state.lock().ok()?;
        let state = self.state.lock().ok()?;
        let running = !matches!(state.state, AgentState::Idle | AgentState::Exited)
            || gate.writes != 0
            || (state.state != AgentState::Exited
                && self.paste_submitting.load(Ordering::Acquire));
        if gate.close != PtyCloseState::Open || (running && !include_running) {
            return None;
        }
        gate.close = PtyCloseState::Preparing;
        Some(running)
    }

    pub(crate) fn finish_close_preparation(&self, committed: bool) {
        if let Ok(mut gate) = self.business_pty_gate.state.lock() {
            if committed {
                gate.close = PtyCloseState::Closing;
            } else if gate.close == PtyCloseState::Preparing {
                gate.close = PtyCloseState::Open;
            }
            self.business_pty_gate.close_decided.notify_all();
        }
    }

    /// 回滚未提交的关闭准备（`Preparing`/`Closing` 均恢复为 `Open` 并唤醒等待中的写入），
    /// 仅用于整批关闭在停机确认失败或提交前失败时，让终端可再次关闭。
    pub(crate) fn abort_close_preparation(&self) {
        if let Ok(mut gate) = self.business_pty_gate.state.lock() {
            if gate.close != PtyCloseState::Open {
                gate.close = PtyCloseState::Open;
            }
            self.business_pty_gate.close_decided.notify_all();
        }
    }

    pub fn is_awaiting_initial_ready(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.awaiting_initial_ready)
            .unwrap_or(false)
    }

    pub fn is_last_idle_silent(&self) -> bool {
        self.state.lock().map(|g| g.last_idle_silent).unwrap_or(false)
    }

    /// 判定当前终端是否处于审批等待态或尾屏可见权限/信任审批弹窗。
    pub fn has_approval_visible_or_waiting(&self) -> bool {
        let Ok(guard) = self.state.lock() else {
            return false;
        };
        if guard.state == AgentState::WaitingApproval {
            return true;
        }
        if guard.state == AgentState::Exited || self.provider_id == "shell" {
            return false;
        }
        let lines = screen_lines(&guard.term);
        guard.triggers.tail_has_approval(&lines)
    }

    /// 在冷启动超时后经用户显式点击「一键立即发送」原子确认就绪：
    /// 锁内复核终端存活且无审批弹窗，清标转入静音 `Idle`；调用方须在释放 Hub 锁后调用 `sync_host_meta()`。
    pub fn confirm_cold_start_ready_for_manual_delivery(&self) -> Result<bool> {
        let mut guard = self
            .state
            .lock()
            .map_err(|e| anyhow::anyhow!("终端状态锁异常: {e}"))?;
        if !self.is_alive() || guard.state == AgentState::Exited {
            anyhow::bail!("终端 @{} 已退出，无法确认冷启动就绪", self.agent_name);
        }
        let lines = screen_lines(&guard.term);
        let approval_visible = guard.state == AgentState::WaitingApproval
            || (self.provider_id != "shell" && guard.triggers.tail_has_approval(&lines));
        if approval_visible {
            anyhow::bail!(
                "终端 @{} 当前存在权限/信任审批弹窗，请先在终端内完成确认后再发送",
                self.agent_name
            );
        }
        if !guard.awaiting_initial_ready {
            self.cold_start_timed_out.store(false, Ordering::Release);
            return Ok(false);
        }
        if !self.cold_start_timed_out.load(Ordering::Acquire) {
            anyhow::bail!("终端 @{} 正在冷启动初始化中，请等待就绪后再发送", self.agent_name);
        }
        guard.state = AgentState::Idle;
        guard.awaiting_initial_ready = false;
        guard.explicit_ready = true;
        guard.last_idle_silent = true;
        guard.session_ready_at = None;
        guard.idle_prompt_stable_since = None;
        guard.ctrl_c_interrupt_at = None;
        guard.stop_idle_at = None;
        guard.revalidate_amend_explore = false;
        guard.deferred_stop_idle_turn = None;
        guard.main_turn_incomplete = false;
        self.cold_start_timed_out.store(false, Ordering::Release);
        if !guard.has_stop_hook && self.provider_id != "shell" {
            guard.triggers.snapshot_current_approval_baseline(&lines);
            guard.idle_screen = Some(lines);
            guard.idle_since = Some(Instant::now());
        }
        drop(guard);
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// SessionStart 静音就绪：只记时刻并清零旧回合追踪态，由 `try_settle_idle` 路径 A 经防抖和弹窗检查后结算，不置 `stop_idle_at`。
    pub fn mark_session_start_ready(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.session_ready_at = Some(Instant::now());
            guard.clear_turn_tracking_state();
        }
    }

    /// 登记或更新当前终端的主会话 ID（空串忽略）。
    pub fn register_main_conversation(&self, conv_id: &str) {
        let trimmed = conv_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.main_conversation_id = Some(trimmed.to_string());
        }
    }

    /// 记录主会话未完全空闲（如 Antigravity Stop 载荷含 `fullyIdle: false` / `running` 等），阻断 5s 常规兜底提前判闲。
    pub fn record_main_turn_incomplete(&self, incoming_conversation_id: Option<&str>) {
        let mut changed = false;
        let mut cleared_ready = false;
        if let Ok(mut guard) = self.state.lock() {
            if guard.state == AgentState::Exited {
                return;
            }
            if !guard.matches_main_conversation(incoming_conversation_id) {
                return;
            }
            guard.main_turn_incomplete = true;
            guard.deferred_stop_idle_turn = None;
            guard.last_output_at = Instant::now();
            guard.stop_idle_at = None;
            guard.idle_prompt_stable_since = None;
            if guard.state != AgentState::WaitingApproval {
                changed = guard.state != AgentState::Busy;
                guard.state = AgentState::Busy;
                guard.idle_screen = None;
                guard.idle_since = None;
                guard.explicit_ready = true;
                cleared_ready = guard.awaiting_initial_ready;
                guard.awaiting_initial_ready = false;
                guard.last_idle_silent = false;
                self.cold_start_timed_out.store(false, Ordering::Release);
            }
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        if cleared_ready {
            self.sync_host_meta();
        }
    }

    /// 记录活跃子 Agent 启动（如 Claude `SubagentStart`）。
    pub fn record_subagent_start(&self, subagent_id: Option<&str>) {
        let mut changed = false;
        let mut cleared_ready = false;
        if let Ok(mut guard) = self.state.lock() {
            if guard.state == AgentState::Exited {
                return;
            }
            if let Some(id) = subagent_id.map(str::trim).filter(|s| !s.is_empty()) {
                guard.active_subagent_ids.insert(id.to_string());
            } else {
                guard.active_subagent_anonymous = guard.active_subagent_anonymous.saturating_add(1);
            }
            guard.last_output_at = Instant::now();
            guard.stop_idle_at = None;
            guard.idle_prompt_stable_since = None;
            if guard.state != AgentState::WaitingApproval {
                changed = guard.state != AgentState::Busy;
                guard.state = AgentState::Busy;
                guard.idle_screen = None;
                guard.idle_since = None;
                guard.explicit_ready = true;
                cleared_ready = guard.awaiting_initial_ready;
                guard.awaiting_initial_ready = false;
                guard.last_idle_silent = false;
                self.cold_start_timed_out.store(false, Ordering::Release);
            }
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        if cleared_ready {
            self.sync_host_meta();
        }
    }

    /// 记录活跃子 Agent 停止（如 Claude `SubagentStop`）；若计数归零且命中同回合延后 Stop 令牌，立即复核屏幕并按需结算 `Idle`（返回 `true` 表示本次已直接结算为 `Idle`）。
    pub fn record_subagent_stop(&self, subagent_id: Option<&str>) -> bool {
        let mut settled_idle = false;
        let mut changed = false;
        let mut cleared_ready = false;
        if let Ok(mut guard) = self.state.lock() {
            if guard.state == AgentState::Exited {
                return false;
            }
            if let Some(id) = subagent_id.map(str::trim).filter(|s| !s.is_empty()) {
                if !guard.active_subagent_ids.remove(id) && guard.active_subagent_anonymous > 0 {
                    guard.active_subagent_anonymous -= 1;
                }
            } else if guard.active_subagent_anonymous > 0 {
                guard.active_subagent_anonymous -= 1;
            } else if guard.active_subagent_ids.len() == 1 {
                guard.active_subagent_ids.clear();
            }
            guard.last_output_at = Instant::now();

            if !guard.has_active_subagents()
                && guard.deferred_stop_idle_turn == Some(guard.turn_seq)
                && !guard.main_turn_incomplete
                && guard.state == AgentState::Busy
            {
                let lines = screen_lines(&guard.term);
                if guard.triggers.tail_has_approval(&lines) {
                    guard.state = AgentState::WaitingApproval;
                    guard.deferred_stop_idle_turn = None;
                    changed = true;
                } else if !has_active_background_work_on_screen(&guard, &lines) {
                    cleared_ready = guard.awaiting_initial_ready;
                    guard.state = AgentState::Idle;
                    guard.awaiting_initial_ready = false;
                    guard.last_idle_silent = false;
                    guard.explicit_ready = true;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                    guard.session_ready_at = None;
                    guard.idle_prompt_stable_since = None;
                    guard.ctrl_c_interrupt_at = None;
                    guard.revalidate_amend_explore = false;
                    guard.deferred_stop_idle_turn = None;
                    guard.last_output_at = Instant::now();
                    guard.stop_idle_at = Some(Instant::now());
                    settled_idle = true;
                    changed = true;
                }
            }
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        if cleared_ready {
            self.sync_host_meta();
        }
        settled_idle
    }

    /// 原子应用 Stop Hook 的 Idle：核验主会话 ID，尾屏 20 行仍有审批弹窗转 `WaitingApproval`，
    /// 若存在活跃子 Agent 或活跃后台屏显则记录同回合延后复核令牌保持 `Busy`，否则直接转 `Idle`（不查 `no_children`）并置 `stop_idle_at`。
    pub fn apply_stop_idle_hook(&self, incoming_conversation_id: Option<&str>) -> bool {
        let (applied, changed, cleared_ready) = {
            let Ok(mut guard) = self.state.lock() else {
                return false;
            };
            if guard.state == AgentState::Exited {
                return false;
            }
            if !guard.matches_main_conversation(incoming_conversation_id) {
                return false;
            }
            guard.main_turn_incomplete = false;
            let lines = screen_lines(&guard.term);
            if guard.triggers.tail_has_approval(&lines) {
                guard.deferred_stop_idle_turn = None;
                let prev = guard.state;
                guard.state = AgentState::WaitingApproval;
                (false, prev != AgentState::WaitingApproval, false)
            } else if guard.has_active_subagents()
                || has_active_background_work_on_screen(&guard, &lines)
            {
                guard.deferred_stop_idle_turn = Some(guard.turn_seq);
                guard.last_output_at = Instant::now();
                guard.stop_idle_at = None;
                guard.idle_prompt_stable_since = None;
                let prev = guard.state;
                if guard.state != AgentState::WaitingApproval {
                    guard.state = AgentState::Busy;
                    guard.idle_screen = None;
                    guard.idle_since = None;
                }
                (false, prev != guard.state, false)
            } else {
                let cleared_ready = guard.awaiting_initial_ready;
                guard.state = AgentState::Idle;
                guard.awaiting_initial_ready = false;
                guard.last_idle_silent = false;
                guard.explicit_ready = true;
                self.cold_start_timed_out.store(false, Ordering::Release);
                guard.session_ready_at = None;
                guard.idle_prompt_stable_since = None;
                guard.ctrl_c_interrupt_at = None;
                guard.revalidate_amend_explore = false;
                guard.deferred_stop_idle_turn = None;
                guard.last_output_at = Instant::now();
                guard.stop_idle_at = Some(Instant::now());
                (true, true, cleared_ready)
            }
        };
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        if cleared_ready {
            self.sync_host_meta();
        }
        applied
    }

    pub fn set_explicit_state(&self, new_state: AgentState) {
        self.set_explicit_state_with_turn(new_state, false);
    }

    pub fn set_explicit_state_with_turn(&self, new_state: AgentState, new_turn: bool) {
        let mut cleared_ready = false;
        if let Ok(mut guard) = self.state.lock() {
            if guard.state == AgentState::WaitingApproval && new_state != AgentState::WaitingApproval {
                let lines = screen_lines(&guard.term);
                guard.triggers.approval_matches(&lines, &[]);
                guard.rewritten_screen_rows.fill(false);
            }
            guard.state = new_state;
            guard.idle_screen = None;
            guard.idle_since = None;
            match new_state {
                AgentState::Starting => {
                    guard.explicit_ready = false;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                }
                AgentState::Busy => {
                    guard.explicit_ready = true;
                    guard.last_output_at = Instant::now();
                    guard.stop_idle_at = None;
                    // PreToolUse/PostToolUse 等真实 Turn 信号才算首次就绪完成
                    cleared_ready = guard.awaiting_initial_ready;
                    guard.awaiting_initial_ready = false;
                    guard.last_idle_silent = false;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                    guard.idle_prompt_stable_since = None;
                    // 仅真正新回合清零 ctrl_c_interrupt_at（由 advance_new_turn 统一收口）；迟到 PostToolUse/PreToolUse 保活仅刷新静默计时
                    if new_turn {
                        guard.advance_new_turn();
                    }
                }
                AgentState::Idle => {
                    guard.revalidate_amend_explore = false;
                    guard.explicit_ready = true;
                    guard.last_output_at = Instant::now();
                    guard.ctrl_c_interrupt_at = None;
                    guard.main_turn_incomplete = false;
                    guard.deferred_stop_idle_turn = None;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                }
                AgentState::Exited => {
                    guard.clear_turn_tracking_state();
                }
                AgentState::WaitingApproval => {}
            }
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        if cleared_ready {
            self.sync_host_meta();
        }
    }

    /// 泛化非 `NotifyState` IPC 活跃保活：Stop-Hook 终端仅在已为 `Busy` 时刷新时间戳，无 Hook 非 `shell` 终端保活并在 `Idle` 时切回 `Busy`
    pub fn touch_ipc_activity(&self) {
        if self.provider_id == "shell" {
            return;
        }
        let mut state_changed = false;
        if let Ok(mut guard) = self.state.lock() {
            if matches!(guard.state, AgentState::Exited | AgentState::WaitingApproval) {
                return;
            }
            if guard.has_stop_hook {
                if guard.state == AgentState::Busy {
                    guard.last_output_at = Instant::now();
                }
            } else {
                // 结算 Idle 后 3s 内的尾随协同命令不得把刚结束的 Turn 拉回 Busy。
                if guard.state == AgentState::Idle
                    && guard.idle_since.is_some_and(|at| at.elapsed() < Duration::from_secs(3))
                {
                    return;
                }
                guard.last_output_at = Instant::now();
                if guard.state == AgentState::Idle {
                    guard.state = AgentState::Busy;
                    guard.idle_screen = None;
                    guard.idle_since = None;
                    guard.ctrl_c_interrupt_at = None;
                    guard.stop_idle_at = None;
                    state_changed = true;
                }
            }
        }
        if state_changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 记录 Stop Hook 上报 `Idle` 时间戳并清零 `Ctrl+C` 中断标记
    pub fn mark_stop_idle(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.explicit_ready = true;
            guard.stop_idle_at = Some(Instant::now());
            guard.ctrl_c_interrupt_at = None;
            self.cold_start_timed_out.store(false, Ordering::Release);
        }
    }

    /// 判定是否仍处于 Stop-Hook 上报 `Idle` 后的 1s 防抢跑缓冲期内
    pub fn is_in_stop_idle_grace(&self) -> bool {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.stop_idle_at)
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(1))
    }

    pub fn set_focused(&self, focused: bool) {
        let mut changed = false;
        if let Ok(mut guard) = self.state.lock()
            && guard.is_focused != focused
        {
            guard.is_focused = focused;
            if !focused {
                guard.waiting_user_cooldown = false;
            }
            if guard.term.mode().contains(TermMode::FOCUS_IN_OUT)
                && self.is_alive()
                && !self.detached.load(Ordering::Acquire)
            {
                let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
                guard.events.try_send_pty(report.to_vec());
            }
            changed = true;
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn set_waiting_cooldown(&self, waiting: bool) {
        let mut changed = false;
        if let Ok(mut guard) = self.state.lock()
            && guard.waiting_user_cooldown != waiting
        {
            guard.waiting_user_cooldown = waiting;
            changed = true;
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn is_waiting_cooldown(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.waiting_user_cooldown)
            .unwrap_or(false)
    }

    /// 决策 1：若当前 UI 焦点在该终端，且最近 10 秒内存在未提交回车的按键，则处于保护期
    pub fn is_in_user_typing_cooldown(&self) -> bool {
        let Ok(guard) = self.state.lock() else {
            return false;
        };
        if !guard.is_focused {
            return false;
        }
        match guard.last_unsubmitted_keystroke_at {
            Some(ts) => ts.elapsed() < Duration::from_secs(10),
            None => false,
        }
    }

    /// 判定终端当前是否处于备用屏（全屏 TUI），仅读取当前终端模式。
    pub fn is_in_alt_screen(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.term.mode().contains(TermMode::ALT_SCREEN))
            .unwrap_or(false)
    }

    /// 判定运行中的 AI 终端是否可自动直投：已开启括号粘贴、非备用屏且非 `shell`。
    pub fn can_auto_direct_deliver_while_busy(&self) -> bool {
        self.state
            .lock()
            .map(|g| self.auto_direct_deliver_allowed_in(&g))
            .unwrap_or(false)
    }

    /// 持锁内复核版本，供 `try_inject_bracketed_paste` 在已持有 `self.state` 锁时复用。
    fn auto_direct_deliver_allowed_in(&self, guard: &TermState) -> bool {
        self.provider_id != "shell" && guard.has_main_screen_bracketed_paste()
    }

    /// 根据静默时间、终端提示符及可用的进程采样恢复空闲状态。
    pub fn try_settle_idle(&self, sys: Option<&System>, silence_ms: u64) -> bool {
        if !self.is_alive() {
            return false;
        }
        let no_children = sys.is_some_and(|sys| !self.has_active_children(sys));
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        if !matches!(guard.state, AgentState::Busy | AgentState::Starting) {
            guard.idle_prompt_stable_since = None;
            if guard.state == AgentState::Idle {
                guard.revalidate_amend_explore = false;
            }
            return false;
        }
        let elapsed = guard.last_output_at.elapsed();
        let awaiting = guard.awaiting_initial_ready;
        let lines = screen_lines(&guard.term);
        let approval_visible =
            self.provider_id != "shell" && guard.triggers.tail_has_approval(&lines);
        let active_work_visible =
            self.provider_id != "shell" && has_active_background_work_on_screen(&guard, &lines);
        let prompt_visible = !approval_visible
            && !active_work_visible
            && has_idle_input_prompt_with_lines(&guard, &lines);
        // 稳定计时忽略欢迎页扫光等动画：只看提示符是否持续在场
        if prompt_visible {
            guard.idle_prompt_stable_since.get_or_insert_with(Instant::now);
        } else {
            guard.idle_prompt_stable_since = None;
        }
        let stable = guard
            .idle_prompt_stable_since
            .map_or(Duration::ZERO, |at| at.elapsed());
        let no_typing = guard
            .last_unsubmitted_keystroke_at
            .is_none_or(|ts| ts.elapsed() >= Duration::from_secs(10));
        let positive_initial_ready = (guard
            .initial_ready_bracketed_paste_evidence(&self.provider_id)
            && elapsed >= Duration::from_millis(1200))
            || (elapsed >= Duration::from_millis(3500) && guard.triggers.tail_has_ready(&lines))
            || stable >= Duration::from_millis(1500);
        // 路径 A：显式 SessionStart 短防抖后静音结算，不依赖提示符与键入冷却
        let path_a = self.provider_id != "shell"
            && !approval_visible
            && !active_work_visible
            && (guard.state == AgentState::Starting
                || (guard.state == AgentState::Busy
                    && awaiting
                    && !guard.has_active_subagents()
                    && !guard.main_turn_incomplete))
            && guard
                .session_ready_at
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(400));
        let mut ctrl_c_settled = false;
        let mut deferred_stop_settled = false;
        let settled = if path_a {
            true
        } else if self.provider_id == "shell" {
            no_children && elapsed >= Duration::from_millis(silence_ms)
        } else if guard.state == AgentState::Starting {
            // 路径 B：仅正向证据才放行（取消无证据 3.5s 纯静默），慢启动维持 Starting
            !approval_visible && !active_work_visible && positive_initial_ready
        } else {
            // Busy 态严格按 5 级优先顺序判定（覆盖全部 15 款 Agent 及重挂探索终端）：
            // ① approval_visible 阻断
            if approval_visible {
                false
            } else {
                // ② ctrl_c_interrupt_at 先于 has_active_subagents 与 main_turn_incomplete 判定
                let ctrl_c_ready = guard.ctrl_c_interrupt_at.is_some_and(|ctrl_c_ts| {
                    let no_typing_after_ctrl_c = guard
                        .last_unsubmitted_keystroke_at
                        .is_none_or(|ts| ts <= ctrl_c_ts || ts.elapsed() >= Duration::from_secs(10));
                    !active_work_visible
                        && no_typing_after_ctrl_c
                        && stable > Duration::ZERO
                        && ctrl_c_ts.elapsed() >= Duration::from_secs(3)
                        && elapsed >= Duration::from_secs(3)
                });
                if ctrl_c_ready {
                    ctrl_c_settled = true;
                    true
                } else if active_work_visible
                    || guard.has_active_subagents()
                    || guard.main_turn_incomplete
                {
                    // ③ 存在活跃后台屏显、活跃子 Agent 或主回合未完成信号时阻断常规兜底
                    false
                } else if guard.has_stop_hook
                    && guard.deferred_stop_idle_turn == Some(guard.turn_seq)
                    && elapsed >= Duration::from_millis(400)
                {
                    // ④ 同回合延后 Stop 复核通过（不查 no_children 以兼容常驻 MCP）
                    deferred_stop_settled = true;
                    true
                } else if guard.revalidate_amend_explore && !awaiting {
                    // ⑤-R 重挂探索常规兜底（排在 ①审批 ②Ctrl+C ③活跃阻断 ④同回合延后Stop 之后）
                    let known_process = self.child_pid.is_some_and(|pid| {
                        sys.is_some_and(|sys| sys.process(Pid::from_u32(pid)).is_some())
                    });
                    known_process
                        && no_children
                        && !guard.synchronized_output
                        && ((!guard.has_stop_hook && elapsed >= Duration::from_secs(15))
                            || (elapsed >= Duration::from_millis(silence_ms)
                                && has_restored_explore_idle_prompt(&guard)))
                } else if awaiting {
                    // ⑤-I 首次就绪前 Busy（如冷启动确认信任弹窗后）：在通过 ①~④ 阻断/恢复/复核后沿用正向就绪判定
                    positive_initial_ready
                } else if guard.has_stop_hook {
                    // ⑤-A 有 Stop Hook 正常 Busy 5s 须满足 no_children
                    no_typing
                        && stable > Duration::ZERO
                        && no_children
                        && (elapsed >= Duration::from_secs(5) || stable >= Duration::from_secs(5))
                } else {
                    // ⑤-B 无 Stop Hook 12 款 Agent：取消无条件 30s 强切；
                    // 无子孙进程 3s/15s；有活跃子孙进程须干净提示符稳定 >=15s 且静默 >=30s 且无同步输出与键入保护
                    (no_children
                        && ((elapsed >= Duration::from_secs(3)
                            && !guard.synchronized_output
                            && no_typing
                            && prompt_visible)
                            || elapsed >= Duration::from_secs(15)))
                        || (prompt_visible
                            && stable >= Duration::from_secs(15)
                            && elapsed >= Duration::from_secs(30)
                            && !guard.synchronized_output
                            && no_typing)
                }
            }
        };
        if settled {
            // 首次就绪结算为静音 ColdStartReady，其余为 TurnIdle
            let cold_start = awaiting;
            guard.state = AgentState::Idle;
            guard.revalidate_amend_explore = false;
            guard.explicit_ready = true;
            self.cold_start_timed_out.store(false, Ordering::Release);
            guard.ctrl_c_interrupt_at = None;
            guard.awaiting_initial_ready = false;
            guard.last_idle_silent = cold_start;
            guard.session_ready_at = None;
            guard.deferred_stop_idle_turn = None;
            if ctrl_c_settled {
                guard.clear_turn_tracking_state();
            } else {
                guard.main_turn_incomplete = false;
            }
            guard.stop_idle_at = deferred_stop_settled.then(Instant::now);
            if !guard.has_stop_hook && self.provider_id != "shell" && prompt_visible {
                guard.triggers.snapshot_current_approval_baseline(&lines);
                guard.idle_screen = Some(lines);
                guard.idle_since = Some(Instant::now());
            }
            drop(guard);
            self.revision.fetch_add(1, Ordering::Relaxed);
            if cold_start {
                self.sync_host_meta();
            }
            return true;
        }
        false
    }

    pub fn has_active_children(&self, sys: &System) -> bool {
        let Some(root_pid) = self.child_pid else {
            return false;
        };
        collect_descendant_pids(root_pid, sys)
            .into_iter()
            .filter(|&pid| pid != root_pid)
            .any(|pid| {
                sys.process(Pid::from_u32(pid)).is_some_and(|proc_info| {
                    !matches!(proc_info.status(), ProcessStatus::Zombie | ProcessStatus::Dead)
                })
            })
    }

    /// 仅检测当前终端是否开启 Bracketed Paste 模式（供 Shift/Ctrl+Enter 多行换行判断）
    pub fn is_bracketed_paste_enabled(&self) -> bool {
        self.state
            .lock()
            .ok()
            .is_some_and(|g| g.term.mode().contains(TermMode::BRACKETED_PASTE))
    }

    /// 人类手动键盘输入（显式区分是否为提交回车，避免换行插入误清 10 秒防抢占冷却；临界窗内仅显式取消输入中止提交，其余暂存延迟回放；普通按键严禁自动清脏草稿锁）
    pub fn write_user_input_ex(&self, bytes: &[u8], is_submit: bool) -> Result<bool> {
        self.write_user_input_with_scroll(bytes, is_submit, true)
    }

    pub fn write_user_input_with_scroll(
        &self,
        bytes: &[u8],
        is_submit: bool,
        scroll: bool,
    ) -> Result<bool> {
        if self.paste_submitting.load(Ordering::Acquire) {
            if is_explicit_cancel_input(bytes) {
                if bytes == b"\x03"
                    && let Ok(mut guard) = self.state.lock()
                {
                    guard.ctrl_c_interrupt_at = Some(Instant::now());
                    guard.last_unsubmitted_keystroke_at = None;
                }
                return Ok(false);
            }
            if let Ok(mut q) = self.deferred_user_inputs.lock()
                && self.paste_submitting.load(Ordering::Acquire)
            {
                q.push((bytes.to_vec(), is_submit, scroll));
                return Ok(false);
            }
        }
        let _business_write = BusinessPtyWrite::begin(&self.business_pty_gate)?;
        let mut cleared_ready = false;
        if let Ok(mut guard) = self.state.lock() {
            if scroll {
                guard.term.scroll_display(Scroll::Bottom);
            }
            let has_ctrl_c = bytes.contains(&0x03);
            let has_non_ctrl_c = bytes.iter().any(|&b| b != 0x03);
            if has_ctrl_c {
                guard.ctrl_c_interrupt_at = Some(Instant::now());
                if !has_non_ctrl_c {
                    guard.last_unsubmitted_keystroke_at = None;
                }
            }
            let approval_repainting = is_submit
                && guard.pending_inbox_paste.is_some()
                && matches!(
                    guard.check_approval_before_delivery(),
                    ApprovalDeliveryCheck::Repainting
                );
            let approval_answer = (guard.state == AgentState::WaitingApproval)
                .then(|| approval_key(bytes))
                .flatten();
            if is_submit
                && !bytes.is_empty()
                && !approval_repainting
                && !matches!(guard.state, AgentState::WaitingApproval | AgentState::Exited)
                && matches!(guard.pending_inbox_paste, Some(PendingInboxPaste::AwaitingEnter(revision))
                    if revision == guard.pty_input_revision)
            {
                let receipt = self.writer.begin_delivery_write(bytes)?;
                guard.pending_inbox_paste = Some(PendingInboxPaste::UserSubmitted(receipt));
            } else {
                self.writer.write_bytes(bytes)?;
            }
            if !bytes.is_empty() {
                guard.record_pty_input();
            }
            if is_submit || approval_answer.is_some() {
                // 提交后任何可见输出都是新 Turn，不再按 Idle 快照屏蔽。
                guard.idle_screen = None;
                guard.last_unsubmitted_keystroke_at = None;
                guard.waiting_user_cooldown = false;
                if guard.state == AgentState::WaitingApproval {
                    let lines = screen_lines(&guard.term);
                    guard.triggers.approval_matches(&lines, &[]);
                    guard.rewritten_screen_rows.fill(false);
                    let esc = approval_answer == Some(b'\x1b');
                    guard.state = if esc && guard.awaiting_initial_ready {
                        // 冷启动 Esc 不得直转 Idle，回退 Starting 等正向就绪证据
                        guard.session_ready_at = None;
                        guard.idle_prompt_stable_since = None;
                        AgentState::Starting
                    } else if esc {
                        AgentState::Idle
                    } else {
                        // 确认信任不是真实 Turn，保留 awaiting_initial_ready
                        AgentState::Busy
                    };
                    guard.last_output_at = Instant::now();
                    guard.ctrl_c_interrupt_at = None;
                    guard.stop_idle_at = (esc && !guard.awaiting_initial_ready).then(Instant::now);
                    if guard.state == AgentState::Idle
                        && !guard.has_stop_hook
                        && self.provider_id != "shell"
                        && has_idle_input_prompt(&guard)
                    {
                        let lines = screen_lines(&guard.term);
                        guard.triggers.snapshot_current_approval_baseline(&lines);
                        guard.idle_screen = Some(lines);
                        guard.idle_since = Some(Instant::now());
                    }
                } else if is_submit {
                    guard.advance_new_turn();
                    if guard.awaiting_initial_ready && self.provider_id != "shell" {
                        guard.awaiting_initial_ready = false;
                        guard.last_idle_silent = false;
                        self.cold_start_timed_out.store(false, Ordering::Release);
                        cleared_ready = true;
                    }
                }
            } else if !has_ctrl_c && has_non_ctrl_c {
                guard.last_unsubmitted_keystroke_at = Some(Instant::now());
            }
        } else {
            self.writer.write_bytes(bytes)?;
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        if cleared_ready {
            self.sync_host_meta();
        }
        Ok(is_submit)
    }

    /// 人类手动键盘输入（返回 true 表示本次输入包含普通提交回车，可用于重置自动跳数）
    pub fn write_user_input(&self, bytes: &[u8]) -> Result<bool> {
        let is_submit = bytes == b"\r" || bytes == b"\n";
        self.write_user_input_ex(bytes, is_submit)
    }

    /// 粘贴用户输入文本（自动感知终端当前是否开启 Bracketed Paste 模式，未开启时严禁直写多行文本）
    pub fn paste_user_text(&self, text: &str) -> Result<bool> {
        let use_bracketed = self.is_bracketed_paste_enabled();
        if use_bracketed {
            let payload = format!("\x1b[200~{text}\x1b[201~");
            self.write_user_input_ex(payload.as_bytes(), false)
        } else if !text.contains('\n') && !text.contains('\r') {
            self.write_user_input_ex(text.as_bytes(), false)
        } else {
            Err(anyhow::Error::new(
                PasteInjectError::BracketedPasteRequiredForMultiline,
            ))
        }
    }

    /// 向底层 PTY 直接写入原始字节序列（用于滚轮鼠标回报/控制序列透传，不触发用户输入滚动复位或冷却）
    pub fn write_pty_raw(&self, bytes: &[u8]) {
        if !bytes.is_empty()
            && let Ok(mut guard) = self.state.lock()
        {
            if self.writer.write_bytes(bytes).is_ok() {
                guard.record_pty_input();
            }
        }
    }

    /// 鼠标滚轮回滚或下翻终端历史缓冲区
    pub fn scroll_display(&self, delta_lines: i32) {
        if delta_lines == 0 {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.term.scroll_display(Scroll::Delta(delta_lines));
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// 滚回终端历史顶部
    pub fn scroll_to_top(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.term.scroll_display(Scroll::Top);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// 滚回终端最底部（最新输出）
    pub fn scroll_to_bottom(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.term.scroll_display(Scroll::Bottom);
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// 滚动至指定 `display_offset`（0 表示最底部，`history_size` 表示历史最顶部）
    pub fn scroll_to_display_offset(&self, offset: usize) {
        let mut changed = false;
        if let Ok(mut guard) = self.state.lock() {
            let hist = guard.term.grid().history_size();
            let cur = guard.term.grid().display_offset();
            let target = offset.min(hist);
            let delta = target as isize - cur as isize;
            if delta != 0 {
                guard
                    .term
                    .scroll_display(Scroll::Delta(delta.clamp(i32::MIN as isize, i32::MAX as isize) as i32));
                changed = true;
            }
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 将目标绝对行号居中定位到视口中部
    pub fn scroll_to_abs_line_centered(&self, abs_line: isize) {
        let mut changed = false;
        if let Ok(mut guard) = self.state.lock() {
            let hist = guard.term.grid().history_size();
            let rows = guard.rows;
            let cur = guard.term.grid().display_offset();
            let total_local = hist + rows;
            if total_local > 0 {
                let local_abs = (abs_line - guard.evicted_lines as isize)
                    .clamp(0, total_local.saturating_sub(1) as isize);
                let half_rows = (rows / 2) as isize;
                let target = (hist as isize - (local_abs - half_rows))
                    .clamp(0, hist as isize) as usize;
                let delta = target as isize - cur as isize;
                if delta != 0 {
                    guard.term.scroll_display(Scroll::Delta(
                        delta.clamp(i32::MIN as isize, i32::MAX as isize) as i32,
                    ));
                    changed = true;
                }
            }
        }
        if changed {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 清理历史滚动缓冲区与屏幕，并向 PTY 发送 Ctrl+L 触发提示符重绘
    pub fn clear_scrollback_and_screen(&self) -> Result<()> {
        if let Ok(mut guard) = self.state.lock() {
            if clear_primary_scrollback_and_viewport(&mut guard) {
                self.revision.fetch_add(1, Ordering::Relaxed);
            }
            self.writer.write_bytes(b"\x0c")?;
            guard.record_pty_input();
        } else {
            self.writer.write_bytes(b"\x0c")?;
        }
        Ok(())
    }

    /// RIS 是发给终端模拟器的指令；送给 Shell 反而会变成用户输入。
    pub fn reset_terminal(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.reset_epoch = state.reset_epoch.wrapping_add(1);
            state.layout_epoch = state.layout_epoch.wrapping_add(1);
            state.synchronized_output = false;
            state.osc = Default::default();
            feed_bytes(
                &mut state,
                &mut ansi::Processor::<ansi::StdSyncHandler>::new(),
                b"\x1bc",
            );
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 消费最近一次 OSC 52 单向剪贴板写入请求
    pub fn take_pending_clipboard_store(&self) -> Option<String> {
        self.pending_clipboard
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// 动态更新尚待发送的首次派单提示词
    pub fn set_first_message_hint(&self, hint: String) {
        let changed = if let Ok(mut g) = self.first_message_hint.lock() {
            if *g != hint {
                *g = hint;
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            self.sync_host_meta();
        }
    }

    /// 在后台注入消息，适用于新启动的普通 Shell。
    pub fn inject_bracketed_paste(self: &Arc<Self>, message: String) -> Result<()> {
        let term = self.clone();
        thread::Builder::new().name("arbiter-pty-inject".into()).spawn(move || {
            match term.try_inject_bracketed_paste(message, PasteDeliveryPolicy::ForcedBypassCooldown) {
                Ok(InboxWriteStatus::Confirmed | InboxWriteStatus::SentWithoutAck) => {}
                Ok(InboxWriteStatus::Deferred) => {
                    eprintln!("[arbiter-swarm] @{} 当前不能接收投递", term.agent_name);
                }
                Ok(InboxWriteStatus::SubmissionUncertain(error)) => {
                    eprintln!("[arbiter-swarm] @{} 的终端命令正文已写入，提交待确认", term.agent_name);
                    if let Some(error) = error {
                        eprintln!("[arbiter-swarm] 确认提交失败: {error:#}");
                    }
                }
                Err(error) => eprintln!("[arbiter-swarm] 向 @{} 投递失败: {error:#}", term.agent_name),
            }
        })?;
        Ok(())
    }

    /// 正文写入前可重试。正文写入后仅在确认提交时移出队列，否则交给人处理。
    /// 投递策略在 `self.state` 锁内二次复核，所有策略共用审批/草稿脏锁/写入互斥/退出等安全护栏。
    pub(crate) fn try_inject_bracketed_paste(
        &self,
        message: String,
        policy: PasteDeliveryPolicy,
    ) -> Result<InboxWriteStatus> {
        self.try_inject_bracketed_paste_ex(message, policy).0
    }

    /// 返回 `(写入状态, pty_write_attempted)`：仅当已进入 PTY 正文写入阶段后置 `pty_write_attempted = true`，
    /// 正文写入前的准备失败（如提示文件写失败、锁或准入失败）返回 `false`，以便外层退回 `Queued`。
    pub(crate) fn try_inject_bracketed_paste_ex(
        &self,
        mut message: String,
        policy: PasteDeliveryPolicy,
    ) -> (Result<InboxWriteStatus>, bool) {
        let business_write = match BusinessPtyWrite::begin(&self.business_pty_gate) {
            Ok(guard) => guard,
            Err(err) => return (Err(err), false),
        };
        let (
            previous_state,
            busy_auto_direct,
            first_message,
            delay,
            write_revision,
            body_receipt,
        ) = {
            let mut guard = match self
                .state
                .lock()
                .map_err(|error| anyhow::anyhow!("终端状态锁异常: {error}"))
            {
                Ok(g) => g,
                Err(err) => return (Err(err), false),
            };
            let approval = guard.check_approval_before_delivery();
            let previous_state = guard.state;
            let busy_auto_direct = policy == PasteDeliveryPolicy::AllowBusyRespectCooldown
                && previous_state == AgentState::Busy;
            let tail_approval = !matches!(
                previous_state,
                AgentState::WaitingApproval | AgentState::Exited
            ) && self.provider_id != "shell"
                && {
                    let lines = screen_lines(&guard.term);
                    guard.triggers.tail_has_approval(&lines)
                };
            let state_allowed = match policy {
                PasteDeliveryPolicy::IdleOnly => previous_state == AgentState::Idle,
                PasteDeliveryPolicy::AllowBusyRespectCooldown => {
                    previous_state == AgentState::Idle
                        || (previous_state == AgentState::Busy
                            && self.auto_direct_deliver_allowed_in(&guard))
                }
                PasteDeliveryPolicy::ForcedBypassCooldown => true,
            };
            let typing_cooldown_blocks = matches!(
                policy,
                PasteDeliveryPolicy::IdleOnly
                    | PasteDeliveryPolicy::AllowBusyRespectCooldown
            ) && guard.is_focused
                && guard
                    .last_unsubmitted_keystroke_at
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(10));
            if !self.is_alive()
                || self.detached.load(Ordering::Acquire)
                || matches!(previous_state, AgentState::WaitingApproval | AgentState::Exited)
                || matches!(approval, ApprovalDeliveryCheck::Repainting)
                || tail_approval
                || self.is_draft_dirty_needs_manual_check()
                || guard.pending_inbox_paste.is_some()
                || guard.side_chat_receipt.is_some()
                || !state_allowed
                || typing_cooldown_blocks
                || guard.stop_idle_at.is_some_and(|at| at.elapsed() < Duration::from_secs(1))
                || (previous_state == AgentState::Starting && self.provider_id != "shell")
                // 首次就绪前无论投递策略都拦截（含人工强投递）
                || (guard.awaiting_initial_ready && self.provider_id != "shell")
            {
                return (Ok(InboxWriteStatus::Deferred), false);
            }
            guard.last_idle_silent = false;
            let first_message = self.use_first_message_hint && !guard.first_message_sent;
            if first_message {
                let hint = self
                    .first_message_hint
                    .lock()
                    .ok()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                if hint.is_empty() {
                    message.push_str(
                        "\n[协同提示: 可执行 arbiter-ctl board / peers / task / send 与队友协同]",
                    );
                } else {
                    message.push('\n');
                    message.push_str(&hint);
                }
            }
            let bracketed = guard.term.mode().contains(TermMode::BRACKETED_PASTE);
            // 未启用括号粘贴时，换行可能让 CLI 提前提交半条指令。
            if self.provider_id != "shell"
                && message.contains(['\n', '\r'])
                && (!bracketed || message.len() > 2048)
            {
                message = match write_prompt_inject_file(&self.prompts_dir, &message) {
                    Ok(m) => m,
                    Err(err) => return (Err(err), false),
                };
            }
            let delay = Duration::from_millis(match message.len() {
                0..=256 => 80,
                257..=2048 => 120,
                len => 160 + (len.div_ceil(4096) as u64 * 20).min(240),
            });
            let write_res = if bracketed {
                let payload = format!("\x1b[200~{message}\x1b[201~");
                self.writer.begin_delivery_write(payload.as_bytes())
            } else {
                self.writer.begin_delivery_write(message.as_bytes())
            };
            let receipt = match write_res {
                Ok(r) => r,
                Err(err) => return (Err(err), true),
            };
            guard.record_pty_input();
            guard.pending_inbox_paste = Some(PendingInboxPaste::AwaitingEnter(guard.pty_input_revision));
            guard.state = AgentState::Busy;
            guard.advance_new_turn();
            guard.waiting_user_cooldown = false;
            guard.last_unsubmitted_keystroke_at = None;
            guard.last_output_at = Instant::now();
            guard.stop_idle_at = None;
            (
                previous_state,
                busy_auto_direct,
                first_message,
                delay,
                guard.pty_input_revision,
                receipt,
            )
        };
        self.revision.fetch_add(1, Ordering::Relaxed);

        let mut last_write_revision = write_revision;
        let mut body_written = false;
        let attempt = (|| {
            if let Some(receipt) = body_receipt {
                receipt.wait()?;
            }
            body_written = true;
            thread::sleep(delay);
            let approval_deadline = Instant::now() + APPROVAL_REPAINT_DEBOUNCE * 2;
            let receipt = loop {
                let mut guard = self.state.lock()
                    .map_err(|error| anyhow::anyhow!("终端状态锁异常: {error}"))?;
                if let Some(PendingInboxPaste::UserSubmitted(receipt)) = &mut guard.pending_inbox_paste {
                    // 紧接正文的人工提交已写入。保留它的回执，避免再次回车或重试正文。
                    last_write_revision = write_revision.wrapping_add(1);
                    break receipt.take();
                }
                let approval = guard.check_approval_before_delivery();
                let tail_approval = !matches!(
                    guard.state,
                    AgentState::WaitingApproval | AgentState::Exited
                ) && self.provider_id != "shell"
                    && {
                        let lines = screen_lines(&guard.term);
                        guard.triggers.tail_has_approval(&lines)
                    };
                if !self.is_alive()
                    || self.detached.load(Ordering::Acquire)
                    || matches!(guard.state, AgentState::WaitingApproval | AgentState::Exited)
                    || tail_approval
                    || guard.side_chat_receipt.is_some()
                    || guard.pty_input_revision != write_revision
                    || (busy_auto_direct && !self.auto_direct_deliver_allowed_in(&guard))
                {
                    return Ok(InboxWriteStatus::Deferred);
                }
                if matches!(approval, ApprovalDeliveryCheck::Repainting) {
                    drop(guard);
                    let remaining = approval_deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Ok(InboxWriteStatus::Deferred);
                    }
                    // 动作区的局部重绘尚未结束，等现有扫描结算后继续同一次提交。
                    thread::sleep(remaining.min(READ_BATCH_WINDOW));
                    continue;
                }
                let enter: &[u8] = if guard.term.mode().contains(TermMode::REPORT_ALL_KEYS_AS_ESC) {
                    b"\x1b[13u"
                } else {
                    b"\r"
                };
                let receipt = self.writer.begin_delivery_write(enter)?;
                guard.record_pty_input();
                last_write_revision = guard.pty_input_revision;
                break receipt;
            };
            if let Some(receipt) = receipt {
                receipt.wait()?;
            }
            Ok(match &self.writer {
                TerminalWriter::Hosted { client, .. } if !client.supports_acknowledged_pty_writes() => {
                    InboxWriteStatus::SentWithoutAck
                }
                _ => InboxWriteStatus::Confirmed,
            })
        })();
        let submitted = match attempt {
            Ok(InboxWriteStatus::Deferred) if body_written => {
                Ok(InboxWriteStatus::SubmissionUncertain(None))
            }
            Err(error) if body_written => Ok(InboxWriteStatus::SubmissionUncertain(Some(error))),
            result => result,
        };
        let sent = matches!(submitted, Ok(InboxWriteStatus::Confirmed | InboxWriteStatus::SentWithoutAck));
        if let Ok(mut guard) = self.state.lock() {
            guard.pending_inbox_paste = None;
            if !sent && guard.state == AgentState::Busy
                && guard.pty_input_revision == last_write_revision
            {
                guard.state = previous_state;
                self.revision.fetch_add(1, Ordering::Relaxed);
            }
            if sent && first_message {
                guard.first_message_sent = true;
            }
        }
        if sent && first_message {
            self.sync_host_meta();
        }
        (submitted, true)
    }

    // 已领取包的取消改由队列与对账承担，不再做可取消三阶段注入。

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        self.resize_with_pixels(cols, rows, 0, 0)
    }

    /// 像素尺寸可以独立于行列变化，例如 DPI、字号或窗格边界改动。
    pub fn resize_with_pixels(
        &self,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<()> {
        let (cols, rows) = clamp_pty_size(cols, rows);
        // 在发出 SIGWINCH 前更新模拟器网格/像素，避免 TUI 立即查询到旧尺寸。
        if let Ok(mut guard) = self.state.lock() {
            if (guard.cols, guard.rows) != (cols as usize, rows as usize) {
                resize_term_state(&mut guard, cols as usize, rows as usize);
            }
            guard.pixel_width = pixel_width;
            guard.pixel_height = pixel_height;
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        let backend_res = match &self.backend {
            TerminalBackend::Local { master, .. } => {
                if let Ok(master_guard) = master.lock()
                    && let Some(m) = master_guard.as_ref()
                {
                    m.resize(PtySize {
                        rows,
                        cols,
                        pixel_width,
                        pixel_height,
                    })
                } else {
                    Ok(())
                }
            }
            TerminalBackend::Hosted {
                host_terminal_id,
                client,
                ..
            } => {
                if self.is_alive() {
                    client.resize_with_pixels(
                        *host_terminal_id,
                        cols,
                        rows,
                        pixel_width,
                        pixel_height,
                    )
                } else {
                    Ok(())
                }
            }
        };
        backend_res
    }

    /// 绑定当前终端主题；影响后续快照与 OSC 颜色查询，不清除 PTY 的颜色覆盖。
    pub fn set_palette(&self, palette: TerminalPalette) {
        if let Ok(state) = self.state.lock()
            && let Ok(mut shared) = state.events.shared.lock()
            && shared.palette != Some(palette)
        {
            shared.palette = Some(palette);
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 由调用方在 UI 线程排空。队列保留最近 64 条，Host 历史回放不入队。
    pub fn take_pending_notifications(&self) -> Vec<TerminalNotification> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let Ok(mut shared) = state.events.shared.lock() else {
            return Vec::new();
        };
        shared.notifications.drain(..).collect()
    }

    pub fn progress(&self) -> Option<TerminalProgress> {
        self.state.lock().ok()?.osc.progress
    }

    pub fn set_trigger_rules(&self, rules: &[TerminalTriggerRule]) {
        let triggers = TriggerEngine::new(&self.approval_patterns, rules);
        if let Ok(mut state) = self.state.lock() {
            state.triggers = triggers;
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// 提取当前终端可见屏幕共享渲染快照（按 revision 命中缓存，零重复分配）
    pub fn snapshot_arc(&self) -> Arc<TerminalSnapshot> {
        let rev = self.revision();
        if let Ok(cache) = self.cached_snapshot.lock()
            && let Some(hit) = cache.as_ref()
            && hit.revision == rev
        {
            return Arc::clone(hit);
        }

        let snap = self.build_snapshot_uncached(rev);
        let arc = Arc::new(snap);
        if let Ok(mut cache) = self.cached_snapshot.lock() {
            *cache = Some(Arc::clone(&arc));
        }
        arc
    }

    /// 提取当前终端可见屏幕渲染快照
    pub fn snapshot(&self) -> TerminalSnapshot {
        (*self.snapshot_arc()).clone()
    }

    fn build_snapshot_uncached(&self, rev: u64) -> TerminalSnapshot {
        let Ok(guard) = self.state.lock() else {
            return TerminalSnapshot {
                revision: rev,
                cols: 80,
                rows: 24,
                lines: Vec::new(),
                cursor_col: 0,
                cursor_row: 0,
                cursor_shape: TerminalCursorShape::Block,
                display_offset: 0,
                history_size: 0,
                evicted_lines: 0,
                layout_epoch: 0,
                app_cursor: false,
                bracketed_paste: false,
                alt_screen: false,
                mouse_mode: false,
                sgr_mouse: false,
                alternate_scroll: false,
                kitty_keyboard_flags: 0,
                focus_reporting: false,
                mouse_tracking: MouseTrackingMode::None,
                synchronized_output: false,
                dynamic_cwd: None,
                progress: None,
                prompt_marks: Vec::new(),
                state: AgentState::Exited,
                is_focused: false,
                waiting_user_cooldown: false,
            };
        };

        let (cursor_shape, display_offset, mode) = {
            let content = guard.term.renderable_content();
            let cursor_shape = match content.cursor.shape {
                CursorShape::Beam => TerminalCursorShape::Beam,
                CursorShape::Underline => TerminalCursorShape::Underline,
                CursorShape::Hidden => TerminalCursorShape::Hidden,
                _ => TerminalCursorShape::Block,
            };
            (cursor_shape, content.display_offset, content.mode)
        };

        let (mut lines, (cursor_row, cursor_col), history_size) =
            extract_snapshot_rows(&guard.term, guard.cols, guard.rows, guard.events.palette());
        guard.triggers.highlight(&mut lines);
        let alt_screen = mode.contains(TermMode::ALT_SCREEN);
        let mouse_tracking = if mode.contains(TermMode::MOUSE_MOTION) {
            MouseTrackingMode::Motion
        } else if mode.contains(TermMode::MOUSE_DRAG) {
            MouseTrackingMode::Drag
        } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
            MouseTrackingMode::Click
        } else {
            MouseTrackingMode::None
        };
        let kitty_keyboard_flags = (mode.intersection(TermMode::KITTY_KEYBOARD_PROTOCOL).bits()
            >> TermMode::DISAMBIGUATE_ESC_CODES.bits().trailing_zeros())
            as u8;
        let prompt_marks = if alt_screen {
            Vec::new()
        } else {
            let first = guard.evicted_lines as usize;
            let end = first + history_size + guard.rows;
            guard
                .osc
                .prompt_marks
                .iter()
                .copied()
                .filter(|mark| (first..end).contains(&mark.abs_line))
                .collect()
        };

        TerminalSnapshot {
            revision: rev,
            cols: guard.cols,
            rows: guard.rows,
            lines,
            cursor_col,
            cursor_row,
            cursor_shape,
            display_offset,
            history_size,
            evicted_lines: guard.evicted_lines,
            layout_epoch: guard.layout_epoch,
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            alt_screen,
            mouse_mode: mouse_tracking != MouseTrackingMode::None,
            sgr_mouse: mode.contains(TermMode::SGR_MOUSE),
            alternate_scroll: mode.contains(TermMode::ALTERNATE_SCROLL),
            kitty_keyboard_flags,
            focus_reporting: mode.contains(TermMode::FOCUS_IN_OUT),
            mouse_tracking,
            synchronized_output: guard.synchronized_output,
            dynamic_cwd: guard.osc.dynamic_cwd.clone(),
            progress: guard.osc.progress,
            prompt_marks,
            state: guard.state,
            is_focused: guard.is_focused,
            waiting_user_cooldown: guard.waiting_user_cooldown,
        }
    }

    /// 按绝对网格行号跨 scrollback 历史与可见屏提取选区文本（跳过宽字符占位格，按 WRAPLINE 拼接软折行）
    pub fn extract_grid_text(
        &self,
        start_abs: isize,
        start_col: usize,
        end_abs: isize,
        end_col: usize,
    ) -> Option<String> {
        self.extract_grid_text_with_mode(
            start_abs,
            start_col,
            end_abs,
            end_col,
            CopyLineJoinMode::Raw,
        )
    }

    pub fn extract_grid_text_with_mode(
        &self,
        start_abs: isize,
        start_col: usize,
        end_abs: isize,
        end_col: usize,
        mode: CopyLineJoinMode,
    ) -> Option<String> {
        let guard = self.state.lock().ok()?;
        extract_grid_text_from_term(
            &guard.term,
            guard.evicted_lines,
            start_abs,
            start_col,
            end_abs,
            end_col,
            mode,
        )
    }

    /// 从活动网格和紧邻的历史行按最新优先读取非空可见文本，不受滚动位置影响。
    pub fn recent_output_lines(&self, max_rows: usize) -> Vec<String> {
        let Ok(guard) = self.state.lock() else {
            return Vec::new();
        };
        let grid = guard.term.grid();
        let rows = grid.screen_lines();
        (0..rows + max_rows.min(grid.history_size()))
            .filter_map(|offset| {
                let line = &grid[Line(rows as i32 - 1 - offset as i32)];
                let mut text = String::new();
                for col in 0..line.line_length().0 {
                    let cell = &line[Column(col)];
                    if cell
                        .flags
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        continue;
                    }
                    if cell.flags.contains(Flags::HIDDEN) {
                        text.push(' ');
                    } else {
                        text.push(cell.c);
                        text.extend(cell.zerowidth().into_iter().flatten().copied());
                    }
                }
                text.truncate(text.trim_end().len());
                (!text.is_empty()).then_some(text)
            })
            .take(max_rows)
            .collect()
    }

    /// 跨历史与可见屏检索文本（按 WRAPLINE 合并逻辑行，返回左闭右开物理列区间）
    pub fn search_scrollback(
        &self,
        query: &str,
        opts: TerminalSearchOptions,
        max_matches: usize,
    ) -> std::result::Result<Vec<TerminalSearchMatch>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "终端状态锁异常".to_string())?;
        search_scrollback_in_term(&guard.term, guard.evicted_lines, query, opts, max_matches)
    }

    /// 在合并 `WRAPLINE` 的逻辑行内按词边界返回闭区间 `((start_abs, start_col), (end_abs, end_col))`
    pub fn word_range_at(&self, abs_line: isize, col: usize) -> Option<((isize, usize), (isize, usize))> {
        let guard = self.state.lock().ok()?;
        word_range_in_term(&guard.term, guard.evicted_lines, abs_line, col)
    }

    /// 沿 `WRAPLINE` 向上/向下聚合整条逻辑行闭区间 `((start_abs, start_col), (end_abs, end_col))`
    pub fn logical_line_range_at(
        &self,
        abs_line: isize,
    ) -> Option<((isize, usize), (isize, usize))> {
        let guard = self.state.lock().ok()?;
        logical_line_range_in_term(&guard.term, guard.evicted_lines, abs_line)
    }

    /// 仅解除本地终端连接与写回线程，保持远端 Host PTY 存活
    pub fn detach(&self) {
        self.detached.store(true, Ordering::SeqCst);
        if let Ok(mut tx) = self.pty_write_tx.lock() {
            let _ = tx.take();
        }
    }

    /// 终止终端并阻塞确认底层子进程真实退出；无法确认退出时 fail-closed 返回 Err
    pub fn kill_with_result(&self) -> Result<()> {
        const LOCAL_WAIT_TIMEOUT: Duration = Duration::from_millis(2500);
        const HOST_KILL_TIMEOUT: Duration = Duration::from_millis(3500);
        const LEGACY_HOST_VERIFY_TIMEOUT: Duration = Duration::from_millis(2500);
        const POLL_INTERVAL: Duration = Duration::from_millis(30);

        match &self.backend {
            TerminalBackend::Local { child, .. } => {
                let mut child_guard = child
                    .lock()
                    .map_err(|e| anyhow::anyhow!("锁定本地终端子进程句柄失败: {e}"))?;
                if let Some(mut c) = child_guard.take() {
                    match c.try_wait() {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            if let Err(kill_err) = c.kill() {
                                if !matches!(c.try_wait(), Ok(Some(_))) {
                                    *child_guard = Some(c);
                                    anyhow::bail!("终止本地终端子进程失败: {kill_err}");
                                }
                            } else {
                                let deadline = Instant::now() + LOCAL_WAIT_TIMEOUT;
                                loop {
                                    match c.try_wait() {
                                        Ok(Some(_)) => break,
                                        Ok(None) => {
                                            let now = Instant::now();
                                            if now >= deadline {
                                                *child_guard = Some(c);
                                                anyhow::bail!(
                                                    "等待本地终端子进程退出超时（{}ms）",
                                                    LOCAL_WAIT_TIMEOUT.as_millis()
                                                );
                                            }
                                            thread::sleep((deadline - now).min(POLL_INTERVAL));
                                        }
                                        Err(err) => {
                                            *child_guard = Some(c);
                                            anyhow::bail!("等待本地终端子进程退出失败: {err}");
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            *child_guard = Some(c);
                            anyhow::bail!("检查本地终端子进程状态失败: {err}");
                        }
                    }
                }
            }
            TerminalBackend::Hosted {
                host_terminal_id,
                client,
                ..
            } => {
                let supports_waits_exit = client.supports_kill_waits_exit();
                // 已自然退出且持有可靠退出证据（非存活且 Host/终端状态已给出退出码）的实例：
                // 旧宿主下不再要求根进程仍可见，允许以空快照完成保留期槽位清理。
                let exited_with_evidence = !self.is_alive() && self.exit_code().is_some();
                let require_root = !supports_waits_exit && !exited_with_evidence;
                // 统一先采集进程树快照：旧宿主 KillAck 不能证明退出；
                // 新宿主槽位若已被 Host 回收（如 60s 保留期到期），也需靠快照核验子进程确已退出。
                let pre_snapshot: Vec<(u32, u64)> = match self.child_pid {
                    Some(root_pid) => snapshot_process_tree(root_pid, require_root)?,
                    None if require_root => {
                        anyhow::bail!("旧版 PTY Host 缺少子进程 PID，无法核验进程真实退出");
                    }
                    None => Vec::new(),
                };

                match client.kill_terminal(*host_terminal_id, HOST_KILL_TIMEOUT) {
                    Ok(()) => {
                        if !supports_waits_exit {
                            wait_process_snapshot_exit(
                                &pre_snapshot,
                                LEGACY_HOST_VERIFY_TIMEOUT,
                            )?;
                        }
                    }
                    Err(err) if is_host_slot_missing_error(&err) => {
                        // Host 槽位已不存在（通常为终端退出后 60s 保留期到期被回收）：
                        // 仅当快照核验子进程确已退出（或持有可靠退出证据且无 PID 快照）时视为停机成功，
                        // 否则 fail-closed 返回原因链
                        if self.child_pid.is_none() && !exited_with_evidence {
                            anyhow::bail!(
                                "PTY Host 槽位已回收且缺少子进程 PID，无法核验进程已退出: {err:#}"
                            );
                        }
                        wait_process_snapshot_exit(&pre_snapshot, LEGACY_HOST_VERIFY_TIMEOUT)
                            .with_context(|| {
                                format!("PTY Host 槽位已回收但子进程未确认退出: {err:#}")
                            })?;
                    }
                    Err(err) => return Err(err),
                }
            }
        }

        self.finish_close_preparation(true);
        self.detached.store(false, Ordering::SeqCst);
        self.alive.store(false, Ordering::SeqCst);
        if let Ok(mut tx) = self.pty_write_tx.lock() {
            let _ = tx.take();
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.state = AgentState::Exited;
            guard.clear_turn_tracking_state();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn kill(&self) {
        self.finish_close_preparation(true);
        self.detached.store(false, Ordering::SeqCst);
        match &self.backend {
            TerminalBackend::Local { child, .. } => {
                self.alive.store(false, Ordering::SeqCst);
                if let Ok(mut tx) = self.pty_write_tx.lock() {
                    let _ = tx.take();
                }
                if let Ok(mut child_guard) = child.lock()
                    && let Some(mut c) = child_guard.take()
                {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
            TerminalBackend::Hosted {
                host_terminal_id,
                client,
                ..
            } => {
                // 无论本地 alive 为 true 还是 false（覆盖 60s HostExitedRetained 保留期），无条件请求 Host 销毁
                let _ = client.kill_terminal(*host_terminal_id, Duration::from_millis(500));
                self.alive.store(false, Ordering::SeqCst);
                if let Ok(mut tx) = self.pty_write_tx.lock() {
                    let _ = tx.take();
                }
            }
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.state = AgentState::Exited;
            guard.clear_turn_tracking_state();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

/// 创建空进程快照容器（不立即触发系统进程遍历）
pub fn empty_process_tree() -> Option<System> {
    System::new().ok()
}

/// 刷新进程树以供状态轮询器使用
pub fn refresh_process_tree(sys: &mut Option<System>) {
    if sys.is_none()
        && let Ok(s) = System::new_all()
    {
        *sys = Some(s);
    }
    if let Some(s) = sys.as_mut() {
        s.refresh_processes(ProcessesToUpdate::All, true);
    }
}

/// 判断 Host `KillTerminal` 错误是否表示槽位已不存在（进程此前已确认退出并被回收）
pub(crate) fn is_host_slot_missing_error(err: &anyhow::Error) -> bool {
    err.to_string().contains("未找到可核验的 PTY 终端槽位")
}

/// 采集根进程及其后代的 `(pid, start_time)` 快照。
/// `require_root` 为真时根进程必须可见且启动时间有效；为假时根进程不可见视为空快照（进程已不在场）。
pub(crate) fn snapshot_process_tree(root_pid: u32, require_root: bool) -> Result<Vec<(u32, u64)>> {
    let mut sys = None;
    let sys_ref = refresh_verified_process_tree(&mut sys)?;
    let Some(root_proc) = sys_ref.process(Pid::from_u32(root_pid)) else {
        if require_root {
            anyhow::bail!("根进程 (PID {root_pid}) 在进程树中不可见，无法采集可核验快照");
        }
        return Ok(Vec::new());
    };
    let root_start_time = root_proc.start_time();
    if root_start_time == 0 {
        anyhow::bail!("根进程 (PID {root_pid}) 启动时间无效，无法采集可核验快照");
    }
    let pids = collect_descendant_pids(root_pid, sys_ref);
    let mut snap = Vec::with_capacity(pids.len().max(1));
    snap.push((root_pid, root_start_time));
    for pid in pids {
        if pid == root_pid {
            continue;
        }
        let Some(proc_info) = sys_ref.process(Pid::from_u32(pid)) else {
            anyhow::bail!("后代进程 (PID {pid}) 在进程树中不可见，无法采集完整可核验快照");
        };
        let st = proc_info.start_time();
        if st == 0 {
            anyhow::bail!("后代进程 (PID {pid}) 启动时间无效，无法采集完整可核验快照");
        }
        snap.push((pid, st));
    }
    Ok(snap)
}

/// 在超时窗口内轮询核验快照中全部 `(pid, start_time)` 进程均已消失或身份已变化（防 PID 复用误判）
pub(crate) fn wait_process_snapshot_exit(snapshot: &[(u32, u64)], timeout: Duration) -> Result<()> {
    const POLL_INTERVAL: Duration = Duration::from_millis(30);
    let mut sys = None;
    let deadline = Instant::now() + timeout;
    loop {
        let verify_err = match refresh_verified_process_tree(&mut sys) {
            Ok(sys_ref) => {
                let mut still_alive = Vec::new();
                let mut unverifiable = Vec::new();
                for &(pid, start_time) in snapshot {
                    if let Some(proc_info) = sys_ref.process(Pid::from_u32(pid)) {
                        let cur_st = proc_info.start_time();
                        if cur_st == 0 {
                            unverifiable.push(pid);
                        } else if cur_st == start_time {
                            still_alive.push(pid);
                        }
                    }
                }
                if still_alive.is_empty() && unverifiable.is_empty() {
                    return Ok(());
                }
                if !still_alive.is_empty() && !unverifiable.is_empty() {
                    format!("仍存活 PIDs={still_alive:?}，身份启动时间无效 PIDs={unverifiable:?}")
                } else if !still_alive.is_empty() {
                    format!("仍存活 PIDs={still_alive:?}")
                } else {
                    format!("进程启动时间无效无法核验 PIDs={unverifiable:?}")
                }
            }
            Err(err) => format!("{err:#}"),
        };
        let now = Instant::now();
        if now >= deadline {
            anyhow::bail!(
                "子进程在 {}ms 内未确认退出: {verify_err}",
                timeout.as_millis()
            );
        }
        thread::sleep((deadline - now).min(POLL_INTERVAL));
    }
}

/// 判断根进程及其后代是否持有目标会话的独占锁文件（缺 SID 元数据时的归属证据）
pub(crate) fn process_tree_holds_session_lock(
    root_pid: u32,
    provider_id: &str,
    session_id: &str,
) -> Result<bool> {
    let mut sys = None;
    let sys_ref = refresh_verified_process_tree(&mut sys)?;
    let pids = collect_descendant_pids(root_pid, sys_ref);
    Ok(arbiter_plugin::sessions::pids_hold_session_lock(
        &pids, provider_id, session_id,
    ))
}

/// 严格刷新并校验全量进程树快照：检测 sysinfo 全量枚举返回 0、快照为空或当前进程自身不可见等异常
fn refresh_verified_process_tree(sys: &mut Option<System>) -> Result<&System> {
    if sys.is_none() {
        *sys = Some(
            System::new().map_err(|err| anyhow::anyhow!("初始化进程树快照失败: {err}"))?,
        );
    }
    let s = sys
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("进程树快照容器未初始化"))?;
    let updated = s.refresh_processes(ProcessesToUpdate::All, true);
    let self_pid = Pid::from_u32(std::process::id());
    if updated == 0 || s.processes().is_empty() || s.process(self_pid).is_none() {
        anyhow::bail!(
            "进程树全量刷新失败或快照无效（updated={updated}, total={}）",
            s.processes().len()
        );
    }
    Ok(s)
}

/// 收集进程及其所有后代 PID（供会话锁句柄探测使用）
pub fn collect_descendant_pids(root_pid: u32, sys: &System) -> Vec<u32> {
    let mut result = vec![root_pid];
    let mut queue = vec![Pid::from_u32(root_pid)];
    while let Some(parent) = queue.pop() {
        for (pid, proc_info) in sys.processes() {
            if proc_info.parent() == Some(parent) {
                let raw = pid.as_u32();
                if !result.contains(&raw) {
                    result.push(raw);
                    queue.push(*pid);
                }
            }
        }
    }
    result
}

#[cfg(not(target_os = "windows"))]
fn resolve_shell_or_bin(bin: &str) -> String {
    let _ = Path::new(bin);
    bin.to_string()
}

#[cfg(target_os = "windows")]
fn which_exists(exe: &str) -> bool {
    std::process::Command::new("where")
        .arg(exe)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_windows_runnable_exts(raw: Option<&str>) -> Vec<String> {
    let mut primary = Vec::new();
    let mut batch = Vec::new();
    if let Some(val) = raw {
        for item in val.split(';') {
            let t = item.trim();
            if t.is_empty() {
                continue;
            }
            let norm = if t.starts_with('.') {
                t.to_ascii_uppercase()
            } else {
                format!(".{}", t.to_ascii_uppercase())
            };
            match norm.as_str() {
                ".EXE" | ".COM" if !primary.contains(&norm) => primary.push(norm),
                ".CMD" | ".BAT" if !batch.contains(&norm) => batch.push(norm),
                _ => {}
            }
        }
    }
    primary.extend(batch);
    if primary.is_empty() {
        vec![
            ".EXE".to_string(),
            ".COM".to_string(),
            ".CMD".to_string(),
            ".BAT".to_string(),
        ]
    } else {
        primary
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn split_cmd_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn expand_dp0_token(token: &str, cmd_dir: &str) -> String {
    let lower = token.to_ascii_lowercase();
    for pat in ["%dp0%", "%~dp0"] {
        if let Some(idx) = lower.find(pat) {
            let prefix = &token[..idx];
            let rest = token[idx + pat.len()..].trim_start_matches(['\\', '/']);
            let sep = if cmd_dir.contains('/') && !cmd_dir.contains('\\') {
                '/'
            } else {
                '\\'
            };
            let clean_dir = cmd_dir.trim_end_matches(['\\', '/']);
            return if rest.is_empty() {
                format!("{prefix}{clean_dir}")
            } else {
                format!("{prefix}{clean_dir}{sep}{rest}")
            };
        }
    }
    token.to_string()
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn is_node_runner_token(token: &str) -> bool {
    let lower = token.trim().to_ascii_lowercase();
    lower == "%_prog%"
        || lower == "node"
        || lower == "node.exe"
        || lower.ends_with("\\node.exe")
        || lower.ends_with("/node.exe")
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_npm_cmd_shim(cmd_path_str: &str, content: &str) -> Option<(Vec<String>, String, Vec<String>)> {
    let cmd_dir = cmd_path_str
        .rsplit_once(['\\', '/'])
        .map(|(dir, _)| dir)
        .filter(|d| !d.is_empty())?;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with(':')
            || trimmed.to_ascii_uppercase().starts_with("REM ")
            || !trimmed.contains("%*")
        {
            continue;
        }
        let seg = trimmed
            .rsplit('&')
            .find(|part| part.contains("%*"))
            .unwrap_or(trimmed);
        let tokens = split_cmd_tokens(seg);
        let Some(node_idx) = tokens.iter().position(|t| is_node_runner_token(t)) else {
            continue;
        };
        let end_idx = tokens
            .iter()
            .position(|t| t == "%*")
            .unwrap_or(tokens.len());
        if end_idx <= node_idx + 1 {
            continue;
        }

        let mut node_args = Vec::new();
        let mut script_path: Option<String> = None;
        let mut extra_script_args = Vec::new();
        for tok in &tokens[node_idx + 1..end_idx] {
            if script_path.is_none() {
                if tok.starts_with('-') {
                    node_args.push(tok.clone());
                    continue;
                }
                let expanded = expand_dp0_token(tok, cmd_dir);
                let lower = expanded.to_ascii_lowercase();
                if lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs") {
                    script_path = Some(expanded);
                    continue;
                }
                break;
            } else {
                extra_script_args.push(tok.clone());
            }
        }
        if let Some(script) = script_path {
            return Some((node_args, script, extra_script_args));
        }
    }
    None
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn sanitize_cmd_fallback_args(args: &[String]) -> Vec<String> {
    args.iter()
        .map(|arg| arg.replace("\r\n", " ").replace(['\n', '\r'], " "))
        .collect()
}

#[cfg(target_os = "windows")]
fn env_lookup_ci<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

#[cfg(target_os = "windows")]
fn collect_windows_search_dirs(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_dir = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    if let Some(path_val) = env_lookup_ci(env, "PATH") {
        for p in std::env::split_paths(path_val) {
            push_dir(p);
        }
    }
    if let Some(path_val) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&path_val) {
            push_dir(p);
        }
    }
    dirs
}

#[cfg(target_os = "windows")]
fn resolve_windows_executable(
    bin: &str,
    search_dirs: &[PathBuf],
    runnable_exts: &[String],
) -> Option<PathBuf> {
    if bin.is_empty() {
        return None;
    }
    if bin.contains('/') || bin.contains('\\') {
        let direct = PathBuf::from(bin);
        if direct.extension().is_none() {
            for ext in runnable_exts {
                let candidate = PathBuf::from(format!("{bin}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        return direct.is_file().then_some(direct);
    }

    let has_ext = Path::new(bin).extension().is_some();
    for dir in search_dirs {
        if has_ext {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return Some(candidate);
            }
        } else {
            for ext in runnable_exts {
                let candidate = dir.join(format!("{bin}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn find_windows_node_exe(cmd_path: &Path, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(dir) = cmd_path.parent() {
        let local_node = dir.join("node.exe");
        if local_node.is_file() {
            return Some(local_node);
        }
    }
    for dir in search_dirs {
        let candidate = dir.join("node.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn resolve_windows_launch(
    bin: &str,
    args: &[String],
    env: &HashMap<String, String>,
) -> (String, Vec<String>) {
    if bin == "zsh" || bin == "bash" || bin == "sh" {
        let shell = if which_exists("pwsh.exe") {
            "pwsh.exe".to_string()
        } else {
            "powershell.exe".to_string()
        };
        return (shell, args.to_vec());
    }

    let search_dirs = collect_windows_search_dirs(env);
    let pathext = env_lookup_ci(env, "PATHEXT")
        .map(str::to_string)
        .or_else(|| std::env::var("PATHEXT").ok());
    let runnable_exts = parse_windows_runnable_exts(pathext.as_deref());

    let Some(resolved_path) = resolve_windows_executable(bin, &search_dirs, &runnable_exts) else {
        return (bin.to_string(), args.to_vec());
    };
    let resolved_str = resolved_path.to_string_lossy().to_string();
    let ext_lower = resolved_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext_lower.as_str() {
        "cmd" | "bat" => {
            if let Ok(meta) = std::fs::metadata(&resolved_path)
                && meta.len() <= 64 * 1024
                && let Ok(content) = std::fs::read_to_string(&resolved_path)
                && let Some((node_args, script_path, extra_args)) =
                    parse_npm_cmd_shim(&resolved_str, &content)
                && Path::new(&script_path).is_file()
                && let Some(node_exe) = find_windows_node_exe(&resolved_path, &search_dirs)
            {
                let mut final_args = Vec::with_capacity(
                    node_args.len() + 1 + extra_args.len() + args.len(),
                );
                final_args.extend(node_args);
                final_args.push(script_path);
                final_args.extend(extra_args);
                final_args.extend(args.iter().cloned());
                return (node_exe.to_string_lossy().to_string(), final_args);
            }
            let comspec = env_lookup_ci(env, "ComSpec")
                .map(str::to_string)
                .or_else(|| std::env::var("ComSpec").ok())
                .unwrap_or_else(|| "cmd.exe".to_string());
            let mut fallback_args = Vec::with_capacity(3 + args.len());
            fallback_args.push("/D".to_string());
            fallback_args.push("/C".to_string());
            fallback_args.push(resolved_str);
            fallback_args.extend(sanitize_cmd_fallback_args(args));
            (comspec, fallback_args)
        }
        "ps1" => {
            let ps = if which_exists("pwsh.exe") {
                "pwsh.exe".to_string()
            } else {
                "powershell.exe".to_string()
            };
            let mut ps_args = Vec::with_capacity(4 + args.len());
            ps_args.push("-NoProfile".to_string());
            ps_args.push("-ExecutionPolicy".to_string());
            ps_args.push("Bypass".to_string());
            ps_args.push("-File".to_string());
            ps_args.push(resolved_str);
            ps_args.extend(args.iter().cloned());
            (ps, ps_args)
        }
        _ => (resolved_str, args.to_vec()),
    }
}

fn resolve_prompts_dir(
    env: &HashMap<String, String>,
    workspace_id: Uuid,
    explicit_arbiter_home: Option<&Path>,
) -> PathBuf {
    let home = explicit_arbiter_home
        .map(Path::to_path_buf)
        .or_else(|| {
            let custom = env
                .get("ARBITER_HOME")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)?;
            let opposite_home = arbiter_workspace::arbiter_home_for_flavor(
                arbiter_workspace::opposite_app_flavor(arbiter_workspace::current_app_flavor()),
            );
            if arbiter_workspace::paths_equal_normalized(&custom, &opposite_home) {
                None
            } else {
                Some(custom)
            }
        })
        .unwrap_or_else(arbiter_workspace::arbiter_home);
    home.join("workspaces")
        .join(workspace_id.to_string())
        .join("prompts")
}

fn write_prompt_inject_file(prompts_dir: &Path, content: &str) -> Result<String> {
    let path = prompts_dir.join(format!("inject-{}.md", Uuid::new_v4()));
    let line = format!("请阅读并执行交接任务指令文件：{}", path.display());
    if line.contains(['\n', '\r']) {
        return Err(anyhow::Error::new(PasteInjectError::BracketedPasteRequiredForMultiline));
    }
    arbiter_workspace::atomic_write_bytes(&path, content.as_bytes(), false)
        .with_context(|| format!("写入交接任务指令文件失败: {}", path.display()))?;
    Ok(line)
}

fn has_restored_explore_idle_prompt(state: &TermState) -> bool {
    let lines = screen_lines(&state.term);
    if has_active_background_work_on_screen(state, &lines) {
        return false;
    }

    let grid = state.term.grid();
    let cursor = grid.cursor.point;
    let cursor_row = cursor.line.0.max(0) as usize;
    let abs_line = state.evicted_lines as usize + grid.history_size() + cursor_row;
    let marked_prompt = state.osc.prompt_marks.back().is_some_and(|mark| {
        mark.kind == PromptMarkKind::PromptStart && mark.abs_line == abs_line
    });
    let prompt_at_cursor = lines.get(cursor_row).is_some_and(|line| {
        let text = line.trim_start();
        text.starts_with(['❯', '›', '>', '»', '➜'])
            && text
                .chars()
                .nth(1)
                .is_none_or(char::is_whitespace)
            && cursor.column.0 <= line.len() - text.len() + 2
    });
    marked_prompt || prompt_at_cursor
}

fn clear_primary_scrollback_and_viewport(state: &mut TermState) -> bool {
    if state.term.mode().contains(TermMode::ALT_SCREEN) {
        return false;
    }
    let hist = state.term.grid().history_size() as u64;
    state.evicted_lines += hist;
    let empty_cell = alacritty_terminal::term::cell::Cell::default();
    let screen_lines = state.term.screen_lines();
    for row in 0..screen_lines {
        state.term.grid_mut()[Line(row as i32)].reset(&empty_cell);
    }
    state.term.grid_mut().clear_history();
    state.osc.prompt_marks.clear();
    state.term.scroll_display(Scroll::Bottom);
    true
}

fn resize_term_state(guard: &mut TermState, cols: usize, rows: usize) {
    let old_cols = guard.cols;
    let old_rows = guard.rows;
    let before_hist = guard.term.grid().history_size();
    let before_cursor_line = guard.term.grid().cursor.point.line.0.max(0) as usize;
    let was_alt = guard.term.mode().contains(TermMode::ALT_SCREEN);

    guard.cols = cols;
    guard.rows = rows;
    guard.rewritten_screen_rows.resize(rows, false);
    guard.rewritten_screen_rows.fill(false);
    guard.term.resize(PtyDimensions { cols, rows });
    guard.scroll_region = 0..guard.rows;

    if old_cols != guard.cols {
        guard.layout_epoch += 1;
        // alacritty 重排后旧物理行坐标不再可靠。
        guard.osc.prompt_marks.clear();
    } else if guard.rows < old_rows && !was_alt {
        let required_scrolling = (before_cursor_line + 1).saturating_sub(guard.rows);
        guard.evicted_lines +=
            (before_hist + required_scrolling).saturating_sub(guard.max_scrollback) as u64;
    }
}

fn extract_grid_text_from_term<T>(
    term: &Term<T>,
    evicted_lines: u64,
    start_abs: isize,
    start_col: usize,
    end_abs: isize,
    end_col: usize,
    mode: CopyLineJoinMode,
) -> Option<String> {
    let grid = term.grid();
    let history_size = grid.history_size();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if rows == 0 || cols == 0 {
        return None;
    }

    let max_abs = (history_size + rows).saturating_sub(1) as isize;
    let max_col = cols - 1;
    let clamp_coord = |abs_line: isize, col: usize| -> (isize, usize) {
        let local_abs = abs_line - evicted_lines as isize;
        if local_abs < 0 {
            (0, 0)
        } else if local_abs > max_abs {
            (max_abs, max_col)
        } else {
            (local_abs, col.min(max_col))
        }
    };

    let (mut r0, mut c0) = clamp_coord(start_abs, start_col);
    let (mut r1, mut c1) = clamp_coord(end_abs, end_col);
    if (r0, c0) > (r1, c1) {
        std::mem::swap(&mut r0, &mut r1);
        std::mem::swap(&mut c0, &mut c1);
    }

    let smart = mode == CopyLineJoinMode::Smart && r0 != r1;
    let mut out = String::new();
    let mut previous_wrap = false;
    let mut previous_kind = CopyLineKind::Structured;
    let mut continuation = None;
    let mut structure = CopyLineStructure::default();
    let next_table_separator = |abs_line: isize| {
        if abs_line >= max_abs {
            return None;
        }
        let next_row = &grid[Line((abs_line + 1 - history_size as isize) as i32)];
        let text: String = next_row[..][..next_row.line_length().0]
            .iter()
            .map(|cell| cell.c)
            .collect();
        table_separator_columns(text.trim())
    };
    if smart {
        // 围栏与列表头可能在选区外，从保留历史重建选区起点的结构状态。
        let mut text = String::with_capacity(cols);
        for abs_line in 0..r0 {
            let row = &grid[Line((abs_line - history_size as isize) as i32)];
            if !previous_wrap {
                let indent = row[..]
                    .iter()
                    .position(|cell| !cell.c.is_whitespace())
                    .unwrap_or(cols);
                text.clear();
                text.extend(row[..][..row.line_length().0].iter().map(|cell| cell.c));
                let trimmed = text.trim();
                let separator = trimmed.contains('|').then(|| next_table_separator(abs_line)).flatten();
                previous_kind = structure.classify(trimmed, indent, separator);
            }
            previous_wrap = row[Column(max_col)].flags.contains(Flags::WRAPLINE);
        }
    }
    for abs_line in r0..=r1 {
        let grid_line = &grid[Line((abs_line - history_size as isize) as i32)];
        let mut col_start = if abs_line == r0 { c0 } else { 0 };
        if col_start > 0
            && grid_line[Column(col_start)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        {
            col_start -= 1;
        }
        let col_end = if abs_line == r1 { c1 } else { max_col };

        let mut line = String::new();
        let mut byte_start = 0;
        let mut byte_end = 0;
        let mut first_cell = None;
        let mut last_cell = (0, ' ', false);
        let columns = if smart {
            0..=max_col
        } else {
            col_start..=col_end
        };
        for col in columns {
            let cell = &grid_line[Column(col)];
            if col == col_start {
                byte_start = line.len();
            }
            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                line.push(cell.c);
                line.extend(cell.zerowidth().into_iter().flatten().copied());
                if smart && !cell.c.is_whitespace() {
                    let wide = cell.flags.contains(Flags::WIDE_CHAR);
                    first_cell.get_or_insert((col, cell.c, wide || is_cjk_char(cell.c)));
                    last_cell = (
                        col + 1 + usize::from(wide),
                        cell.c,
                        wide || is_cjk_char(cell.c),
                    );
                }
            }
            if col == col_end {
                byte_end = line.len();
            }
        }

        let is_wrapped = grid_line[Column(max_col)].flags.contains(Flags::WRAPLINE);
        let mut selected = &line[byte_start..byte_end];
        if !is_wrapped {
            selected = selected.trim_end();
        }

        let mut join = false;
        if smart {
            let trimmed = line.trim();
            let kind = if previous_wrap {
                previous_kind
            } else {
                let separator = trimmed.contains('|').then(|| next_table_separator(abs_line)).flatten();
                structure.classify(trimmed, first_cell.map_or(0, |(indent, _, _)| indent), separator)
            };
            previous_kind = kind;
            if let Some((indent, first_char, starts_wide)) = first_cell {
                if let Some((previous_indent, previous_end, previous_char, previous_wide)) =
                    continuation
                    && !previous_wrap
                    && kind == CopyLineKind::Prose
                {
                    // CJK 可以逐字折行，拉丁词按网格中的完整词宽计算，包含前导间距。
                    let word_width = if starts_wide {
                        1 + usize::from(grid_line[Column(indent)].flags.contains(Flags::WIDE_CHAR))
                    } else {
                        grid_line[..][indent..]
                            .iter()
                            .take_while(|cell| {
                                !cell.c.is_whitespace()
                                    && !cell.flags.contains(Flags::WIDE_CHAR)
                                    && !is_cjk_char(cell.c)
                            })
                            .count()
                    };
                    let space = !(previous_wide && starts_wide)
                        && !matches!(previous_char, '-' | '(' | '[' | '{' | '/')
                        && !matches!(first_char, ',' | '.' | ';' | ':' | '?' | '!' | ')' | ']' | '}');
                    let remaining = cols.saturating_sub(previous_end);
                    let word_wrap = remaining
                        < word_width + usize::from(space).max(indent.saturating_sub(previous_indent));
                    let list_wrap = structure
                        .list_body_indent
                        .is_some_and(|body_indent| indent >= body_indent)
                        && !matches!(previous_char, '.' | '?' | '!' | '。' | '？' | '！');
                    if indent >= previous_indent && (word_wrap || list_wrap) {
                        join = true;
                        if space {
                            out.push(' ');
                        }
                        selected = selected.trim_start();
                    }
                }
                let (text_end, last_char, ends_wide) = last_cell;
                continuation = (kind != CopyLineKind::Structured && !selected.is_empty())
                    .then_some((indent, text_end, last_char, ends_wide));
            } else {
                continuation = None;
            }
        }
        if abs_line != r0 && !previous_wrap && !join {
            out.push('\n');
        }
        out.push_str(selected);
        previous_wrap = is_wrapped;
    }

    if out.is_empty() { None } else { Some(out) }
}

#[derive(Default)]
struct CopyLineStructure {
    fence: Option<(char, usize)>,
    list_body_indent: Option<usize>,
    in_table: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyLineKind {
    Prose,
    ListItem,
    Structured,
}

impl CopyLineStructure {
    fn classify(&mut self, text: &str, indent: usize, next_separator: Option<usize>) -> CopyLineKind {
        let Some(first) = text.chars().next() else {
            self.in_table = false;
            return CopyLineKind::Structured;
        };
        let fence_width = if matches!(first, '`' | '~') {
            text.chars().take_while(|&ch| ch == first).count()
        } else {
            0
        };
        if let Some((opener, width)) = self.fence {
            if first == opener && fence_width >= width && text[fence_width..].is_empty() {
                self.fence = None;
            }
            return CopyLineKind::Structured;
        }
        if fence_width >= 3 && (first != '`' || !text[fence_width..].contains('`')) {
            self.fence = Some((first, fence_width));
            self.in_table = false;
            return CopyLineKind::Structured;
        }
        let columns = table_columns(text);
        if columns.is_some() && (columns == next_separator || self.in_table) {
            self.in_table = true;
            return CopyLineKind::Structured;
        }
        self.in_table = false;

        let marker = match first {
            '-' | '*' | '+' | '•' => Some(&text[..first.len_utf8()]),
            '[' if ["[ ]", "[x]", "[X]"].iter().any(|marker| text.starts_with(marker)) => {
                Some(&text[..3])
            }
            '0'..='9' => {
                let end = text.len() - text.trim_start_matches(|ch: char| ch.is_ascii_digit()).len();
                text[end..].starts_with(['.', ')']).then(|| &text[..end + 1])
            }
            _ => None,
        };
        if let Some(marker) = marker
            && text[marker.len()..].starts_with(char::is_whitespace)
        {
            self.list_body_indent = Some(indent + marker.chars().count() + 1);
            return CopyLineKind::ListItem;
        }
        if self.list_body_indent.is_some_and(|body_indent| indent < body_indent) {
            self.list_body_indent = None;
        }
        if smart_copy_keeps_break(text) {
            CopyLineKind::Structured
        } else {
            CopyLineKind::Prose
        }
    }
}

fn table_columns(text: &str) -> Option<usize> {
    let contents = text.strip_prefix('|').unwrap_or(text);
    let mut escaped = false;
    let mut separators = 0;
    let mut ends_with_separator = false;
    for byte in contents.bytes() {
        ends_with_separator = byte == b'|' && !escaped;
        separators += usize::from(ends_with_separator);
        escaped = byte == b'\\' && !escaped;
    }
    (separators > 0 || contents.len() != text.len())
        .then_some(separators + 1 - usize::from(ends_with_separator))
}

fn table_separator_columns(text: &str) -> Option<usize> {
    table_columns(text).filter(|_| {
        let contents = text.strip_prefix('|').unwrap_or(text);
        let contents = contents.strip_suffix('|').unwrap_or(contents);
        contents.split('|').all(|column| {
            let rule = column.trim().trim_matches(':');
            !rule.is_empty() && rule.bytes().all(|byte| byte == b'-')
        })
    })
}

fn smart_copy_keeps_break(line: &str) -> bool {
    let Some(first) = line.chars().next() else {
        return true;
    };
    let rest = &line[first.len_utf8()..];
    let framed_table = first == '|' && rest.ends_with('|') && table_columns(line).is_some();
    if framed_table
        || (matches!(first, '>' | '$' | '%' | '❯' | '›' | '➜' | 'λ' | '»')
            && (rest.is_empty() || rest.starts_with(char::is_whitespace)))
        || (first == '#' && rest.trim_start_matches('#').starts_with(char::is_whitespace))
        || ('\u{2500}'..='\u{259f}').contains(&first)
    {
        return true;
    }

    let mut words = line.split_whitespace();
    let prefix = words.next().unwrap_or_default();
    let prompt_prefix = prefix.contains('@') || prefix.starts_with(['~', '/']);
    (prompt_prefix && prefix.ends_with(['$', '#', '%', '>']))
        || words.take(3).any(|word| {
            matches!(word, "$" | "❯" | "➜") || (prompt_prefix && matches!(word, "#" | "%" | ">"))
        })
        || ["diff --git ", "@@ ", "+++ ", "--- ", "[INFO]", "[WARN]", "[ERROR]", "[DEBUG]"]
            .iter()
            .any(|marker| line.starts_with(marker))
        || (line.starts_with("PS ") && line.contains(":\\") && line.contains('>'))
}

fn approval_key(bytes: &[u8]) -> Option<u8> {
    let key = match bytes {
        [key, rest @ ..] if rest.iter().all(|byte| matches!(byte, b'\r' | b'\n')) => *key,
        _ => {
            let sequence = bytes.strip_prefix(b"\x1b[")?.strip_suffix(b"u")?;
            let mut fields = std::str::from_utf8(sequence).ok()?.split(';');
            let key: u8 = fields.next()?.split(':').next()?.parse().ok()?;
            if let Some(modifiers) = fields.next().filter(|field| !field.is_empty()) {
                let mut parts = modifiers.split(':');
                let bits = parts.next()?.parse::<u8>().ok()?.checked_sub(1)?;
                if bits & !0b1100_0001 != 0
                    || (bits & 1 != 0 && key.is_ascii_digit())
                    || parts.next() == Some("3")
                {
                    return None;
                }
            }
            key
        }
    };
    let key = key.to_ascii_lowercase();
    matches!(key, b'1' | b'2' | b'3' | b'y' | b'n' | b'a' | b'\x1b').then_some(key)
}

/// 按真实网格列定位输入提示符（跳过输入框边框），宽字符不会让列号与字节偏移错位。
fn prompt_col(term: &Term<impl EventListener>, row: usize) -> Option<usize> {
    let grid = term.grid();
    let cells = &grid[Line(row as i32)];
    let col = (0..grid.columns()).find(|&col| {
        let ch = cells[Column(col)].c;
        !ch.is_whitespace() && !matches!(ch, '│' | '┃' | '║')
    })?;
    // 前导图标（如 `⚕️ ❯`）：仅跳过非 ASCII 的图标字符与空白，避免把普通文本里的 `>` 误判为提示符。
    let col = (col..grid.columns()).find(|&col| {
        let ch = cells[Column(col)].c;
        !ch.is_whitespace() && (ch.is_ascii() || matches!(ch, '❯' | '›' | '»' | '➜'))
    })?;
    let next_blank = col + 1 >= grid.columns() || cells[Column(col + 1)].c.is_whitespace();
    (matches!(cells[Column(col)].c, '❯' | '›' | '>' | '»' | '➜') && next_blank).then_some(col)
}

fn split_status_bar_segments(line: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    for part in line.split(['·', '│', '┃', '║']) {
        for sub in part.split(" • ") {
            for seg in sub.split(" | ") {
                let seg = seg.trim();
                if !seg.is_empty() {
                    segments.push(seg);
                }
            }
        }
    }
    segments
}

fn strip_outer_brackets(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let unwrapped = if let Some(inner) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            (!inner.contains(']')).then_some(inner.trim())
        } else if let Some(inner) = trimmed.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            (!inner.contains(')')).then_some(inner.trim())
        } else {
            None
        };
        if let Some(inner) = unwrapped {
            s = inner;
        } else {
            return trimmed;
        }
    }
}

fn strip_trailing_hotkey_hint(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(without_close) = trimmed.strip_suffix(')')
        && let Some(open_idx) = without_close.rfind('(')
    {
        let hint = without_close[open_idx + 1..].trim().to_ascii_lowercase();
        let is_hotkey_hint = hint.contains("ctrl+")
            || hint.contains("↓ to")
            || hint.contains("↓ 查看")
            || hint.contains("tab to")
            || hint.contains("shift+tab")
            || hint.starts_with("press ");
        if is_hotkey_hint {
            return without_close[..open_idx].trim_end();
        }
    }
    trimmed
}

fn strip_leading_status_icon(s: &str) -> &str {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return trimmed;
    };
    if matches!(
        first,
        '●' | '◉' | '◎' | '◐' | '◑' | '◒' | '◓' | '▶' | '▸' | '⏵' | '⏳' | '⚙'
    ) {
        let rest = chars.as_str();
        let rest = rest.strip_prefix('\u{fe0f}').unwrap_or(rest);
        rest.trim_start()
    } else {
        trimmed
    }
}

fn normalize_status_bar_segment(seg: &str) -> &str {
    let core = strip_outer_brackets(seg);
    let core = strip_trailing_hotkey_hint(core);
    let core = strip_leading_status_icon(core);
    strip_outer_brackets(core)
}

fn is_active_status_bar_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let segments = split_status_bar_segments(trimmed);
    let has_multi_segment = segments.len() > 1;
    let has_bar_hotkey = lower.contains("↓ to")
        || lower.contains("↓ 查看")
        || lower.contains("ctrl+")
        || lower.contains("tab to")
        || lower.contains("shift+tab");

    static EXPLICIT_STATUS_RUNNING_RE: OnceLock<regex::Regex> = OnceLock::new();
    static EXPLICIT_ACTIVE_COUNT_RE: OnceLock<regex::Regex> = OnceLock::new();
    static EXPLICIT_CJK_ACTIVE_RE: OnceLock<regex::Regex> = OnceLock::new();
    static COMPACT_DEDICATED_BADGE_RE: OnceLock<regex::Regex> = OnceLock::new();
    static COMPACT_CJK_BADGE_RE: OnceLock<regex::Regex> = OnceLock::new();
    static COMPACT_GENERIC_TASKS_RE: OnceLock<regex::Regex> = OnceLock::new();

    let explicit_status_running_re = EXPLICIT_STATUS_RUNNING_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^(?:(?:running|working|in[- ]progress)(?:\.{2,}|…)?(?:\s*\(\s*(?:\d+(?:ms|[hms])(?:\s+\d+(?:ms|[hms]))*|\d+:\d{2}(?::\d{2})?)\s*\)|\s+(?:\d+(?:ms|[hms])(?:\s+\d+(?:ms|[hms]))*|\d+:\d{2}(?::\d{2})?))?|(?:status|state|task|agent|background)\s*:\s*(?:running|working|in[- ]progress)(?:\.{2,}|…)?|[1-9]\d*\s+running(?:\.{2,}|…)?)$",
        )
        .expect("EXPLICIT_STATUS_RUNNING_RE must compile")
    });
    let explicit_active_count_re = EXPLICIT_ACTIVE_COUNT_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^([1-9]\d*)\s+(?:(?:running|active|pending|in[- ]progress)\s+(?:task(?:\(s\)|s)?|sub[- ]?agents?|agents?|shells?|jobs?|processes?)|(?:background|bg)\s+(?:task(?:\(s\)|s)?|sub[- ]?agents?|agents?|shells?|jobs?|processes?)\s+(?:running|active|in[- ]progress|pending)|(?:task(?:\(s\)|s)?|sub[- ]?agents?|agents?|shells?|bash(?:es)?|jobs?)\s+(?:running|active|in[- ]progress|pending))(?:\.{2,}|…)?$",
        )
        .expect("EXPLICIT_ACTIVE_COUNT_RE must compile")
    });
    let explicit_cjk_active_re = EXPLICIT_CJK_ACTIVE_RE.get_or_init(|| {
        regex::Regex::new(
            r"^([1-9]\d*)\s*个?(?:运行中任务|执行中任务|进行中任务|(?:后台任务|子代理|子\s*[Aa]gent)\s*(?:运行中|执行中|进行中))(?:\.{2,}|…)?$",
        )
        .expect("EXPLICIT_CJK_ACTIVE_RE must compile")
    });
    let compact_dedicated_badge_re = COMPACT_DEDICATED_BADGE_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^([1-9]\d*)\s+(?:task\(s\)|(?:background|bg)\s+(?:task(?:\(s\)|s)?|sub[- ]?agents?|agents?|shells?|jobs?|processes?)|(?:local\s+)?sub[- ]?agents?|local\s+agents?)$",
        )
        .expect("COMPACT_DEDICATED_BADGE_RE must compile")
    });
    let compact_cjk_badge_re = COMPACT_CJK_BADGE_RE.get_or_init(|| {
        regex::Regex::new(r"^([1-9]\d*)\s*个?(?:后台任务|子代理|子\s*[Aa]gent)$")
            .expect("COMPACT_CJK_BADGE_RE must compile")
    });
    let compact_generic_tasks_re = COMPACT_GENERIC_TASKS_RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^([1-9]\d*)\s+tasks?$")
            .expect("COMPACT_GENERIC_TASKS_RE must compile")
    });

    // 按状态栏段精准匹配（锚定 ^...$），单项目符号 ● 不豁免普通聊天/汇报长句。
    for seg in segments {
        let core = normalize_status_bar_segment(seg);
        if core.is_empty() {
            continue;
        }
        if explicit_status_running_re.is_match(core)
            || explicit_active_count_re.is_match(core)
            || explicit_cjk_active_re.is_match(core)
            || compact_dedicated_badge_re.is_match(core)
            || compact_cjk_badge_re.is_match(core)
        {
            return true;
        }
        if (has_multi_segment || has_bar_hotkey) && compact_generic_tasks_re.is_match(core) {
            return true;
        }
    }

    false
}

/// 识别真实单字符盲文 CLI spinner 行（如 `⠋ Working...`、`⠹ 思考中...`）：
/// 仅匹配首字符为非空盲文 `'\u{2801}'..='\u{28ff}'` + `1..=2` 个 ASCII 空格/制表符 + 含字母/数字/汉字且零盲文字符的状态文本，
/// 排除纯盲文行、连续多盲文点阵图（如 Codex 欢迎球形 Logo）、宽间距图文列与孤立盲文点。
fn is_braille_spinner_line(line: &str) -> bool {
    let trimmed = line.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !('\u{2801}'..='\u{28ff}').contains(&first) {
        return false;
    }
    let after_first = chars.as_str();
    let rest = after_first.trim_start_matches([' ', '\t']);
    let ws_count = after_first.len() - rest.len();
    if !(1..=2).contains(&ws_count) || rest.is_empty() || rest.starts_with(char::is_whitespace) {
        return false;
    }
    let mut has_alnum = false;
    for ch in rest.chars() {
        if ('\u{2800}'..='\u{28ff}').contains(&ch) {
            return false;
        }
        if ch.is_alphanumeric() {
            has_alnum = true;
        }
    }
    has_alnum
}

/// 识别屏幕上的活跃后台任务 / 子 Agent 运行态信号：
/// - 0 级：OSC 9;4 活跃进度（6s 内更新）
/// - 1 级：尾部 20 非空行中的强运行态信号（interrupt/cancel/working/thinking/spinner）
/// - 2 级：提示符附近（`cursor_row.saturating_sub(3)..`）或尾部 8 非空行中的紧凑底栏/任务条信号
///   （校验正整数 >= 1 与定界符，不误伤聊天正文、`0 tasks` 或分支名如 `feat/running-fix`）
fn has_active_background_work_on_screen(state: &TermState, lines: &[String]) -> bool {
    // 0 级：OSC 9;4 进度超过 6s 未刷新视为过期，避免被杀的进度条锁死结算。
    if state.osc.progress.is_some_and(|progress| {
        (progress.state == ProgressState::Indeterminate
            || (progress.state == ProgressState::Normal && progress.percent < 100))
            && state
                .osc
                .progress_updated_at
                .is_none_or(|at| at.elapsed() < Duration::from_secs(6))
    }) {
        return true;
    }

    // 1 级：尾部 20 非空行强信号
    let tier1 = lines
        .iter()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(20)
        .any(|line| {
            let text = line.trim_start().to_ascii_lowercase();
            [
                "esc to interrupt",
                "esc to cancel",
                "esc to stop",
                "ctrl+c to interrupt",
                "ctrl+c to stop",
                "ctrl+c to cancel",
                "press esc to",
                "working (",
                "thinking...",
                "thinking…",
            ]
            .iter()
            .any(|signal| text.contains(signal))
                || is_braille_spinner_line(line)
        });
    if tier1 {
        return true;
    }

    // 2 级：底栏 / 任务条紧凑信号（仅扫提示符附近 `cursor_row.saturating_sub(3)..` 或尾部 8 非空行）
    let cursor_row = state.term.grid().cursor.point.line.0.max(0) as usize;
    let prompt_near_cursor =
        cursor_row < lines.len() && prompt_col(&state.term, cursor_row).is_some();
    let tier2_slice = if prompt_near_cursor {
        &lines[cursor_row.saturating_sub(3)..]
    } else {
        lines
    };
    tier2_slice
        .iter()
        .rev()
        .filter(|line| !line.trim().is_empty())
        .take(8)
        .any(|line| is_active_status_bar_line(line))
}

fn has_idle_input_prompt_with_lines(state: &TermState, lines: &[String]) -> bool {
    if has_active_background_work_on_screen(state, lines) {
        return false;
    }
    let grid = state.term.grid();
    let cursor = grid.cursor.point;
    let cursor_row = cursor.line.0.max(0) as usize;
    let abs_line = state.evicted_lines as usize + grid.history_size() + cursor_row;
    let marked_prompt = state.osc.prompt_marks.back().is_some_and(|mark| {
        mark.kind == PromptMarkKind::PromptStart && mark.abs_line == abs_line
    });
    let prompt_at_cursor =
        prompt_col(&state.term, cursor_row).is_some_and(|col| cursor.column.0 <= col + 2);
    marked_prompt || prompt_at_cursor
}

fn has_idle_input_prompt(state: &TermState) -> bool {
    let lines = screen_lines(&state.term);
    has_idle_input_prompt_with_lines(state, &lines)
}

fn is_dim_named_color(color: Color) -> bool {
    matches!(
        color,
        Color::Named(
            NamedColor::DimForeground
                | NamedColor::DimBlack
                | NamedColor::DimRed
                | NamedColor::DimGreen
                | NamedColor::DimYellow
                | NamedColor::DimBlue
                | NamedColor::DimMagenta
                | NamedColor::DimCyan
                | NamedColor::DimWhite
        )
    )
}

fn extract_snapshot_rows(
    term: &Term<PtyEventListener>,
    cols: usize,
    rows: usize,
    palette: Option<TerminalPalette>,
) -> (Vec<TerminalRow>, (usize, usize), usize) {
    let content = term.renderable_content();
    let cursor_vp = point_to_viewport(content.display_offset, content.cursor.point);
    let display_offset = content.display_offset;
    let history_size = term.grid().history_size();

    let mut lines: Vec<TerminalRow> = (0..rows)
        .map(|_| TerminalRow {
            spans: Vec::new(),
            cells: vec![(' ', 1); cols],
            cell_suffixes: Vec::new(),
        })
        .collect();

    #[derive(PartialEq, Eq, Default)]
    struct SpanStyle {
        fg: Option<u32>,
        bg: Option<u32>,
        bold: bool,
        dim: bool,
        italic: bool,
        underline_style: UnderlineStyle,
        underline_color: Option<u32>,
        strikethrough: bool,
        hidden: bool,
    }

    let mut current_row_idx = usize::MAX;
    let mut cur_start_col = 0usize;
    let mut cur_col_len = 0usize;
    let mut cur_text = String::new();
    let mut cur_style = SpanStyle::default();
    let mut cur_hyperlink = None::<alacritty_terminal::term::cell::Hyperlink>;

    let flush_span =
        |row_idx: usize,
         lines: &mut Vec<TerminalRow>,
         start_col: usize,
         col_len: &mut usize,
         text: &mut String,
         style: &SpanStyle,
         hyperlink: &Option<alacritty_terminal::term::cell::Hyperlink>| {
            if !text.is_empty() && row_idx < lines.len() {
                lines[row_idx].spans.push(TerminalSpan {
                    start_col,
                    col_len: *col_len,
                    text: std::mem::take(text),
                    fg: style.fg,
                    bg: style.bg,
                    bold: style.bold,
                    dim: style.dim,
                    italic: style.italic,
                    underline: style.underline_style != UnderlineStyle::None,
                    underline_style: style.underline_style,
                    underline_color: style.underline_color,
                    hyperlink: hyperlink.as_ref().map(|link| link.uri().to_owned()),
                    strikethrough: style.strikethrough,
                    hidden: style.hidden,
                });
            }
            *col_len = 0;
        };

    for indexed in content.display_iter {
        let Some(vp) = point_to_viewport(display_offset, indexed.point) else {
            continue;
        };
        let col = indexed.point.column.0;
        if vp.line >= rows || col >= cols {
            continue;
        }
        let flags = indexed.cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            lines[vp.line].cells[col] = (' ', 0);
            continue;
        }

        let char_cols = if flags.contains(Flags::WIDE_CHAR) {
            2usize
        } else {
            1usize
        };
        lines[vp.line].cells[col] = (indexed.cell.c, char_cols as u8);

        if vp.line != current_row_idx {
            flush_span(
                current_row_idx,
                &mut lines,
                cur_start_col,
                &mut cur_col_len,
                &mut cur_text,
                &cur_style,
                &cur_hyperlink,
            );
            current_row_idx = vp.line;
        }

        let mut fg = color_to_rgb(indexed.cell.fg, content.colors, palette.as_ref());
        let mut bg = color_to_rgb(indexed.cell.bg, content.colors, palette.as_ref());
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
            let defaults = palette.unwrap_or_default();
            fg = fg.or(Some(defaults.bg));
            bg = bg.or(Some(defaults.fg));
        }
        let underline_style = if flags.contains(Flags::DOUBLE_UNDERLINE) {
            UnderlineStyle::Double
        } else if flags.contains(Flags::UNDERCURL) {
            UnderlineStyle::Curly
        } else if flags.contains(Flags::DOTTED_UNDERLINE) {
            UnderlineStyle::Dotted
        } else if flags.contains(Flags::DASHED_UNDERLINE) {
            UnderlineStyle::Dashed
        } else if flags.contains(Flags::UNDERLINE) {
            UnderlineStyle::Single
        } else {
            UnderlineStyle::None
        };
        let style = SpanStyle {
            fg,
            bg,
            bold: flags.contains(Flags::BOLD),
            dim: flags.contains(Flags::DIM) || is_dim_named_color(indexed.cell.fg),
            italic: flags.contains(Flags::ITALIC),
            underline_style,
            underline_color: indexed
                .cell
                .underline_color()
                .and_then(|color| color_to_rgb(color, content.colors, palette.as_ref())),
            strikethrough: flags.contains(Flags::STRIKEOUT),
            hidden: flags.contains(Flags::HIDDEN),
        };

        let hyperlink = indexed.cell.hyperlink();
        let can_merge = !cur_text.is_empty()
            && col == cur_start_col + cur_col_len
            && style == cur_style
            && hyperlink.as_ref().map(|link| link.uri())
                == cur_hyperlink.as_ref().map(|link| link.uri());

        if !can_merge {
            flush_span(
                current_row_idx,
                &mut lines,
                cur_start_col,
                &mut cur_col_len,
                &mut cur_text,
                &cur_style,
                &cur_hyperlink,
            );
            cur_start_col = col;
            cur_col_len = 0;
            cur_style = style;
            cur_hyperlink = hyperlink;
        }
        cur_col_len += char_cols;
        cur_text.push(indexed.cell.c);
        if let Some(suffix) = indexed.cell.zerowidth().filter(|suffix| !suffix.is_empty()) {
            cur_text.extend(suffix.iter().copied());
            lines[vp.line]
                .cell_suffixes
                .push((col, suffix.iter().collect()));
        }
    }
    flush_span(
        current_row_idx,
        &mut lines,
        cur_start_col,
        &mut cur_col_len,
        &mut cur_text,
        &cur_style,
        &cur_hyperlink,
    );

    let cursor_rc = match cursor_vp {
        Some(p) => (p.line.min(rows.saturating_sub(1)), p.column.0),
        None => (0, 0),
    };
    (lines, cursor_rc, history_size)
}

fn color_to_rgb(color: Color, colors: &Colors, palette: Option<&TerminalPalette>) -> Option<u32> {
    let pack = |rgb: Rgb| ((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32;
    let idx = match color {
        Color::Spec(rgb) => return Some(pack(rgb)),
        Color::Indexed(idx) => idx as usize,
        Color::Named(named) => named as usize,
    };
    if let Some(rgb) = colors[idx] {
        return Some(pack(rgb));
    }
    // DimForeground/BrightForeground 回退到 OSC 10 覆盖或主题前景色。
    if matches!(
        color,
        Color::Named(NamedColor::DimForeground | NamedColor::BrightForeground)
    ) && let Some(rgb) = colors[NamedColor::Foreground]
    {
        return Some(pack(rgb));
    }
    let dim_black = NamedColor::DimBlack as usize;
    if (dim_black..=NamedColor::DimWhite as usize).contains(&idx)
        && let Some(rgb) = colors[idx - dim_black]
    {
        return Some(pack(rgb));
    }
    if palette.is_none()
        && matches!(
            color,
            Color::Named(
                NamedColor::Foreground
                    | NamedColor::Background
                    | NamedColor::BrightForeground
                    | NamedColor::DimForeground
            )
        )
    {
        return None;
    }
    Some(palette.copied().unwrap_or_default().color_at(idx))
}

impl TerminalPalette {
    fn color_at(&self, idx: usize) -> u32 {
        const FG: usize = NamedColor::Foreground as usize;
        const BG: usize = NamedColor::Background as usize;
        const CURSOR: usize = NamedColor::Cursor as usize;
        const DIM_BLACK: usize = NamedColor::DimBlack as usize;
        const DIM_WHITE: usize = NamedColor::DimWhite as usize;
        match idx {
            0..=15 => self.ansi[idx],
            16..=255 => extended_ansi_color(idx as u8),
            FG => self.fg,
            BG => self.bg,
            CURSOR => self.cursor,
            DIM_BLACK..=DIM_WHITE => self.ansi[idx - DIM_BLACK],
            _ => self.fg,
        }
    }
}

fn extended_ansi_color(idx: u8) -> u32 {
    match idx {
        16..=231 => {
            let n = idx - 16;
            let levels = [0u8, 95, 135, 175, 215, 255];
            let r = levels[(n / 36) as usize];
            let g = levels[((n % 36) / 6) as usize];
            let b = levels[(n % 6) as usize];
            ((r as u32) << 16) | ((g as u32) << 8) | b as u32
        }
        232..=255 => {
            let v = (idx - 232) * 10 + 8;
            ((v as u32) << 16) | ((v as u32) << 8) | v as u32
        }
        _ => unreachable!(),
    }
}

fn search_scrollback_in_term(
    term: &Term<PtyEventListener>,
    evicted_lines: u64,
    query: &str,
    opts: TerminalSearchOptions,
    max_matches: usize,
) -> std::result::Result<Vec<TerminalSearchMatch>, String> {
    let compiled_regex = if opts.use_regex {
        Some(
            regex::RegexBuilder::new(query)
                .case_insensitive(!opts.case_sensitive)
                .build()
                .map_err(|e| e.to_string())?,
        )
    } else if !opts.case_sensitive && !query.is_empty() {
        Some(
            regex::RegexBuilder::new(&regex::escape(query))
                .case_insensitive(true)
                .build()
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };

    if query.is_empty() || max_matches == 0 {
        return Ok(Vec::new());
    }

    let grid = term.grid();
    let history_size = grid.history_size();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if rows == 0 || cols == 0 {
        return Ok(Vec::new());
    }

    let total_lines = history_size + rows;
    let max_col = cols - 1;
    let mut matches = Vec::new();
    let mut logical_text = String::new();
    let mut byte_map: Vec<(isize, usize, usize)> = Vec::new();

    let mut local_abs = 0usize;
    while local_abs < total_lines {
        logical_text.clear();
        byte_map.clear();

        loop {
            let grid_line = &grid[Line(local_abs as i32 - history_size as i32)];
            let abs_line = evicted_lines as isize + local_abs as isize;
            for col in 0..cols {
                let cell = &grid_line[Column(col)];
                if cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let char_cols = if cell.flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                };
                let before = logical_text.len();
                logical_text.push(cell.c);
                for z in cell.zerowidth().into_iter().flatten() {
                    logical_text.push(*z);
                }
                let added = logical_text.len() - before;
                byte_map.resize(byte_map.len() + added, (abs_line, col, char_cols));
            }
            let is_wrapped = grid_line[Column(max_col)].flags.contains(Flags::WRAPLINE);
            local_abs += 1;
            if !is_wrapped || local_abs >= total_lines {
                break;
            }
        }

        let trimmed_len = logical_text.trim_end().len();
        logical_text.truncate(trimmed_len);
        byte_map.truncate(trimmed_len);
        if logical_text.is_empty() {
            continue;
        }

        let mut push_range = |m_start: usize, m_end: usize| -> bool {
            if m_start >= m_end {
                return true;
            }
            let mut cur: Option<(isize, usize, usize)> = None;
            for &(abs_line, col, char_cols) in &byte_map[m_start..m_end] {
                match cur {
                    Some((line, start_c, end_c)) if line == abs_line => {
                        cur = Some((line, start_c.min(col), end_c.max(col + char_cols)));
                    }
                    Some((line, start_c, end_c)) => {
                        if matches.len() >= max_matches {
                            return false;
                        }
                        matches.push(TerminalSearchMatch {
                            abs_line: line,
                            start_col: start_c,
                            end_col: end_c,
                        });
                        cur = Some((abs_line, col, col + char_cols));
                    }
                    None => {
                        cur = Some((abs_line, col, col + char_cols));
                    }
                }
            }
            if let Some((line, start_c, end_c)) = cur {
                if matches.len() >= max_matches {
                    return false;
                }
                matches.push(TerminalSearchMatch {
                    abs_line: line,
                    start_col: start_c,
                    end_col: end_c,
                });
            }
            matches.len() < max_matches
        };

        if let Some(re) = &compiled_regex {
            for m in re.find_iter(&logical_text) {
                if !push_range(m.start(), m.end()) {
                    return Ok(matches);
                }
            }
        } else {
            for (start, hit) in logical_text.match_indices(query) {
                if !push_range(start, start + hit.len()) {
                    return Ok(matches);
                }
            }
        }
    }

    Ok(matches)
}

fn logical_line_bounds(
    grid: &alacritty_terminal::grid::Grid<alacritty_terminal::term::cell::Cell>,
    local_abs: usize,
) -> (usize, usize) {
    let history_size = grid.history_size();
    let total_lines = history_size + grid.screen_lines();
    let max_col = Column(grid.columns().saturating_sub(1));

    let mut start_local = local_abs;
    while start_local > 0 {
        let prev_line = Line((start_local - 1) as i32 - history_size as i32);
        if grid[prev_line][max_col].flags.contains(Flags::WRAPLINE) {
            start_local -= 1;
        } else {
            break;
        }
    }

    let mut end_local = local_abs;
    while end_local + 1 < total_lines {
        let cur_line = Line(end_local as i32 - history_size as i32);
        if grid[cur_line][max_col].flags.contains(Flags::WRAPLINE) {
            end_local += 1;
        } else {
            break;
        }
    }

    (start_local, end_local)
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x3134F
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordCharClass {
    Word,
    Cjk,
    Whitespace,
    Punct,
}

fn classify_word_char(ch: char) -> WordCharClass {
    if ch.is_whitespace() {
        WordCharClass::Whitespace
    } else if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':') {
        WordCharClass::Word
    } else if is_cjk_char(ch) {
        WordCharClass::Cjk
    } else if ch.is_alphanumeric() {
        WordCharClass::Word
    } else {
        WordCharClass::Punct
    }
}

fn word_range_in_term<T>(
    term: &Term<T>,
    evicted_lines: u64,
    abs_line: isize,
    col: usize,
) -> Option<((isize, usize), (isize, usize))> {
    let grid = term.grid();
    let history_size = grid.history_size();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if rows == 0 || cols == 0 {
        return None;
    }

    let local_abs = abs_line - evicted_lines as isize;
    let total_lines = history_size + rows;
    if local_abs < 0 || local_abs >= total_lines as isize {
        return None;
    }
    let local_abs = local_abs as usize;
    let mut target_col = col.min(cols - 1);

    let click_row = &grid[Line(local_abs as i32 - history_size as i32)];
    if click_row[Column(target_col)]
        .flags
        .contains(Flags::WIDE_CHAR_SPACER)
        && target_col > 0
    {
        target_col -= 1;
    }

    let (start_local, end_local) = logical_line_bounds(grid, local_abs);
    let mut cells: Vec<(isize, usize, usize, WordCharClass)> = Vec::new();
    let mut hit_idx: Option<usize> = None;

    for la in start_local..=end_local {
        let gl = &grid[Line(la as i32 - history_size as i32)];
        let al = evicted_lines as isize + la as isize;
        for c in 0..cols {
            let cell = &gl[Column(c)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let end_c = if cell.flags.contains(Flags::WIDE_CHAR) {
                (c + 1).min(cols - 1)
            } else {
                c
            };
            let idx = cells.len();
            cells.push((al, c, end_c, classify_word_char(cell.c)));
            if al == abs_line && target_col >= c && target_col <= end_c {
                hit_idx = Some(idx);
            }
        }
    }

    if cells.is_empty() {
        return None;
    }

    let hit = match hit_idx {
        Some(idx) => idx,
        None => {
            // 若点击落在行尾 LEADING_WIDE_CHAR_SPACER 上，回落到下一行首格或本行末格
            cells
                .iter()
                .position(|&(al, _, _, _)| al > abs_line)
                .unwrap_or(cells.len() - 1)
        }
    };

    let target_class = cells[hit].3;
    let mut left = hit;
    while left > 0 && cells[left - 1].3 == target_class {
        left -= 1;
    }
    let mut right = hit;
    while right + 1 < cells.len() && cells[right + 1].3 == target_class {
        right += 1;
    }

    Some((
        (cells[left].0, cells[left].1),
        (cells[right].0, cells[right].2),
    ))
}

fn logical_line_range_in_term<T>(
    term: &Term<T>,
    evicted_lines: u64,
    abs_line: isize,
) -> Option<((isize, usize), (isize, usize))> {
    let grid = term.grid();
    let history_size = grid.history_size();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if rows == 0 || cols == 0 {
        return None;
    }

    let local_abs = abs_line - evicted_lines as isize;
    let total_lines = history_size + rows;
    if local_abs < 0 || local_abs >= total_lines as isize {
        return None;
    }

    let (start_local, end_local) = logical_line_bounds(grid, local_abs as usize);
    let end_row = &grid[Line(end_local as i32 - history_size as i32)];
    let mut end_col = 0usize;
    for c in (0..cols).rev() {
        let cell = &end_row[Column(c)];
        if cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            continue;
        }
        if !cell.c.is_whitespace() || cell.zerowidth().is_some_and(|z| !z.is_empty()) {
            end_col = if cell.flags.contains(Flags::WIDE_CHAR) {
                (c + 1).min(cols - 1)
            } else {
                c
            };
            break;
        }
    }

    Some((
        (evicted_lines as isize + start_local as isize, 0),
        (evicted_lines as isize + end_local as isize, end_col),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_windows_runnable_exts_prioritizes_exe_and_filters_empty() {
        let exts = parse_windows_runnable_exts(Some(".CMD;;.JS;.exe;.VBS;.Bat;"));
        assert_eq!(exts, vec![".EXE", ".CMD", ".BAT"]);
        let fallback = parse_windows_runnable_exts(Some(";;"));
        assert_eq!(fallback, vec![".EXE", ".COM", ".CMD", ".BAT"]);
    }

    #[test]
    fn parse_npm_cmd_shim_extracts_nvm4w_claude_script() {
        let cmd_content = r#"@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0

IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
  SET PATHEXT=%PATHEXT:;.JS;=;%
)

endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%" "%dp0%\node_modules\@anthropic-ai\claude-code\cli.js" %*
"#;
        let parsed = parse_npm_cmd_shim(r"C:\nvm4w\nodejs\claude.cmd", cmd_content)
            .expect("should parse nvm4w npm cmd shim");
        assert!(parsed.0.is_empty());
        assert_eq!(
            parsed.1,
            r"C:\nvm4w\nodejs\node_modules\@anthropic-ai\claude-code\cli.js"
        );
        assert!(parsed.2.is_empty());
    }

    #[test]
    fn parse_npm_cmd_shim_supports_node_flags_and_legacy_syntax() {
        let cmd_content = "@\"%~dp0\\node.exe\" --no-deprecation \"%~dp0\\node_modules\\pkg\\bin\\cli.mjs\" --stdio %*\r\n";
        let parsed = parse_npm_cmd_shim(r"C:\Tools\pkg.cmd", cmd_content)
            .expect("should parse legacy npm cmd shim");
        assert_eq!(parsed.0, vec!["--no-deprecation"]);
        assert_eq!(parsed.1, r"C:\Tools\node_modules\pkg\bin\cli.mjs");
        assert_eq!(parsed.2, vec!["--stdio"]);
    }

    #[test]
    fn parse_npm_cmd_shim_returns_none_for_non_node_batch_and_sanitizes_newlines() {
        let bat = "@echo off\r\nmytool.exe %*\r\n";
        assert!(parse_npm_cmd_shim(r"C:\Tools\mytool.cmd", bat).is_none());
        let cleaned = sanitize_cmd_fallback_args(&[
            "--append-system-prompt".to_string(),
            "line1\r\nline2\nline3".to_string(),
        ]);
        assert_eq!(cleaned, vec!["--append-system-prompt", "line1 line2 line3"]);
    }

    fn make_test_term_state(cols: usize, rows: usize, max_scrollback: usize) -> TermState {
        let (tx, _rx) = mpsc::sync_channel(64);
        let listener = PtyEventListener {
            title_state: Arc::new(Mutex::new(TerminalTitleState::default())),
            revision: Arc::new(AtomicU64::new(0)),
            pty_write_tx: Arc::new(Mutex::new(Some(tx))),
            pending_clipboard: Arc::new(Mutex::new(None)),
            replaying: Arc::new(AtomicBool::new(false)),
            shared: Default::default(),
            suppress_title_events: Arc::new(AtomicBool::new(false)),
            on_wakeup: None,
        };
        let cfg = TermConfig {
            scrolling_history: max_scrollback,
            osc52: Osc52::OnlyCopy,
            ..Default::default()
        };
        let term = Term::new(cfg, &PtyDimensions { cols, rows }, listener.clone());
        TermState {
            term,
            events: listener,
            osc: Default::default(),
            synchronized_output: false,
            pixel_width: 0,
            pixel_height: 0,
            cols,
            rows,
            max_scrollback,
            evicted_lines: 0,
            scroll_region: 0..rows,
            primary_history_before_alt: 0,
            layout_epoch: 0,
            state: AgentState::Starting,
            last_output_at: Instant::now(),
            is_focused: false,
            last_unsubmitted_keystroke_at: None,
            waiting_user_cooldown: false,
            pty_io_revision: 0,
            pty_input_revision: 0,
            pending_inbox_paste: None,
            side_chat_receipt: None,
            triggers: TriggerEngine::default(),
            rewritten_screen_rows: vec![false; rows],
            reset_epoch: 0,
            first_message_sent: false,
            has_stop_hook: false,
            explicit_ready: false,
            revalidate_amend_explore: false,
            ctrl_c_interrupt_at: None,
            stop_idle_at: None,
            awaiting_initial_ready: false,
            last_idle_silent: false,
            session_ready_at: None,
            idle_prompt_stable_since: None,
            idle_screen: None,
            idle_since: None,
            main_conversation_id: None,
            active_subagent_ids: HashSet::new(),
            active_subagent_anonymous: 0,
            main_turn_incomplete: false,
            turn_seq: 0,
            deferred_stop_idle_turn: None,
        }
    }

    fn make_test_term(cols: usize, rows: usize) -> Term<PtyEventListener> {
        make_test_term_state(cols, rows, DEFAULT_SCROLLBACK_LINES).term
    }

    #[test]
    fn extract_grid_text_joins_scrollback_and_active_screen_with_clamping() {
        let mut term = make_test_term(12, 3);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        proc.advance(&mut term, b"hist0\r\nhist1\r\nact0\r\nact1\r\nact2");

        assert_eq!(term.grid().history_size(), 2);
        let extracted =
            extract_grid_text_from_term(&term, 0, 0, 0, 4, 11, CopyLineJoinMode::Raw).unwrap();
        assert_eq!(extracted, "hist0\nhist1\nact0\nact1\nact2");

        // 起止倒序与越界夹紧
        let reversed =
            extract_grid_text_from_term(&term, 0, 99, 99, -5, 4, CopyLineJoinMode::Raw).unwrap();
        assert_eq!(reversed, "hist0\nhist1\nact0\nact1\nact2");

        // 局部列范围截取
        let partial =
            extract_grid_text_from_term(&term, 0, 1, 2, 3, 2, CopyLineJoinMode::Raw).unwrap();
        assert_eq!(partial, "st1\nact0\nact");
    }

    #[test]
    fn extract_grid_text_concatenates_wrapline_and_skips_wide_char_spacers() {
        let mut term = make_test_term(8, 3);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        // 第一行在末尾触发空格后软折行；随后包含无法放入行尾而换行的全角中文字符
        let payload = "1234567 abcdefg\r\nXYZ中文AB测试end\r\ntail";
        proc.advance(&mut term, payload.as_bytes());

        let total = term.grid().history_size() + term.grid().screen_lines();
        let extracted = extract_grid_text_from_term(
            &term,
            0,
            0,
            0,
            (total - 1) as isize,
            7,
            CopyLineJoinMode::Raw,
        )
        .unwrap();
        assert_eq!(extracted, "1234567 abcdefg\nXYZ中文AB测试end\ntail");
    }

    #[test]
    fn snapshot_preserves_sgr_dim_and_resets_on_sgr_0() {
        let mut term = make_test_term(40, 2);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        proc.advance(&mut term, b"\x1b[2m\xe6\x8a\x8a\xe8\xbf\x99\xe4\xb8\x89\xe5\xa4\x84\xe4\xbf\xae\xe4\xb8\x80\xe4\xb8\x8b\x1b[0m OK");
        let (rows, _, _) = extract_snapshot_rows(&term, 40, 2, None);
        let line0 = &rows[0].spans;
        let dim_spans: Vec<_> = line0.iter().filter(|s| s.dim).collect();
        assert!(!dim_spans.is_empty(), "expected dim spans for SGR 2 text");
        let dim_text: String = dim_spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(dim_text, "把这三处修一下");
        let ok_span = line0
            .iter()
            .find(|s| s.text.contains("OK"))
            .expect("expected normal OK span");
        assert!(!ok_span.dim);
    }

    #[test]
    fn default_config_uses_30k_scrollback_and_osc52_only_copy() {
        assert_eq!(DEFAULT_SCROLLBACK_LINES, 5_000);
        let cfg = default_term_config();
        assert_eq!(cfg.scrolling_history, 5_000);
        assert_eq!(cfg.osc52, Osc52::OnlyCopy);

        let (tx, rx) = mpsc::sync_channel(16);
        let pending_clipboard = Arc::new(Mutex::new(None));
        let listener = PtyEventListener {
            title_state: Arc::new(Mutex::new(TerminalTitleState::default())),
            revision: Arc::new(AtomicU64::new(0)),
            pty_write_tx: Arc::new(Mutex::new(Some(tx))),
            pending_clipboard: pending_clipboard.clone(),
            replaying: Arc::new(AtomicBool::new(false)),
            shared: Default::default(),
            suppress_title_events: Arc::new(AtomicBool::new(false)),
            on_wakeup: None,
        };
        let mut term = Term::new(cfg, &PtyDimensions { cols: 20, rows: 4 }, listener);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();

        // 验证 OSC 52 读取被禁止，写入允许
        proc.advance(&mut term, b"\x1b]52;c;?\x07");
        assert!(rx.try_recv().is_err(), "Osc52::OnlyCopy must deny ClipboardLoad");
        proc.advance(&mut term, b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(
            pending_clipboard.lock().unwrap().as_deref(),
            Some("hello")
        );

        // 验证可容纳 5,000 行回滚上限
        let mut big_chunk = String::with_capacity(64_000);
        for i in 0..5_500 {
            big_chunk.push_str(&format!("line-{i}\r\n"));
        }
        proc.advance(&mut term, big_chunk.as_bytes());
        assert_eq!(term.grid().history_size(), 5_000);
    }

    #[test]
    fn eviction_tracking_handles_newline_wrap_wide_char_tab_scroll_and_delete() {
        let mut state = make_test_term_state(4, 2, 3);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();

        // 1. 换行挤出：rows=2，3 行历史装满（4 个 \r\n）后再换行 1 次 -> evicted_lines == 1
        feed_bytes(&mut state, &mut proc, b"L0\r\nL1\r\nL2\r\nL3\r\nL4\r\nL5");
        assert_eq!(state.term.grid().history_size(), 3);
        assert_eq!(state.evicted_lines, 1);

        // 2. 自动折行挤出（含满行后控制符/零宽字符不挤出，常规字符挤出）
        feed_bytes(&mut state, &mut proc, b"\r\nabcd");
        assert_eq!(state.evicted_lines, 2);
        // 处于行尾 input_needs_wrap 状态，输入零宽字符或控制符不得误增挤出
        feed_bytes(&mut state, &mut proc, "\u{0301}\x07".as_bytes());
        assert_eq!(state.evicted_lines, 2);
        // 继续输入普通字符触发 wrapline 挤出
        feed_bytes(&mut state, &mut proc, b"e");
        assert_eq!(state.evicted_lines, 3);

        // 3. 宽字符在行尾（col 3, cols=4）因放不下而插入 LEADING_WIDE_CHAR_SPACER 并折行挤出
        feed_bytes(&mut state, &mut proc, "fg中".as_bytes());
        assert_eq!(state.evicted_lines, 4);

        // 4. put_tab 在行尾 input_needs_wrap == true 时折行挤出
        feed_bytes(&mut state, &mut proc, b"xy\t");
        assert_eq!(state.evicted_lines, 5);

        // 5. CSI S (scroll_up) 与 CSI M (delete_lines)
        feed_bytes(&mut state, &mut proc, b"\x1b[2S");
        assert_eq!(state.evicted_lines, 7);
        // 在第 0 行执行 CSI 1 M (delete_lines) 会推入历史并挤出
        feed_bytes(&mut state, &mut proc, b"\x1b[1;1H\x1b[1M");
        assert_eq!(state.evicted_lines, 8);
        // 在非第 0 行执行 CSI 1 M 不推入历史
        feed_bytes(&mut state, &mut proc, b"\x1b[2;1H\x1b[1M");
        assert_eq!(state.evicted_lines, 8);

        // 6. 受限滚动区域（scroll_region.start > 0）内的换行与 scroll_up 不推入历史
        let mut decstbm = make_test_term_state(4, 3, 1);
        feed_bytes(&mut decstbm, &mut proc, b"A\r\nB\r\nC\r\nD\x1b[2;3r\x1b[3;1H\r\n\x1b[1S");
        assert_eq!(decstbm.scroll_region, 1..3);
        assert_eq!(decstbm.evicted_lines, 0);
        // 恢复全屏滚动区域后立即追踪挤出
        feed_bytes(&mut decstbm, &mut proc, b"\x1b[1;3r\x1b[3;1H\r\n");
        assert_eq!(decstbm.evicted_lines, 1);

        // 7. 验证 cols=3 行尾宽字符精确挤出检测
        let mut narrow = make_test_term_state(3, 2, 1);
        feed_bytes(&mut narrow, &mut proc, "L0\r\nL1\r\nL2\r\nxy中".as_bytes());
        // L0(hist0->evict 1), L1(hist0), L2(row0), xy at col0..2 -> '中' wraps! -> L1 evicted(2)
        assert_eq!(narrow.evicted_lines, 2);
    }

    #[test]
    fn eviction_tracking_handles_alt_screen_clears_scroll_down_and_ris() {
        let mut state = make_test_term_state(10, 3, 5);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();

        // 写入 5 行（2 行进入 history，3 行在主屏可见）
        feed_bytes(&mut state, &mut proc, b"h0\r\nh1\r\na0\r\na1\r\na2");
        assert_eq!(state.term.grid().history_size(), 2);
        assert_eq!(state.evicted_lines, 0);

        // CSI K (clear_line) 与 CSI T (scroll_down) 不影响历史挤出
        feed_bytes(&mut state, &mut proc, b"\x1b[K\x1b[1T");
        assert_eq!(state.evicted_lines, 0);

        // 进入 ALT_SCREEN 后输出/滚动/清屏均不改变主屏 evicted_lines
        feed_bytes(&mut state, &mut proc, b"\x1b[?1049h");
        feed_bytes(&mut state, &mut proc, b"alt0\r\nalt1\r\nalt2\r\nalt3\x1b[2J\x1b[3S");
        assert_eq!(state.evicted_lines, 0);
        // 退出 ALT_SCREEN 后主屏历史完好
        feed_bytes(&mut state, &mut proc, b"\x1b[?1049l");
        assert_eq!(state.term.grid().history_size(), 2);
        assert_eq!(state.evicted_lines, 0);

        // CSI 2 J 清屏将主屏 3 行非空可见行推入历史（2 + 3 = 5 == max_scrollback -> 0 挤出）
        feed_bytes(&mut state, &mut proc, b"\x1b[2J");
        assert_eq!(state.term.grid().history_size(), 5);
        assert_eq!(state.evicted_lines, 0);

        // 再在主屏写 1 行并 CSI 2 J，pushed = 1 -> 5 + 1 - 5 = 1 挤出
        feed_bytes(&mut state, &mut proc, b"\x1b[1;1Hx\x1b[2J");
        assert_eq!(state.evicted_lines, 1);

        // CSI 3 J 清空 5 行已保存历史 -> evicted_lines += 5 -> 6
        feed_bytes(&mut state, &mut proc, b"\x1b[3J");
        assert_eq!(state.term.grid().history_size(), 0);
        assert_eq!(state.evicted_lines, 6);

        // 写入 3 行进入主屏历史，进入备用屏后执行 RIS (\x1bc)，应将主屏历史计入 evicted_lines
        feed_bytes(&mut state, &mut proc, b"p0\r\np1\r\np2\r\np3\r\np4\r\np5");
        assert_eq!(state.term.grid().history_size(), 3);
        feed_bytes(&mut state, &mut proc, b"\x1b[?1049h\x1bc");
        assert_eq!(state.term.grid().history_size(), 0);
        assert_eq!(state.evicted_lines, 9);
        assert_eq!(state.scroll_region, 0..3);

        // 主屏内执行 RIS
        feed_bytes(&mut state, &mut proc, b"q0\r\nq1\r\nq2\r\nq3\x1bc");
        assert_eq!(state.evicted_lines, 10);
    }

    #[test]
    fn resize_tracks_layout_epoch_height_shrink_eviction_and_extract_clamping() {
        let mut state = make_test_term_state(10, 4, 3);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        feed_bytes(&mut state, &mut proc, b"r0\r\nr1\r\nr2\r\nr3\r\nr4\r\nr5");
        assert_eq!(state.term.grid().history_size(), 2);
        assert_eq!(state.evicted_lines, 0);
        assert_eq!(state.layout_epoch, 0);

        // 仅收缩高度 4 -> 2（光标在第 3 行 -> required_scrolling = 2，2 + 2 - 3 = 1 行被挤出）
        resize_term_state(&mut state, 10, 2);
        assert_eq!(state.layout_epoch, 0);
        assert_eq!(state.evicted_lines, 1);
        assert_eq!(state.term.grid().history_size(), 3);

        // 验证越顶选区安全夹紧到当前最早保留行 (0, 0)（当前最早保留行是 r1）
        let clamped = extract_grid_text_from_term(
            &state.term,
            state.evicted_lines,
            0,
            0,
            2,
            9,
            CopyLineJoinMode::Raw,
        )
        .unwrap();
        assert_eq!(clamped, "r1\nr2");

        // 列宽变更触发 reflow，递增 layout_epoch
        resize_term_state(&mut state, 8, 2);
        assert_eq!(state.layout_epoch, 1);
    }

    #[test]
    fn search_word_and_logical_line_range_support_wrap_cjk_regex_and_eviction() {
        let mut state = make_test_term_state(8, 4, 2);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        // 先挤出 1 行使 evicted_lines == 1
        feed_bytes(
            &mut state,
            &mut proc,
            "drop\r\nkeep1\r\nfoo_bar/baz:1\r\nXYZ中文AB测试end\r\nA".as_bytes(),
        );
        assert_eq!(state.evicted_lines, 1);

        // 1. 搜索：大小写不敏感、正则、非法正则报错、0 宽忽略、跨行拆分、max_matches
        let bad = search_scrollback_in_term(
            &state.term,
            state.evicted_lines,
            "[unclosed",
            TerminalSearchOptions {
                case_sensitive: false,
                use_regex: true,
            },
            100,
        );
        assert!(bad.is_err());

        let zero_width = search_scrollback_in_term(
            &state.term,
            state.evicted_lines,
            "^",
            TerminalSearchOptions {
                case_sensitive: false,
                use_regex: true,
            },
            100,
        )
        .unwrap();
        assert!(zero_width.is_empty());

        // 跨物理行匹配 "文AB测"（第 3 条物理行 abs=4 列 5..8 与 abs=5 列 0..3）
        let cross_hits = search_scrollback_in_term(
            &state.term,
            state.evicted_lines,
            "文ab测",
            TerminalSearchOptions {
                case_sensitive: false,
                use_regex: false,
            },
            100,
        )
        .unwrap();
        assert_eq!(
            cross_hits,
            vec![
                TerminalSearchMatch {
                    abs_line: 4,
                    start_col: 5,
                    end_col: 8,
                },
                TerminalSearchMatch {
                    abs_line: 5,
                    start_col: 0,
                    end_col: 3,
                },
            ]
        );

        let limited = search_scrollback_in_term(
            &state.term,
            state.evicted_lines,
            "文ab测",
            TerminalSearchOptions {
                case_sensitive: false,
                use_regex: false,
            },
            1,
        )
        .unwrap();
        assert_eq!(limited.len(), 1);

        // 2. word_range_at：跨折行路径词、CJK 词、点击宽字符占位格
        // "foo_bar/baz:1" 位于 abs_line 2..=3（cols=8: "foo_bar/" 在 abs=2, "baz:1" 在 abs=3）
        let path_word = word_range_in_term(&state.term, state.evicted_lines, 2, 1).unwrap();
        assert_eq!(path_word, ((2, 0), (3, 4)));
        assert_eq!(
            extract_grid_text_from_term(
                &state.term,
                state.evicted_lines,
                2,
                0,
                3,
                4,
                CopyLineJoinMode::Raw,
            )
            .as_deref(),
            Some("foo_bar/baz:1")
        );

        // 点击 "中文" 的第 2 列（WIDE_CHAR_SPACER，abs=4 col=4），应命中整段 "中文" -> (4, 3)..=(4, 6)
        let cjk_word = word_range_in_term(&state.term, state.evicted_lines, 4, 4).unwrap();
        assert_eq!(cjk_word, ((4, 3), (4, 6)));
        assert_eq!(
            extract_grid_text_from_term(
                &state.term,
                state.evicted_lines,
                4,
                3,
                4,
                6,
                CopyLineJoinMode::Raw,
            )
            .as_deref(),
            Some("中文")
        );

        // 3. logical_line_range_at：跨折行聚合与单字符行
        let logical_wrapped =
            logical_line_range_in_term(&state.term, state.evicted_lines, 5).unwrap();
        assert_eq!(logical_wrapped, ((4, 0), (5, 7)));

        let single_char_line =
            logical_line_range_in_term(&state.term, state.evicted_lines, 6).unwrap();
        assert_eq!(single_char_line, ((6, 0), (6, 0)));
    }

    #[test]
    fn event_listener_handles_pty_write_color_request_reset_title_osc52_and_channel_exit() {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(64);
        let pty_write_tx = Arc::new(Mutex::new(Some(tx)));
        let title_state = Arc::new(Mutex::new(TerminalTitleState {
            osc_title: Some("old-title".to_string()),
            ..Default::default()
        }));
        let revision = Arc::new(AtomicU64::new(0));
        let pending_clipboard = Arc::new(Mutex::new(None));

        let listener = PtyEventListener {
            title_state: title_state.clone(),
            revision: revision.clone(),
            pty_write_tx: pty_write_tx.clone(),
            pending_clipboard: pending_clipboard.clone(),
            replaying: Arc::new(AtomicBool::new(false)),
            shared: Default::default(),
            suppress_title_events: Arc::new(AtomicBool::new(false)),
            on_wakeup: None,
        };

        // ResetTitle 清空 osc_title 并递增 revision
        listener.send_event(TermEvent::ResetTitle);
        assert_eq!(title_state.lock().unwrap().osc_title, None);
        assert_eq!(revision.load(Ordering::Relaxed), 1);

        // PtyWrite 异步投递
        listener.send_event(TermEvent::PtyWrite("\x1b[?6c".to_string()));
        assert_eq!(rx.try_recv().unwrap(), b"\x1b[?6c");

        // ColorRequest 响应 256 / 257 / 258 与 ANSI 索引
        listener.send_event(TermEvent::ColorRequest(
            256,
            Arc::new(|rgb| format!("fg:{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
        ));
        listener.send_event(TermEvent::ColorRequest(
            257,
            Arc::new(|rgb| format!("bg:{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
        ));
        listener.send_event(TermEvent::ColorRequest(
            258,
            Arc::new(|rgb| format!("cur:{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
        ));
        listener.send_event(TermEvent::ColorRequest(
            1,
            Arc::new(|rgb| format!("c1:{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)),
        ));
        assert_eq!(rx.try_recv().unwrap(), b"fg:e6edf3");
        assert_eq!(rx.try_recv().unwrap(), b"bg:14171f");
        assert_eq!(rx.try_recv().unwrap(), b"cur:60a5fa");
        assert_eq!(rx.try_recv().unwrap(), b"c1:e07070");

        // OSC 52 ClipboardStore 1MB 上限与忽略 Selection
        listener.send_event(TermEvent::ClipboardStore(
            ClipboardType::Selection,
            "ignored".to_string(),
        ));
        assert!(pending_clipboard.lock().unwrap().is_none());

        listener.send_event(TermEvent::ClipboardStore(
            ClipboardType::Clipboard,
            "x".repeat(OSC52_MAX_CLIPBOARD_BYTES + 1),
        ));
        assert!(pending_clipboard.lock().unwrap().is_none());

        listener.send_event(TermEvent::ClipboardStore(
            ClipboardType::Clipboard,
            "copied-text".to_string(),
        ));
        assert_eq!(
            pending_clipboard.lock().unwrap().take().as_deref(),
            Some("copied-text")
        );

        // 通道写回线程在发送端释放后立刻退出，不泄漏 OS 线程
        let sink: Box<dyn Write + Send> = Box::new(Vec::<u8>::new());
        let writer_arc = Arc::new(Mutex::new(sink));
        let handle = spawn_pty_writeback_thread(TerminalWriter::Local(writer_arc), rx);
        if let Ok(mut tx) = pty_write_tx.lock() {
            let _ = tx.take();
        }
        handle
            .join()
            .expect("writeback thread should exit cleanly once sender is dropped");
    }

    #[cfg(unix)]
    #[test]
    fn managed_terminal_scroll_search_clear_osc52_and_kill_lifecycle() {
        let term = ManagedTerminal::spawn(
            TerminalSpawnConfig {
                workspace_id: Uuid::new_v4(),
                terminal_instance_id: None,
                agent_name: "test".to_string(),
                role: "test".to_string(),
                provider_id: "shell".to_string(),
                provider_name: "Shell".to_string(),
                model: None,
                effort: None,
                phase_tag: None,
                phase_tag_migrated: false,
                session_id: None,
                session_title: None,
                custom_title: None,
                auto_titled: false,
                title_detail: None,
                bin: "/bin/sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "i=0; while [ $i -lt 30 ]; do echo \"item-$i\"; i=$((i+1)); done; printf '\\033]52;c;b3NjNTI=\\007'; sleep 1".to_string(),
                ],
                cwd: std::env::temp_dir(),
                env: HashMap::new(),
                approval_patterns: Vec::new(),
                ready_patterns: Vec::new(),
                shell_integration: false,
                palette: None,
                use_first_message_hint: false,
                first_message_hint: String::new(),
                initial_first_message_sent: true,
                has_stop_hook: false,
                cols: 40,
                rows: 12,
                created_at_unix: 0,
                resumed_from_existing: false,
                resumed_by_explicit_id: false,
            },
            None,
        )
        .expect("spawn sh for ManagedTerminal test");

        // 等待输出到达
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let snap = term.snapshot();
            if snap.history_size >= 15 && term.pending_clipboard.lock().unwrap().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(term.take_pending_clipboard_store().as_deref(), Some("osc52"));
        assert!(term.take_pending_clipboard_store().is_none());

        let hits = term
            .search_scrollback(
                "item-0",
                TerminalSearchOptions::default(),
                100,
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].abs_line, 0);

        term.scroll_to_display_offset(10);
        assert_eq!(term.snapshot().display_offset, 10);

        term.scroll_to_abs_line_centered(0);
        let centered_snap = term.snapshot();
        assert_eq!(centered_snap.display_offset, centered_snap.history_size);

        assert!(term.word_range_at(0, 1).is_some());
        assert!(term.logical_line_range_at(0).is_some());

        let before_clear_hist = term.snapshot().history_size as u64;
        term.clear_scrollback_and_screen().unwrap();
        let after_clear = term.snapshot();
        assert_eq!(after_clear.history_size, 0);
        assert_eq!(after_clear.display_offset, 0);
        assert_eq!(after_clear.evicted_lines, before_clear_hist);

        term.resize(50, 12).unwrap();
        assert_eq!(term.snapshot().layout_epoch, 1);

        term.kill();
        assert!(!term.is_alive());
        assert!(term.pty_write_tx.lock().unwrap().is_none());
    }

    #[test]
    fn clear_primary_scrollback_and_viewport_prevents_csi_2j_history_rebound() {
        let mut state = make_test_term_state(16, 4, 20);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();

        // 构造含 scrollback 历史与满可见屏内容的主屏状态
        feed_bytes(
            &mut state,
            &mut proc,
            b"h0\r\nh1\r\nh2\r\nv0\r\nv1\r\nv2\r\nv3",
        );
        assert_eq!(state.term.grid().history_size(), 3);
        assert_eq!(state.evicted_lines, 0);

        assert!(clear_primary_scrollback_and_viewport(&mut state));
        assert_eq!(state.term.grid().history_size(), 0);
        assert_eq!(state.evicted_lines, 3);
        for row in 0..state.term.screen_lines() {
            let line = &state.term.grid()[Line(row as i32)];
            for col in 0..state.term.columns() {
                assert!(
                    line[Column(col)].is_empty(),
                    "expected empty cell at ({row}, {col})"
                );
            }
        }

        // 模拟 zsh/bash 收到 \x0c 后输出 CSI H + CSI 2 J 并重绘提示符
        feed_bytes(&mut state, &mut proc, b"\x1b[H\x1b[2J$ ");
        assert_eq!(state.term.grid().history_size(), 0);
        assert_eq!(state.evicted_lines, 3);

        let (rows, _, hist) = extract_snapshot_rows(&state.term, state.cols, state.rows, None);
        assert_eq!(hist, 0);
        let row0_text: String = rows[0].spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(row0_text.trim_end(), "$");
        assert_eq!(rows[0].cells[0].0, '$');
        assert_eq!(rows[0].cells[1].0, ' ');
    }
}
