use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};

use regex::Regex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arbiter_plugin::contains_cjk;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, GridCell, Row, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, LineLength};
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
use arbiter_pty_host::{
    CreateTerminalRequest, HostTerminalInfo, HostTerminalMeta, PtyHostClient, TerminalStreamEvent,
    clamp_pty_size,
};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use sysinfo::{Pid, ProcessesToUpdate, System};
use uuid::Uuid;

const DEFAULT_CLEAR_DRAFT_SEQ: &[u8] = b"\x1b\x05\x15\x0b";
static NEXT_COMMIT_ID: AtomicU64 = AtomicU64::new(1);

/// 可取消延迟 `\r` 提交窗口令牌
#[derive(Debug, Clone)]
pub struct PasteCommitToken {
    pub commit_id: u64,
    pub cancel_flag: Arc<AtomicBool>,
}

impl PasteCommitToken {
    /// 置位取消标记，中止后台延迟 `\r` 提交
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
    }
}

/// 程序化 PTY 注入失败分类（供 `SwarmHub` 精准判定状态回滚与手动锁定）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteInjectError {
    DraftDirtyManualCheckRequired,
    BracketedPasteRequiredForMultiline,
    Cancelled,
    CancelledDraftUnclear,
    SubmitIoUncertain(String),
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
            Self::Cancelled => write!(f, "延迟提交已取消且已确认草稿清除"),
            Self::CancelledDraftUnclear => {
                write!(f, "延迟提交已取消但未能确认草稿清除，已置手动确认锁")
            }
            Self::SubmitIoUncertain(e) => {
                write!(f, "提交回车写入结果不确定（{e}），已置手动确认锁")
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

struct WriteQueueLock {
    busy: Mutex<bool>,
    cv: Condvar,
}

impl WriteQueueLock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            busy: Mutex::new(false),
            cv: Condvar::new(),
        })
    }

    fn acquire(self: &Arc<Self>) -> Result<WriteQueueGuard> {
        let mut g = self
            .busy
            .lock()
            .map_err(|e| anyhow::anyhow!("终端写队列锁异常: {e}"))?;
        while *g {
            g = self
                .cv
                .wait(g)
                .map_err(|e| anyhow::anyhow!("终端写队列等待异常: {e}"))?;
        }
        *g = true;
        Ok(WriteQueueGuard { lock: Arc::clone(self) })
    }
}

struct WriteQueueGuard {
    lock: Arc<WriteQueueLock>,
}

impl Drop for WriteQueueGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.lock.busy.lock() {
            *g = false;
            self.lock.cv.notify_one();
        }
    }
}

use crate::protocol::AgentState;

#[cfg(unix)]
mod shell_integration;
mod side_chat;
mod stream;
mod triggers;
pub use side_chat::SideChatDelivery;
use stream::TerminalStream;
pub use stream::local_file_uri_path;
pub use triggers::{TerminalTriggerRule, TriggerAction};
use triggers::{TriggerEngine, screen_lines};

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
            | "codex cli"
            | "gemini"
            | "gemini cli"
            | "opencode"
            | "opencode cli"
            | "cursor-agent"
            | "cursor"
            | "agent"
            | "grok"
            | "grok cli"
            | "goose"
            | "aider"
            | "copilot"
            | "qwen"
            | "kimi"
            | "kiro"
            | "kiro-cli"
            | "crush"
            | "droid"
            | "amp"
            | "cline"
            | "auggie"
            | "vibe"
            | "openhands"
            | "pi"
            | "codebuddy"
            | "qodercli"
            | "iflow"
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
    pty_io_revision: u64,
    side_chat_receipt: Option<side_chat::Receipt>,
    triggers: TriggerEngine,
    reset_epoch: u64,
    first_message_sent: bool,
    has_stop_hook: bool,
    explicit_ready: bool,
    revalidate_amend_explore: bool,
    ctrl_c_interrupt_at: Option<Instant>,
    stop_idle_at: Option<Instant>,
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
}

impl EvictionTrackingHandler<'_> {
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
    last_approval_check: &mut Instant,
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
    if output.changed && !finish {
        let should_check_approval =
            last_approval_check.elapsed() >= Duration::from_millis(120) || output.approval_hint;
        if should_check_approval {
            *last_approval_check = Instant::now();
        }
        let mut approval = false;
        if guard.triggers.needs_screen(should_check_approval) {
            let lines = screen_lines(&guard.term);
            approval = should_check_approval && guard.triggers.approval_matches(&lines);
            for notice in guard.triggers.notices(&lines) {
                guard.events.notify(notice);
            }
        }
        if approval {
            guard.state = AgentState::WaitingApproval;
        } else if !guard.has_stop_hook
            && guard.state != AgentState::WaitingApproval
            && guard.state != AgentState::Starting
            && output.visible
        {
            guard.state = AgentState::Busy;
        }
    }
    let changed = output.changed || was_synchronized != guard.synchronized_output;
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
    }
    rev_ref.fetch_add(1, Ordering::Relaxed);
    if let Some(cb) = on_wakeup {
        cb();
    }
}

const READ_BATCH_WINDOW: Duration = Duration::from_millis(4);
const READ_BATCH_MAX: usize = 64 * 1024;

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
        let mut last_approval_check = Instant::now() - Duration::from_secs(1);
        let mut batch = Vec::with_capacity(READ_BATCH_MAX);
        let mut batch_deadline = None;
        while !detached_ref.load(Ordering::SeqCst) {
            let deadline = match (batch_deadline, stream.deadline()) {
                (Some(batch), Some(sync)) => Some(std::cmp::min(batch, sync)),
                (batch, sync) => batch.or(sync),
            };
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
                &mut last_approval_check,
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
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub approval_patterns: Vec<String>,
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
        side_chat_receipt: None,
        triggers: TriggerEngine::default(),
        reset_epoch: 0,
        first_message_sent,
        has_stop_hook,
        explicit_ready: false,
        revalidate_amend_explore: false,
        ctrl_c_interrupt_at: None,
        stop_idle_at: None,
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
    pub spawned_at: Instant,
    /// 会话首次创建时间（秒，跨重启保持），仅用于侧栏排序，与 `spawned_unix` 解耦
    pub created_at_unix: u64,
    pub use_first_message_hint: bool,
    first_message_hint: Mutex<String>,
    session_id: Mutex<Option<String>>,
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
    selected: AtomicBool,
    revision: Arc<AtomicU64>,
    suppress_title_events: Arc<AtomicBool>,
    cold_start_timed_out: Arc<AtomicBool>,
    expects_bracketed_paste: bool,
    ready_patterns: Vec<Regex>,
    prompts_dir: PathBuf,
    clear_draft_seq: Arc<Mutex<Vec<u8>>>,
    write_queue_lock: Arc<WriteQueueLock>,
    active_paste_commit: Arc<Mutex<Option<PasteCommitToken>>>,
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
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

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
        let spawned_unix = unix_now_secs();
        let spawned_at = Instant::now();
        let prompts_dir = resolve_prompts_dir(&cfg.env, cfg.workspace_id, None);

        if let Ok(mut state) = rt.state.lock() {
            state.triggers = TriggerEngine::new(&cfg.approval_patterns, &[]);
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
        let expects_bracketed_paste = cfg.provider_id != "shell";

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
            spawned_at,
            created_at_unix: if cfg.created_at_unix == 0 {
                spawned_unix
            } else {
                cfg.created_at_unix
            },
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: Mutex::new(cfg.first_message_hint),
            session_id: Mutex::new(cfg.session_id),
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
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            expects_bracketed_paste,
            ready_patterns: Vec::new(),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            write_queue_lock: WriteQueueLock::new(),
            active_paste_commit: Arc::new(Mutex::new(None)),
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
        let clean_session_id = clean_optional_text(cfg.session_id);
        let expects_bracketed_paste = cfg.provider_id != "shell";
        let prompts_dir = resolve_prompts_dir(&cfg.env, cfg.workspace_id, None);
        let spawned_at = Instant::now();

        let now_unix = unix_now_secs();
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
            state.triggers = TriggerEngine::new(&cfg.approval_patterns, &[]);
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
            spawned_at,
            created_at_unix,
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: Mutex::new(cfg.first_message_hint),
            session_id: Mutex::new(clean_session_id),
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
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            expects_bracketed_paste,
            ready_patterns: Vec::new(),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            write_queue_lock: WriteQueueLock::new(),
            active_paste_commit: Arc::new(Mutex::new(None)),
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
                guard.triggers = TriggerEngine::new(&effective_approval_patterns, &[]);
                guard.last_output_at = restored_last_output_at;
                guard.explicit_ready = effective_alive;
                guard.revalidate_amend_explore = effective_alive && cfg.revalidate_amend_explore;
                guard.state = if !effective_alive {
                    AgentState::Exited
                } else if guard.triggers.approval_matches(&screen_lines(&guard.term)) {
                    AgentState::WaitingApproval
                } else if meta.provider_id == "shell" {
                    // shell 初始保持 Busy，由后台巡检线程按子进程树精确结算 Idle
                    AgentState::Busy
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

        let expects_bracketed_paste = meta.provider_id != "shell";
        let prompts_dir = resolve_prompts_dir(&HashMap::new(), meta.workspace_id, Some(&cfg.arbiter_home));
        let spawned_at = Instant::now();

        Ok(Arc::new(Self {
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
            spawned_at,
            created_at_unix,
            use_first_message_hint: meta.use_first_message_hint,
            first_message_hint: Mutex::new(meta.first_message_hint),
            session_id: Mutex::new(clean_session_id),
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
            revision: rt.revision,
            suppress_title_events: rt.suppress_title_events,
            cold_start_timed_out: Arc::new(AtomicBool::new(false)),
            expects_bracketed_paste,
            ready_patterns: Vec::new(),
            prompts_dir,
            clear_draft_seq: Arc::new(Mutex::new(DEFAULT_CLEAR_DRAFT_SEQ.to_vec())),
            write_queue_lock: WriteQueueLock::new(),
            active_paste_commit: Arc::new(Mutex::new(None)),
            paste_submitting: Arc::new(AtomicBool::new(false)),
            marker_observed_in_grid: Arc::new(AtomicBool::new(false)),
            deferred_user_inputs: Arc::new(Mutex::new(Vec::new())),
            draft_dirty_needs_manual_check: Arc::new(AtomicBool::new(false)),
            last_inject_at: Arc::new(Mutex::new(None)),
        }))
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
        })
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

    pub fn active_paste_commit(&self) -> Option<PasteCommitToken> {
        self.active_paste_commit
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub fn cancel_active_paste_commit(&self) -> bool {
        if let Ok(g) = self.active_paste_commit.lock()
            && let Some(token) = g.as_ref()
        {
            token.cancel();
            return true;
        }
        false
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
        let clean = clean_optional_text(title);
        let changed = if let Ok(mut g) = self.title_state.lock()
            && g.session_title != clean
        {
            g.session_title = clean;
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

    pub fn auto_titled(&self) -> bool {
        self.title_state
            .lock()
            .ok()
            .map(|g| g.auto_titled)
            .unwrap_or(false)
    }

    /// 设置由 Arbiter 自动生成的会话标题（标记 auto_titled 防止后台探针覆写回英文）
    pub fn set_auto_session_title(&self, title: String) -> bool {
        let clean = title.trim().to_string();
        if clean.is_empty() {
            return false;
        }
        let changed = if let Ok(mut g) = self.title_state.lock() {
            let changed = g.session_title.as_deref() != Some(&clean) || !g.auto_titled;
            if changed {
                g.session_title = Some(clean);
                g.auto_titled = true;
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

    pub fn set_custom_title(&self, title: Option<String>) -> bool {
        let clean = clean_optional_text(title);
        let changed = if let Ok(mut g) = self.title_state.lock() {
            let clear_auto = clean.is_none() && g.auto_titled;
            if g.custom_title != clean || clear_auto {
                g.custom_title = clean;
                if clear_auto {
                    g.auto_titled = false;
                }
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

    pub fn set_explicit_state(&self, new_state: AgentState) {
        if let Ok(mut guard) = self.state.lock() {
            guard.state = new_state;
            match new_state {
                AgentState::Starting => {
                    guard.explicit_ready = false;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                }
                AgentState::Busy => {
                    guard.explicit_ready = true;
                    guard.last_output_at = Instant::now();
                    guard.ctrl_c_interrupt_at = None;
                    guard.stop_idle_at = None;
                }
                AgentState::Idle => {
                    guard.revalidate_amend_explore = false;
                    guard.explicit_ready = true;
                    guard.last_output_at = Instant::now();
                    guard.ctrl_c_interrupt_at = None;
                    self.cold_start_timed_out.store(false, Ordering::Release);
                }
                _ => {}
            }
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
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
                guard.last_output_at = Instant::now();
                if guard.state == AgentState::Idle {
                    guard.state = AgentState::Busy;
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

    /// 通用忙闲判断：shell 校验无子进程与静默；`Starting` 态按 Provider 区分可验证信号（显式 Hook、`BRACKETED_PASTE` + 1200ms 或 `ready_patterns` + 3500ms）；`Busy` 态按 Stop-Hook 或 15s/30s 兜底
    pub fn try_settle_idle(&self, sys: &System, silence_ms: u64) -> bool {
        if !self.is_alive() {
            return false;
        }
        let has_children = self.has_active_children(sys);
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        if !matches!(guard.state, AgentState::Busy | AgentState::Starting) {
            return false;
        }
        let elapsed = guard.last_output_at.elapsed();
        let settled = if guard.revalidate_amend_explore {
            // 恢复中的探索会话需确认没有工具子进程，且有输入提示或满足无 Hook 的静默阈值。
            let known_process = self
                .child_pid
                .is_some_and(|pid| sys.process(Pid::from_u32(pid)).is_some());
            known_process
                && !has_children
                && !guard.synchronized_output
                && ((!guard.has_stop_hook && elapsed >= Duration::from_secs(15))
                    || (elapsed >= Duration::from_millis(silence_ms)
                        && has_restored_explore_idle_prompt(&guard)))
        } else if self.provider_id == "shell" {
            !has_children && elapsed >= Duration::from_millis(silence_ms)
        } else if guard.state == AgentState::Starting {
            if guard.explicit_ready {
                true
            } else if self.expects_bracketed_paste {
                guard.term.mode().contains(TermMode::BRACKETED_PASTE)
                    && elapsed >= Duration::from_millis(1200)
            } else if !self.ready_patterns.is_empty() {
                elapsed >= Duration::from_millis(3500)
                    && matches_screen_tail_patterns(&guard.term, &self.ready_patterns)
            } else {
                false
            }
        } else if guard.has_stop_hook {
            guard.ctrl_c_interrupt_at.is_some_and(|ts| {
                ts.elapsed() >= Duration::from_millis(3000)
                    && elapsed >= Duration::from_millis(3000)
            })
        } else {
            (!has_children && elapsed >= Duration::from_secs(15))
                || elapsed >= Duration::from_secs(30)
        };
        if settled {
            guard.state = AgentState::Idle;
            guard.revalidate_amend_explore = false;
            guard.explicit_ready = true;
            guard.ctrl_c_interrupt_at = None;
            self.cold_start_timed_out.store(false, Ordering::Release);
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn has_active_children(&self, sys: &System) -> bool {
        let Some(root_pid) = self.child_pid else {
            return false;
        };
        let parent = Pid::from_u32(root_pid);
        sys.processes().values().any(|p| p.parent() == Some(parent))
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
                }
                self.cancel_active_paste_commit();
                return Ok(false);
            }
            if let Ok(mut q) = self.deferred_user_inputs.lock()
                && self.paste_submitting.load(Ordering::Acquire)
            {
                q.push((bytes.to_vec(), is_submit, scroll));
                return Ok(false);
            }
        }
        apply_user_input_inner(
            &self.state,
            &self.writer,
            &self.revision,
            &self.business_pty_gate,
            bytes,
            is_submit,
            scroll,
        )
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
            guard.pty_io_revision = guard.pty_io_revision.wrapping_add(1);
            let _ = self.writer.write_bytes(bytes);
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
        let cleared_primary = self
            .state
            .lock()
            .map(|mut guard| clear_primary_scrollback_and_viewport(&mut guard))
            .unwrap_or(false);
        if cleared_primary {
            self.revision.fetch_add(1, Ordering::Relaxed);
        }
        self.writer.write_bytes(b"\x0c")?;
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

    fn compose_message_with_first_hint(&self, mut message: String) -> (String, bool) {
        if let Ok(guard) = self.state.lock()
            && self.use_first_message_hint
            && !guard.first_message_sent
        {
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
            return (message, true);
        }
        (message, false)
    }

    /// 复用空闲终端前按需单次独立写入上下文紧缩命令（绝不进 bracketed paste、绝不置脏草稿锁）
    pub fn try_submit_pre_compact_if_idle(&self, compact_cmd: &str) -> bool {
        let cmd = compact_cmd.trim();
        if cmd.is_empty() || cmd.contains('\r') || cmd.contains('\n') {
            return false;
        }
        let Ok(_write_guard) = self.write_queue_lock.acquire() else {
            return false;
        };
        let Ok(_business_write) = BusinessPtyWrite::begin(&self.business_pty_gate) else {
            return false;
        };
        {
            let Ok(guard) = self.state.lock() else {
                return false;
            };
            let ready = self.is_alive()
                && !self.draft_dirty_needs_manual_check.load(Ordering::Acquire)
                && !self.paste_submitting.load(Ordering::Acquire)
                && guard.state == AgentState::Idle
                && !guard.waiting_user_cooldown
                && guard.last_unsubmitted_keystroke_at.is_none()
                && guard
                    .stop_idle_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
            if !ready {
                return false;
            }
        }
        if let Err(err) = self.writer.write_bytes(format!("{cmd}\r").as_bytes()) {
            eprintln!(
                "[arbiter-swarm] 复用终端 @{} 预紧缩命令写入失败: {err:#}",
                self.agent_name
            );
            return false;
        }
        if self.agent_state() == AgentState::Idle {
            self.set_explicit_state(AgentState::Busy);
        }
        true
    }

    /// 通过串行写队列与 Bracketed Paste / 单行落盘指针协议注入消息并动态延迟发送回车
    pub fn inject_bracketed_paste(&self, message: String) -> Result<()> {
        let write_guard = self.write_queue_lock.acquire()?;
        let _business_write = BusinessPtyWrite::begin(&self.business_pty_gate)?;
        if self.draft_dirty_needs_manual_check.load(Ordering::Acquire) {
            return Err(anyhow::Error::new(
                PasteInjectError::DraftDirtyManualCheckRequired,
            ));
        }
        if !self.is_alive() {
            return Err(anyhow::Error::new(PasteInjectError::TerminalExited));
        }

        let (full_message, consumed_first_hint) = self.compose_message_with_first_hint(message);
        let bracketed = self.is_bracketed_paste_enabled();
        let explicit_ready = self.is_explicit_ready();
        let is_multiline = full_message.contains('\n') || full_message.contains('\r');

        let wire_text = if is_multiline && !bracketed && !explicit_ready {
            return Err(anyhow::Error::new(
                PasteInjectError::BracketedPasteRequiredForMultiline,
            ));
        } else if (is_multiline && full_message.len() > 2048)
            || (is_multiline && !bracketed && explicit_ready)
        {
            let commit_id = NEXT_COMMIT_ID.fetch_add(1, Ordering::Relaxed);
            let (line, _) =
                write_prompt_inject_file(&self.prompts_dir, commit_id, &full_message)?;
            line
        } else {
            full_message
        };

        if !bracketed && (wire_text.contains('\n') || wire_text.contains('\r')) {
            return Err(anyhow::Error::new(
                PasteInjectError::BracketedPasteRequiredForMultiline,
            ));
        }

        let (payload, delay_ms) = if bracketed {
            let delay = 200 + ((wire_text.len() * 300) / 2048).min(300);
            (format!("\x1b[200~{wire_text}\x1b[201~"), delay as u64)
        } else {
            let delay = 120 + ((wire_text.len() * 80) / 512).min(80);
            (wire_text, delay as u64)
        };

        if let Ok(mut q) = self.deferred_user_inputs.lock() {
            q.clear();
        }
        self.paste_submitting.store(true, Ordering::Release);
        if let Ok(mut g) = self.last_inject_at.lock() {
            *g = Some(Instant::now());
        }
        let submitting_guard = PasteSubmittingGuard {
            submitting: self.paste_submitting.clone(),
            last_inject_at: self.last_inject_at.clone(),
            revision: self.revision.clone(),
            deferred_user_inputs: self.deferred_user_inputs.clone(),
            active_paste_commit: None,
            armed: true,
        };

        self.writer.write_bytes(payload.as_bytes())?;

        if let Ok(mut guard) = self.state.lock() {
            if consumed_first_hint {
                guard.first_message_sent = true;
            }
            guard.state = AgentState::Busy;
            guard.waiting_user_cooldown = false;
            guard.last_unsubmitted_keystroke_at = None;
            guard.last_output_at = Instant::now();
            guard.ctrl_c_interrupt_at = None;
            guard.stop_idle_at = None;
        }
        if consumed_first_hint {
            self.sync_host_meta();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);

        let state_ref = self.state.clone();
        let gate_ref = self.business_pty_gate.clone();
        let writer_ref = self.writer.clone();
        let dirty_flag_ref = self.draft_dirty_needs_manual_check.clone();
        let rev_ref = self.revision.clone();
        let alive_ref = self.alive.clone();
        let deferred_ref = self.deferred_user_inputs.clone();
        let submitting_ref = self.paste_submitting.clone();
        let last_inject_ref = self.last_inject_at.clone();
        thread::spawn(move || {
            let _guard = write_guard;
            let mut submitting_guard = submitting_guard;
            thread::sleep(Duration::from_millis(delay_ms));
            if !alive_ref.load(Ordering::SeqCst) {
                return;
            }
            let Ok(_business_write) = BusinessPtyWrite::begin(&gate_ref) else {
                return;
            };
            let submit_ok = writer_ref.write_bytes(b"\r").is_ok();
            if submit_ok {
                if let Ok(mut state) = state_ref.lock()
                    && state.state == AgentState::Idle
                {
                    state.state = AgentState::Busy;
                    state.last_output_at = Instant::now();
                    state.stop_idle_at = None;
                }
                finish_paste_critical_state(
                    &state_ref,
                    &writer_ref,
                    &rev_ref,
                    &gate_ref,
                    &deferred_ref,
                    &submitting_ref,
                    None,
                    &last_inject_ref,
                    false,
                );
                rev_ref.fetch_add(1, Ordering::Relaxed);
                submitting_guard.disarm();
            } else {
                dirty_flag_ref.store(true, Ordering::Release);
            }
        });

        Ok(())
    }

    /// 可取消三阶段安全注入：单行落盘 + 注入前基线快照 + 可观测清草稿验证 + 真实 `\r` IO 回写
    pub fn inject_bracketed_paste_cancellable<F1, F2>(
        &self,
        message: String,
        mut on_before_submit: F1,
        on_commit_result: F2,
    ) -> Result<PasteCommitToken>
    where
        F1: FnMut() -> bool + Send + 'static,
        F2: FnOnce(std::result::Result<(), PasteInjectError>) + Send + 'static,
    {
        let write_guard = self.write_queue_lock.acquire()?;
        let _business_write = BusinessPtyWrite::begin(&self.business_pty_gate)?;
        if self.draft_dirty_needs_manual_check.load(Ordering::Acquire) {
            return Err(anyhow::Error::new(
                PasteInjectError::DraftDirtyManualCheckRequired,
            ));
        }
        if !self.is_alive() {
            return Err(anyhow::Error::new(PasteInjectError::TerminalExited));
        }

        let orig_multiline = message.contains('\n') || message.contains('\r');
        let (full_message, consumed_first_hint) = self.compose_message_with_first_hint(message);
        let commit_id = NEXT_COMMIT_ID.fetch_add(1, Ordering::Relaxed);
        let (single_line, marker) =
            if !full_message.contains('\n') && !full_message.contains('\r')
                && let Some(existing_marker) = extract_inject_marker(&full_message)
            {
                (full_message, existing_marker)
            } else {
                write_prompt_inject_file(&self.prompts_dir, commit_id, &full_message)?
            };
        if single_line.contains('\n') || single_line.contains('\r') {
            return Err(anyhow::Error::new(
                PasteInjectError::BracketedPasteRequiredForMultiline,
            ));
        }

        let bracketed = self.is_bracketed_paste_enabled();
        let pre_inject_tail_snapshot = self
            .state
            .lock()
            .map(|g| capture_tail_logical_lines(&g.term, 12))
            .unwrap_or_default();

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let token = PasteCommitToken {
            commit_id,
            cancel_flag: cancel_flag.clone(),
        };
        if let Ok(mut ac) = self.active_paste_commit.lock() {
            *ac = Some(token.clone());
        }
        if let Ok(mut q) = self.deferred_user_inputs.lock() {
            q.clear();
        }
        self.marker_observed_in_grid.store(false, Ordering::Release);
        self.paste_submitting.store(true, Ordering::Release);
        if let Ok(mut g) = self.last_inject_at.lock() {
            *g = Some(Instant::now());
        }
        let submitting_guard = PasteSubmittingGuard {
            submitting: self.paste_submitting.clone(),
            last_inject_at: self.last_inject_at.clone(),
            revision: self.revision.clone(),
            deferred_user_inputs: self.deferred_user_inputs.clone(),
            active_paste_commit: Some(self.active_paste_commit.clone()),
            armed: true,
        };

        let payload = if bracketed {
            format!("\x1b[200~{single_line}\x1b[201~")
        } else {
            single_line.clone()
        };
        if let Err(e) = self.writer.write_bytes(payload.as_bytes()) {
            return Err(anyhow::Error::new(PasteInjectError::IoError(e.to_string())));
        }

        if let Ok(mut guard) = self.state.lock() {
            if consumed_first_hint {
                guard.first_message_sent = true;
            }
            guard.waiting_user_cooldown = false;
            guard.last_unsubmitted_keystroke_at = None;
            guard.last_output_at = Instant::now();
        }
        if consumed_first_hint {
            self.sync_host_meta();
        }
        self.revision.fetch_add(1, Ordering::Relaxed);

        let total_wait_ms = if !orig_multiline {
            120u64
        } else {
            (180 + (single_line.len().min(800) / 10)) as u64
        };

        let state_ref = self.state.clone();
        let gate_ref = self.business_pty_gate.clone();
        let writer_ref = self.writer.clone();
        let alive_ref = self.alive.clone();
        let rev_ref = self.revision.clone();
        let clear_seq_ref = self.clear_draft_seq.clone();
        let active_commit_ref = self.active_paste_commit.clone();
        let submitting_ref = self.paste_submitting.clone();
        let marker_observed_ref = self.marker_observed_in_grid.clone();
        let deferred_ref = self.deferred_user_inputs.clone();
        let dirty_flag_ref = self.draft_dirty_needs_manual_check.clone();
        let last_inject_ref = self.last_inject_at.clone();

        thread::spawn(move || {
            let write_guard = write_guard;
            let mut submitting_guard = submitting_guard;
            let sample_tail_and_mark = || -> Vec<String> {
                let tail = state_ref
                    .lock()
                    .map(|g| capture_tail_logical_lines(&g.term, 12))
                    .unwrap_or_default();
                if tail.iter().any(|l| l.contains(&marker)) {
                    marker_observed_ref.store(true, Ordering::Release);
                }
                tail
            };

            let deadline = Instant::now() + Duration::from_millis(total_wait_ms);
            let mut aborted = false;
            loop {
                let _ = sample_tail_and_mark();
                if cancel_flag.load(Ordering::Acquire)
                    || !alive_ref.load(Ordering::SeqCst)
                    || !on_before_submit()
                {
                    aborted = true;
                    break;
                }
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                thread::sleep((deadline - now).min(Duration::from_millis(20)));
            }
            if !aborted {
                let _ = sample_tail_and_mark();
                if cancel_flag.load(Ordering::Acquire)
                    || !alive_ref.load(Ordering::SeqCst)
                    || !on_before_submit()
                {
                    aborted = true;
                }
            }

            let clear_critical_state = |discard_deferred: bool| {
                finish_paste_critical_state(
                    &state_ref,
                    &writer_ref,
                    &rev_ref,
                    &gate_ref,
                    &deferred_ref,
                    &submitting_ref,
                    Some(&active_commit_ref),
                    &last_inject_ref,
                    discard_deferred,
                );
            };

            // on_before_submit takes the workspace lock. Admit the final write
            // only after that callback returns, then recheck cancellation.
            let business_write = (!aborted)
                .then(|| BusinessPtyWrite::begin(&gate_ref).ok())
                .flatten()
                .filter(|_| !cancel_flag.load(Ordering::Acquire));
            let Some(business_write) = business_write else {
                if !alive_ref.load(Ordering::SeqCst) {
                    clear_critical_state(true);
                    rev_ref.fetch_add(1, Ordering::Relaxed);
                    submitting_guard.disarm();
                    drop(write_guard);
                    on_commit_result(Err(PasteInjectError::TerminalExited));
                    return;
                }

                // 决定取消前最后采样一次，确保未漏掉刚上屏的标记
                let _ = sample_tail_and_mark();
                let clear_seq = clear_seq_ref
                    .lock()
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.clone())
                    .unwrap_or_else(|| DEFAULT_CLEAR_DRAFT_SEQ.to_vec());
                let clear_io_ok = BusinessPtyWrite::begin(&gate_ref)
                    .and_then(|_write| writer_ref.write_bytes(&clear_seq))
                    .is_ok();

                let mut draft_clear_confirmed = false;
                if clear_io_ok {
                    let poll_deadline = Instant::now() + Duration::from_millis(250);
                    loop {
                        let tail = sample_tail_and_mark();
                        if marker_observed_ref.load(Ordering::Acquire)
                            && !tail.iter().any(|l| l.contains(&marker))
                            && tail == pre_inject_tail_snapshot
                        {
                            draft_clear_confirmed = true;
                            break;
                        }
                        let now = Instant::now();
                        if now >= poll_deadline {
                            break;
                        }
                        thread::sleep((poll_deadline - now).min(Duration::from_millis(25)));
                    }
                }

                if clear_io_ok && draft_clear_confirmed {
                    clear_critical_state(false);
                    rev_ref.fetch_add(1, Ordering::Relaxed);
                    submitting_guard.disarm();
                    drop(write_guard);
                    on_commit_result(Err(PasteInjectError::Cancelled));
                } else {
                    clear_critical_state(true);
                    dirty_flag_ref.store(true, Ordering::Release);
                    rev_ref.fetch_add(1, Ordering::Relaxed);
                    submitting_guard.disarm();
                    drop(write_guard);
                    on_commit_result(Err(PasteInjectError::CancelledDraftUnclear));
                }
                return;
            };
            let submit_res = writer_ref.write_bytes(b"\r");

            match submit_res {
                Ok(()) => {
                    if let Ok(mut guard) = state_ref.lock() {
                        guard.state = AgentState::Busy;
                        guard.waiting_user_cooldown = false;
                        guard.last_unsubmitted_keystroke_at = None;
                        guard.last_output_at = Instant::now();
                        guard.ctrl_c_interrupt_at = None;
                        guard.stop_idle_at = None;
                    }
                    clear_critical_state(false);
                    drop(business_write);
                    rev_ref.fetch_add(1, Ordering::Relaxed);
                    submitting_guard.disarm();
                    drop(write_guard);
                    on_commit_result(Ok(()));
                }
                Err(e) => {
                    clear_critical_state(true);
                    drop(business_write);
                    dirty_flag_ref.store(true, Ordering::Release);
                    rev_ref.fetch_add(1, Ordering::Relaxed);
                    submitting_guard.disarm();
                    drop(write_guard);
                    on_commit_result(Err(PasteInjectError::SubmitIoUncertain(e.to_string())));
                }
            }
        });

        Ok(token)
    }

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

    pub fn kill(&self) {
        self.finish_close_preparation(true);
        self.cancel_active_paste_commit();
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

fn apply_user_input_inner(
    state: &Arc<Mutex<TermState>>,
    writer: &TerminalWriter,
    revision: &Arc<AtomicU64>,
    gate: &BusinessPtyGate,
    bytes: &[u8],
    is_submit: bool,
    scroll: bool,
) -> Result<bool> {
    let _business_write = BusinessPtyWrite::begin(gate)?;
    if let Ok(mut guard) = state.lock() {
        guard.pty_io_revision = guard.pty_io_revision.wrapping_add(1);
        if scroll {
            guard.term.scroll_display(Scroll::Bottom);
        }
        if bytes.contains(&0x03) {
            guard.ctrl_c_interrupt_at = Some(Instant::now());
        }
        if is_submit {
            guard.last_unsubmitted_keystroke_at = None;
            guard.waiting_user_cooldown = false;
            if guard.state == AgentState::WaitingApproval {
                guard.state = AgentState::Busy;
                guard.ctrl_c_interrupt_at = None;
                guard.stop_idle_at = None;
            }
        } else if !bytes.is_empty() {
            guard.last_unsubmitted_keystroke_at = Some(Instant::now());
        }
    }
    writer.write_bytes(bytes)?;
    if is_submit
        && let Ok(mut guard) = state.lock()
        && guard.state == AgentState::Idle
    {
        guard.state = AgentState::Busy;
        guard.last_output_at = Instant::now();
        guard.stop_idle_at = None;
    }
    revision.fetch_add(1, Ordering::Relaxed);
    Ok(is_submit)
}

struct PasteSubmittingGuard {
    submitting: Arc<AtomicBool>,
    last_inject_at: Arc<Mutex<Option<Instant>>>,
    revision: Arc<AtomicU64>,
    deferred_user_inputs: Arc<Mutex<Vec<(Vec<u8>, bool, bool)>>>,
    active_paste_commit: Option<Arc<Mutex<Option<PasteCommitToken>>>>,
    armed: bool,
}

impl PasteSubmittingGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PasteSubmittingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut q) = self.deferred_user_inputs.lock() {
            q.clear();
        }
        if let Ok(mut g) = self.last_inject_at.lock() {
            *g = Some(Instant::now());
        }
        self.submitting.store(false, Ordering::Release);
        if let Some(ac_ref) = &self.active_paste_commit
            && let Ok(mut ac) = ac_ref.lock()
        {
            *ac = None;
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_paste_critical_state(
    state_ref: &Arc<Mutex<TermState>>,
    writer_ref: &TerminalWriter,
    rev_ref: &Arc<AtomicU64>,
    gate: &BusinessPtyGate,
    deferred_ref: &Arc<Mutex<Vec<(Vec<u8>, bool, bool)>>>,
    submitting_ref: &Arc<AtomicBool>,
    active_commit_ref: Option<&Arc<Mutex<Option<PasteCommitToken>>>>,
    last_inject_ref: &Arc<Mutex<Option<Instant>>>,
    discard_deferred: bool,
) {
    let reset_flags = || {
        if let Ok(mut g) = last_inject_ref.lock() {
            *g = Some(Instant::now());
        }
        submitting_ref.store(false, Ordering::Release);
        if let Some(ac_ref) = active_commit_ref
            && let Ok(mut ac) = ac_ref.lock()
        {
            *ac = None;
        }
    };
    if discard_deferred {
        if let Ok(mut q) = deferred_ref.lock() {
            q.clear();
        }
        reset_flags();
        return;
    }
    loop {
        let batch = {
            let Ok(mut q) = deferred_ref.lock() else {
                reset_flags();
                break;
            };
            if q.is_empty() {
                reset_flags();
                break;
            }
            std::mem::take(&mut *q)
        };
        for (bytes, is_submit, scroll) in batch {
            let _ = apply_user_input_inner(
                state_ref, writer_ref, rev_ref, gate, &bytes, is_submit, scroll,
            );
        }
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

fn extract_inject_marker(line: &str) -> Option<String> {
    let idx = line.find("inject-")?;
    let rest = &line[idx..];
    let end = rest.find(".md")? + 3;
    let candidate = &rest[..end];
    if candidate.contains('/')
        || candidate.contains('\\')
        || candidate.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(candidate.to_string())
}

fn write_prompt_inject_file(
    prompts_dir: &Path,
    commit_id: u64,
    content: &str,
) -> Result<(String, String)> {
    std::fs::create_dir_all(prompts_dir)
        .with_context(|| format!("创建提示词落盘目录失败: {}", prompts_dir.display()))?;
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let marker = format!("inject-{ts_ms}-{commit_id}.md");
    let final_path = prompts_dir.join(&marker);
    let tmp_path = prompts_dir.join(format!(".{marker}.tmp"));
    std::fs::write(&tmp_path, content)
        .with_context(|| format!("写入临时指令文件失败: {}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, &final_path)
        .with_context(|| format!("原子重命名指令文件失败: {}", final_path.display()))?;
    let single_line = format!("请阅读并执行交接任务指令文件：{}", final_path.display());
    Ok((single_line, marker))
}

fn capture_tail_logical_lines<T>(term: &Term<T>, max_lines: usize) -> Vec<String> {
    let grid = term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    if rows == 0 || cols == 0 {
        return Vec::new();
    }
    let max_col = cols - 1;
    let mut logical_lines = Vec::new();
    let mut current = String::new();
    for r in 0..rows {
        let grid_line = &grid[Line(r as i32)];
        for col in 0..cols {
            let cell = &grid_line[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            current.push(cell.c);
            for z in cell.zerowidth().into_iter().flatten() {
                current.push(*z);
            }
        }
        let is_wrapped = grid_line[Column(max_col)].flags.contains(Flags::WRAPLINE);
        if !is_wrapped {
            logical_lines.push(current.trim_end().to_string());
            current.clear();
        }
    }
    if !current.is_empty() {
        logical_lines.push(current.trim_end().to_string());
    }
    while logical_lines.last().is_some_and(|l| l.is_empty()) {
        logical_lines.pop();
    }
    let keep_from = logical_lines.len().saturating_sub(max_lines);
    logical_lines.split_off(keep_from)
}

fn has_restored_explore_idle_prompt(state: &TermState) -> bool {
    if state.osc.progress.is_some_and(|progress| {
        progress.state == ProgressState::Indeterminate
            || (progress.state == ProgressState::Normal && progress.percent < 100)
    }) {
        return false;
    }

    let grid = state.term.grid();
    let cursor = grid.cursor.point;
    let cursor_row = cursor.line.0.max(0) as usize;
    let abs_line = state.evicted_lines as usize + grid.history_size() + cursor_row;
    let marked_prompt = state.osc.prompt_marks.back().is_some_and(|mark| {
        mark.kind == PromptMarkKind::PromptStart && mark.abs_line == abs_line
    });
    let lines = screen_lines(&state.term);
    let prompt_at_cursor = lines.get(cursor_row).is_some_and(|line| {
        let text = line.trim_start();
        text.starts_with(['❯', '›', '>', '»', '➜'])
            && text
                .chars()
                .nth(1)
                .is_none_or(char::is_whitespace)
            && cursor.column.0 <= line.len() - text.len() + 2
    });
    (marked_prompt || prompt_at_cursor)
        && !lines
            .iter()
            .rev()
            .filter(|line| !line.is_empty())
            .take(20)
            .any(|line| {
                let text = line.trim_start().to_ascii_lowercase();
                text.contains("esc to interrupt")
                    || text.contains("esc to cancel")
                    || text.contains("ctrl+c to interrupt")
                    || text.starts_with(|ch: char| ('\u{2801}'..='\u{28ff}').contains(&ch))
            })
}

fn matches_screen_tail_patterns<T: EventListener>(term: &Term<T>, regexes: &[Regex]) -> bool {
    if regexes.is_empty() {
        return false;
    }
    let content = term.renderable_content();
    let total_rows = term.screen_lines();
    let check_from = total_rows.saturating_sub(6);
    let mut tail_lines: HashMap<usize, String> = HashMap::new();

    for indexed in content.display_iter {
        if let Some(vp) = point_to_viewport(content.display_offset, indexed.point)
            && vp.line >= check_from
            && !indexed.cell.flags.contains(Flags::WIDE_CHAR_SPACER)
        {
            tail_lines.entry(vp.line).or_default().push(indexed.cell.c);
        }
    }

    for text in tail_lines.values() {
        let trimmed = text.trim();
        if !trimmed.is_empty() && regexes.iter().any(|r| r.is_match(trimmed)) {
            return true;
        }
    }
    false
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
    let mut previous_keeps_break = false;
    let mut continuation: Option<(usize, bool)> = None;
    let mut structure = CopyLineStructure::default();
    if smart {
        // 围栏与列表头可能在选区外，从保留历史重建选区起点的结构状态。
        for abs_line in 0..r0 {
            let row = &grid[Line((abs_line - history_size as isize) as i32)];
            previous_keeps_break = structure.keeps_break(row, previous_wrap);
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
                    first_cell.get_or_insert((col, wide || is_cjk_char(cell.c)));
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
            let keeps_break = structure.keeps_break(grid_line, previous_wrap)
                || (previous_wrap && previous_keeps_break)
                || smart_copy_keeps_break(trimmed);
            previous_keeps_break = keeps_break;

            let (text_end, last_char, ends_wide) = last_cell;
            if let Some((indent, starts_wide)) = first_cell.filter(|_| !keeps_break) {
                if let Some((previous_indent, previous_ends_wide)) = continuation
                    && !previous_wrap
                    && indent >= previous_indent
                    && indent - previous_indent <= 3
                    && selected.trim_start().starts_with(char::is_alphanumeric)
                {
                    join = true;
                    if !previous_ends_wide && !starts_wide {
                        out.push(' ');
                    }
                    selected = selected.trim_start();
                }
                // 词折行通常只留下容纳不下一个词的空间。明显短于视口的行保留换行。
                let near_right_edge = cols.saturating_sub(text_end) <= (cols / 4).min(8)
                    && text_end.saturating_sub(indent) >= cols * 3 / 4;
                let ends_mid_sentence = last_char.is_alphanumeric()
                    || matches!(last_char, ',' | '，' | '、' | ';' | '；');
                continuation = (near_right_edge && ends_mid_sentence && !selected.is_empty())
                    .then_some((indent, ends_wide));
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
    list_indent: Option<usize>,
}

impl CopyLineStructure {
    fn keeps_break(&mut self, row: &Row<Cell>, wrapped: bool) -> bool {
        if wrapped {
            return self.fence.is_some() || self.list_indent.is_some();
        }
        let cells = &row[..];
        let Some(indent) = cells.iter().position(|cell| !cell.c.is_whitespace()) else {
            // 松散列表的段落之间允许空行，下一非空行才决定是否退出列表。
            return true;
        };
        let cells = &cells[indent..];
        let first = cells[0].c;
        let fence_width = if matches!(first, '`' | '~') {
            cells.iter().take_while(|cell| cell.c == first).count()
        } else {
            0
        };
        if let Some((opener, width)) = self.fence {
            if first == opener
                && fence_width >= width
                && cells[fence_width..]
                    .iter()
                    .all(|cell| cell.c.is_whitespace())
            {
                self.fence = None;
            }
            return true;
        }
        if fence_width >= 3
            && (first != '`' || cells[fence_width..].iter().all(|cell| cell.c != '`'))
        {
            self.fence = Some((first, fence_width));
            return true;
        }

        let mut rest = cells[1..].iter().map(|cell| cell.c);
        let list_item = match first {
            '-' | '*' | '+' | '•' => rest.next().is_some_and(char::is_whitespace),
            '[' => matches!(rest.next(), Some(' ' | 'x' | 'X')) && rest.next() == Some(']'),
            '0'..='9' => {
                matches!(rest.find(|ch| !ch.is_ascii_digit()), Some('.' | ')'))
                    && rest.next().is_some_and(char::is_whitespace)
            }
            _ => false,
        };
        if list_item {
            self.list_indent = Some(
                self.list_indent
                    .map_or(indent, |current| current.min(indent)),
            );
            return true;
        }
        if self
            .list_indent
            .is_some_and(|list_indent| indent > list_indent)
        {
            return true;
        }
        self.list_indent = None;
        false
    }
}

fn smart_copy_keeps_break(line: &str) -> bool {
    let Some(first) = line.chars().next() else {
        return true;
    };
    if "-*+•#>[$%❯➜λ»<{}@".contains(first)
        || line.contains('|')
        || line
            .chars()
            .any(|ch| ('\u{2500}'..='\u{259f}').contains(&ch))
    {
        return true;
    }

    let mut words = line.split_whitespace();
    let prefix = words.next().unwrap_or_default();
    let prompt_prefix = prefix.contains('@') || prefix.starts_with(['~', '/']);
    let after_digits = line.trim_start_matches(|ch: char| ch.is_ascii_digit());
    let numbered_or_timestamped = after_digits.len() != line.len()
        && (after_digits.starts_with(". ")
            || after_digits.starts_with(") ")
            || after_digits.starts_with(':')
            || after_digits.starts_with('-'));
    numbered_or_timestamped
        || (prompt_prefix && prefix.ends_with(['$', '#', '%', '>']))
        || words.take(3).any(|word| {
            matches!(word, "$" | "❯" | "➜") || (prompt_prefix && matches!(word, "#" | "%" | ">"))
        })
        || line.starts_with("diff --git ")
        || line.starts_with("PS ")
}

fn has_visible_text_change(chunk: &[u8]) -> bool {
    chunk.iter().any(|&b| b >= 0x20 && b != 0x7f)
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
            side_chat_receipt: None,
            triggers: TriggerEngine::default(),
            reset_epoch: 0,
            first_message_sent: false,
            has_stop_hook: false,
            explicit_ready: false,
            revalidate_amend_explore: false,
            ctrl_c_interrupt_at: None,
            stop_idle_at: None,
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
            on_wakeup: Some(wake_cb),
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
                bin: "/bin/sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "i=0; while [ $i -lt 30 ]; do echo \"item-$i\"; i=$((i+1)); done; printf '\\033]52;c;b3NjNTI=\\007'; sleep 1".to_string(),
                ],
                cwd: std::env::temp_dir(),
                env: HashMap::new(),
                approval_patterns: Vec::new(),
                shell_integration: false,
                palette: None,
                use_first_message_hint: false,
                first_message_hint: String::new(),
                initial_first_message_sent: true,
                has_stop_hook: false,
                cols: 40,
                rows: 12,
                created_at_unix: 0,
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
