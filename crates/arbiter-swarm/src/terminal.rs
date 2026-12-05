use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config as TermConfig, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{self, Color, CursorShape, NamedColor};
use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use regex::Regex;
use sysinfo::{Pid, ProcessesToUpdate, System};
use uuid::Uuid;

use crate::protocol::AgentState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCursorShape {
    Block,
    Beam,
    Underline,
    Hidden,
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
    pub strikethrough: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone)]
pub struct TerminalRow {
    pub spans: Vec<TerminalSpan>,
    /// 逐列原始字符与列宽（1=半角，2=全角首列，0=全角占位格）
    pub cells: Vec<(char, u8)>,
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
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
    pub mouse_mode: bool,
    pub sgr_mouse: bool,
    pub alternate_scroll: bool,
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
}

impl EventListener for PtyEventListener {
    fn send_event(&self, event: TermEvent) {
        if let TermEvent::Title(raw) = event {
            let clean = normalize_osc_title(&raw);
            if let Ok(mut g) = self.title_state.lock()
                && g.osc_title != clean
            {
                g.osc_title = clean;
                self.revision.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn normalize_osc_title(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "pwsh"
            | "powershell"
            | "agy"
            | "claude"
            | "codex"
            | "gemini"
            | "opencode"
            | "cursor-agent"
            | "agent"
            | "grok"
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
    ) {
        return None;
    }
    if t.starts_with('/') || t.starts_with("~/") || t.contains('\\') {
        return None;
    }
    let single_line: String = t
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(64)
        .collect();
    (!single_line.is_empty()).then_some(single_line)
}

struct TermState {
    term: Term<PtyEventListener>,
    cols: usize,
    rows: usize,
    state: AgentState,
    last_output_at: Instant,
    is_focused: bool,
    last_unsubmitted_keystroke_at: Option<Instant>,
    waiting_user_cooldown: bool,
    first_message_sent: bool,
}

pub struct TerminalSpawnConfig {
    pub workspace_id: Uuid,
    pub agent_name: String,
    pub role: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: Option<String>,
    pub phase_tag: Option<String>,
    pub session_id: Option<String>,
    pub session_title: Option<String>,
    pub custom_title: Option<String>,
    pub auto_titled: bool,
    pub bin: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub approval_patterns: Vec<String>,
    pub use_first_message_hint: bool,
    pub first_message_hint: String,
    pub initial_first_message_sent: bool,
    pub cols: u16,
    pub rows: u16,
    /// 会话首次创建时间（秒）；`0` 表示未知，spawn 时填当前时间
    pub created_at_unix: u64,
}

/// 托管原生交互式 CLI 终端实例（portable-pty + alacritty_terminal）
pub struct ManagedTerminal {
    pub workspace_id: Uuid,
    pub agent_name: String,
    pub role: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model: Option<String>,
    phase_tag: Mutex<Option<String>>,
    pub cwd: PathBuf,
    pub spawned_unix: u64,
    /// 会话首次创建时间（秒，跨重启保持），仅用于侧栏排序，与 `spawned_unix` 解耦
    pub created_at_unix: u64,
    pub use_first_message_hint: bool,
    first_message_hint: Mutex<String>,
    session_id: Mutex<Option<String>>,
    title_state: Arc<Mutex<TerminalTitleState>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    child_pid: Option<u32>,
    state: Arc<Mutex<TermState>>,
    cached_snapshot: Mutex<Option<Arc<TerminalSnapshot>>>,
    alive: Arc<AtomicBool>,
    revision: Arc<AtomicU64>,
}

impl ManagedTerminal {
    pub fn spawn(
        cfg: TerminalSpawnConfig,
        on_wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Arc<Self>> {
        let pty_system = native_pty_system();
        let cols = cfg.cols.max(40);
        let rows = cfg.rows.max(12);
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("打开本地 PTY 失败")?;

        let clean_cwd = arbiter_workspace::strip_windows_verbatim_prefix(cfg.cwd.clone());
        #[cfg(target_os = "windows")]
        let (resolved_bin, resolved_args) = resolve_windows_launch(&cfg.bin, &cfg.args, &cfg.env);
        #[cfg(not(target_os = "windows"))]
        let (resolved_bin, resolved_args) = (resolve_shell_or_bin(&cfg.bin), cfg.args.clone());

        let mut cmd = CommandBuilder::new(&resolved_bin);
        cmd.cwd(&clean_cwd);
        for arg in &resolved_args {
            cmd.arg(arg);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Arbiter");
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
            cmd.env("LANG", "en_US.UTF-8");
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
                cmd.env("LC_CTYPE", "UTF-8");
            }
        }
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("启动原生 CLI 进程失败: {}", resolved_bin))?;
        let child_pid = child.process_id();
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .context("克隆 PTY Reader 失败")?;
        let writer = pair.master.take_writer().context("获取 PTY Writer 失败")?;

        let dims = PtyDimensions {
            cols: cols as usize,
            rows: rows as usize,
        };
        let alive = Arc::new(AtomicBool::new(true));
        let revision = Arc::new(AtomicU64::new(1));
        let title_state = Arc::new(Mutex::new(TerminalTitleState {
            osc_title: None,
            session_title: cfg.session_title.filter(|s| !s.trim().is_empty()),
            custom_title: cfg.custom_title.filter(|s| !s.trim().is_empty()),
            auto_titled: cfg.auto_titled,
        }));
        let listener = PtyEventListener {
            title_state: title_state.clone(),
            revision: revision.clone(),
        };
        let term = Term::new(TermConfig::default(), &dims, listener);

        let state = Arc::new(Mutex::new(TermState {
            term,
            cols: cols as usize,
            rows: rows as usize,
            state: AgentState::Starting,
            last_output_at: Instant::now(),
            is_focused: false,
            last_unsubmitted_keystroke_at: None,
            waiting_user_cooldown: false,
            first_message_sent: cfg.initial_first_message_sent,
        }));

        let writer_arc = Arc::new(Mutex::new(writer));
        let spawned_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let approval_regexes = build_approval_regexes(&cfg.approval_patterns);

        // 后台读线程：消费 PTY 输出并驱动 alacritty_terminal 网格 + 审批提示检测
        {
            let state_ref = state.clone();
            let alive_ref = alive.clone();
            let rev_ref = revision.clone();
            thread::spawn(move || {
                let mut reader = reader;
                let mut processor: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
                let mut buf = [0u8; 8192];
                let mut last_approval_check = Instant::now() - Duration::from_secs(1);
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            if let Ok(mut guard) = state_ref.lock() {
                                processor.advance(&mut guard.term, chunk);
                                let visible_change = has_visible_text_change(chunk);
                                if visible_change {
                                    guard.last_output_at = Instant::now();
                                }
                                let should_check_approval = !approval_regexes.is_empty()
                                    && (last_approval_check.elapsed()
                                        >= Duration::from_millis(120)
                                        || chunk
                                            .iter()
                                            .any(|&b| matches!(b, b'?' | b']' | b':' | b'\n')));
                                if should_check_approval {
                                    last_approval_check = Instant::now();
                                    if matches_screen_approval(&guard.term, &approval_regexes) {
                                        guard.state = AgentState::WaitingApproval;
                                    } else if guard.state != AgentState::WaitingApproval
                                        && visible_change
                                    {
                                        guard.state = AgentState::Busy;
                                    }
                                } else if guard.state != AgentState::WaitingApproval
                                    && visible_change
                                {
                                    guard.state = AgentState::Busy;
                                }
                            }
                            rev_ref.fetch_add(1, Ordering::Relaxed);
                            if let Some(cb) = &on_wakeup {
                                cb();
                            }
                        }
                        Err(_) => break,
                    }
                }
                alive_ref.store(false, Ordering::SeqCst);
                if let Ok(mut guard) = state_ref.lock() {
                    guard.state = AgentState::Exited;
                }
                rev_ref.fetch_add(1, Ordering::Relaxed);
                if let Some(cb) = &on_wakeup {
                    cb();
                }
            });
        }

        let clean_provider_name = {
            let trimmed = cfg.provider_name.trim();
            if trimmed.is_empty() {
                cfg.provider_id.clone()
            } else {
                trimmed.to_string()
            }
        };
        let clean_model = cfg
            .model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let clean_phase_tag = cfg
            .phase_tag
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Ok(Arc::new(Self {
            workspace_id: cfg.workspace_id,
            agent_name: cfg.agent_name,
            role: cfg.role,
            provider_id: cfg.provider_id,
            provider_name: clean_provider_name,
            model: clean_model,
            phase_tag: Mutex::new(clean_phase_tag),
            cwd: clean_cwd,
            spawned_unix,
            created_at_unix: if cfg.created_at_unix == 0 {
                spawned_unix
            } else {
                cfg.created_at_unix
            },
            use_first_message_hint: cfg.use_first_message_hint,
            first_message_hint: Mutex::new(cfg.first_message_hint),
            session_id: Mutex::new(cfg.session_id),
            title_state,
            master: Mutex::new(pair.master),
            writer: writer_arc,
            child: Mutex::new(child),
            child_pid,
            state,
            cached_snapshot: Mutex::new(None),
            alive,
            revision,
        }))
    }

    pub fn child_pid(&self) -> Option<u32> {
        self.child_pid
    }

    pub fn model(&self) -> Option<String> {
        self.model.clone()
    }

    pub fn phase_tag(&self) -> Option<String> {
        self.phase_tag.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_phase_tag(&self, tag: Option<String>) -> bool {
        let clean = tag.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Ok(mut g) = self.phase_tag.lock()
            && *g != clean
        {
            *g = clean;
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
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
        let clean = sid.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Ok(mut g) = self.session_id.lock()
            && *g != clean
        {
            *g = clean;
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn display_title(&self) -> String {
        if let Ok(g) = self.title_state.lock() {
            if let Some(c) = &g.custom_title
                && !c.trim().is_empty()
            {
                return c.clone();
            }
            if let Some(s) = &g.session_title
                && !s.trim().is_empty()
            {
                return s.clone();
            }
            if let Some(o) = &g.osc_title
                && !o.trim().is_empty()
            {
                return o.clone();
            }
        }
        self.agent_name.clone()
    }

    pub fn session_title(&self) -> Option<String> {
        self.title_state
            .lock()
            .ok()
            .and_then(|g| g.session_title.clone())
    }

    pub fn set_session_title(&self, title: Option<String>) -> bool {
        let clean = title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Ok(mut g) = self.title_state.lock()
            && g.session_title != clean
        {
            g.session_title = clean;
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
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
        if let Ok(mut g) = self.title_state.lock() {
            let changed = g.session_title.as_deref() != Some(&clean) || !g.auto_titled;
            if changed {
                g.session_title = Some(clean);
                g.auto_titled = true;
                self.revision.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn custom_title(&self) -> Option<String> {
        self.title_state
            .lock()
            .ok()
            .and_then(|g| g.custom_title.clone())
    }

    pub fn set_custom_title(&self, title: Option<String>) -> bool {
        let clean = title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Ok(mut g) = self.title_state.lock() {
            let clear_auto = clean.is_none() && g.auto_titled;
            if g.custom_title != clean || clear_auto {
                g.custom_title = clean;
                if clear_auto {
                    g.auto_titled = false;
                }
                self.revision.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn is_focused(&self) -> bool {
        self.state.lock().map(|g| g.is_focused).unwrap_or(false)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn agent_state(&self) -> AgentState {
        self.state
            .lock()
            .map(|g| g.state)
            .unwrap_or(AgentState::Exited)
    }

    pub fn set_explicit_state(&self, new_state: AgentState) {
        if let Ok(mut guard) = self.state.lock() {
            guard.state = new_state;
            if new_state == AgentState::Idle {
                guard.last_output_at = Instant::now();
            }
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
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

    /// 通用忙闲判断：shell 需无活跃子进程且输出静默；AI CLI 允许常驻 MCP 子进程存在，输出静默超 3.5s 即结算为空闲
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
        let settled = if self.provider_id == "shell" {
            !has_children && elapsed >= Duration::from_millis(silence_ms)
        } else {
            (!has_children && elapsed >= Duration::from_millis(silence_ms))
                || elapsed >= Duration::from_millis(3500)
        };
        if settled {
            guard.state = AgentState::Idle;
            self.revision.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    fn has_active_children(&self, sys: &System) -> bool {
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

    /// 人类手动键盘输入（显式区分是否为提交回车，避免换行插入误清 10 秒防抢占冷却）
    pub fn write_user_input_ex(&self, bytes: &[u8], is_submit: bool) -> Result<bool> {
        if let Ok(mut guard) = self.state.lock() {
            guard.term.scroll_display(Scroll::Bottom);
            if is_submit {
                guard.last_unsubmitted_keystroke_at = None;
                guard.waiting_user_cooldown = false;
                if guard.state == AgentState::WaitingApproval {
                    guard.state = AgentState::Busy;
                }
            } else if !bytes.is_empty() {
                guard.last_unsubmitted_keystroke_at = Some(Instant::now());
            }
        }
        if let Ok(mut w) = self.writer.lock() {
            w.write_all(bytes)?;
            w.flush()?;
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(is_submit)
    }

    /// 人类手动键盘输入（返回 true 表示本次输入包含普通提交回车，可用于重置自动跳数）
    pub fn write_user_input(&self, bytes: &[u8]) -> Result<bool> {
        let is_submit = bytes == b"\r" || bytes == b"\n";
        self.write_user_input_ex(bytes, is_submit)
    }

    /// 粘贴用户输入文本（自动感知终端当前是否开启 Bracketed Paste 模式，粘贴多行不计为提交）
    pub fn paste_user_text(&self, text: &str) -> Result<bool> {
        let use_bracketed = self.is_bracketed_paste_enabled();
        if use_bracketed {
            let payload = format!("\x1b[200~{text}\x1b[201~");
            self.write_user_input_ex(payload.as_bytes(), false)
        } else {
            self.write_user_input_ex(text.as_bytes(), false)
        }
    }

    /// 向底层 PTY 直接写入原始字节序列（用于滚轮鼠标回报/控制序列透传，不触发用户输入滚动复位或冷却）
    pub fn write_pty_raw(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if let Ok(mut w) = self.writer.lock() {
            let _ = w.write_all(bytes);
            let _ = w.flush();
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

    /// 动态更新尚待发送的首次派单提示词
    pub fn set_first_message_hint(&self, hint: String) {
        if let Ok(mut g) = self.first_message_hint.lock() {
            *g = hint;
        }
    }

    /// 通过 Bracketed Paste 协议注入多行消息并延迟 50ms 发送回车
    pub fn inject_bracketed_paste(&self, mut message: String) -> Result<()> {
        if let Ok(mut guard) = self.state.lock() {
            if self.use_first_message_hint && !guard.first_message_sent {
                guard.first_message_sent = true;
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
            guard.state = AgentState::Busy;
            guard.waiting_user_cooldown = false;
            guard.last_unsubmitted_keystroke_at = None;
            guard.last_output_at = Instant::now();
        }

        let payload = format!("\x1b[200~{message}\x1b[201~");
        {
            let mut w = self
                .writer
                .lock()
                .map_err(|e| anyhow::anyhow!("PTY writer 锁异常: {e}"))?;
            w.write_all(payload.as_bytes())?;
            w.flush()?;
        }

        let writer_ref = self.writer.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(180));
            if let Ok(mut w) = writer_ref.lock() {
                let _ = w.write_all(b"\r");
                let _ = w.flush();
            }
        });

        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        let cols = cols.max(20);
        let rows = rows.max(6);
        if let Ok(master) = self.master.lock() {
            master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })?;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.cols = cols as usize;
            guard.rows = rows as usize;
            guard.term.resize(PtyDimensions {
                cols: cols as usize,
                rows: rows as usize,
            });
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
        Ok(())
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
                app_cursor: false,
                bracketed_paste: false,
                alt_screen: false,
                mouse_mode: false,
                sgr_mouse: false,
                alternate_scroll: false,
                state: AgentState::Exited,
                is_focused: false,
                waiting_user_cooldown: false,
            };
        };

        let (cursor_shape, display_offset, app_cursor, bracketed_paste, alt_screen, mouse_mode, sgr_mouse, alternate_scroll) = {
            let content = guard.term.renderable_content();
            let cursor_shape = match content.cursor.shape {
                CursorShape::Beam => TerminalCursorShape::Beam,
                CursorShape::Underline => TerminalCursorShape::Underline,
                CursorShape::Hidden => TerminalCursorShape::Hidden,
                _ => TerminalCursorShape::Block,
            };
            (
                cursor_shape,
                content.display_offset,
                content.mode.contains(TermMode::APP_CURSOR),
                content.mode.contains(TermMode::BRACKETED_PASTE),
                content.mode.contains(TermMode::ALT_SCREEN),
                content.mode.intersects(TermMode::MOUSE_MODE),
                content.mode.contains(TermMode::SGR_MOUSE),
                content.mode.contains(TermMode::ALTERNATE_SCROLL),
            )
        };

        let (lines, (cursor_row, cursor_col), history_size) =
            extract_snapshot_rows(&guard.term, guard.cols, guard.rows);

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
            app_cursor,
            bracketed_paste,
            alt_screen,
            mouse_mode,
            sgr_mouse,
            alternate_scroll,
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
        let guard = self.state.lock().ok()?;
        extract_grid_text_from_term(&guard.term, start_abs, start_col, end_abs, end_col)
    }

    pub fn kill(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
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

fn build_approval_regexes(custom: &[String]) -> Vec<Regex> {
    let defaults = [
        r"\[Y/n\]",
        r"\[y/N\]",
        r"Yes,\s*allow",
        r"Enter to confirm",
        r"Do you want to proceed",
        r"Allow .*\?",
    ];
    let mut regs = Vec::new();
    for pat in defaults
        .iter()
        .copied()
        .chain(custom.iter().map(String::as_str))
    {
        if let Ok(r) = Regex::new(pat) {
            regs.push(r);
        }
    }
    regs
}

fn matches_screen_approval<T: EventListener>(term: &Term<T>, regexes: &[Regex]) -> bool {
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

fn extract_grid_text_from_term<T>(
    term: &Term<T>,
    start_abs: isize,
    start_col: usize,
    end_abs: isize,
    end_col: usize,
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
        if abs_line < 0 {
            (0, 0)
        } else if abs_line > max_abs {
            (max_abs, max_col)
        } else {
            (abs_line, col.min(max_col))
        }
    };

    let (mut r0, mut c0) = clamp_coord(start_abs, start_col);
    let (mut r1, mut c1) = clamp_coord(end_abs, end_col);
    if (r0, c0) > (r1, c1) {
        std::mem::swap(&mut r0, &mut r1);
        std::mem::swap(&mut c0, &mut c1);
    }

    let mut out = String::new();
    for abs_line in r0..=r1 {
        let grid_line = &grid[Line((abs_line - history_size as isize) as i32)];
        let col_start = if abs_line == r0 { c0 } else { 0 };
        let col_end = if abs_line == r1 { c1 } else { max_col };

        let mut row_text = String::new();
        for col in col_start..=col_end {
            let cell = &grid_line[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            row_text.push(cell.c);
            for z in cell.zerowidth().into_iter().flatten() {
                row_text.push(*z);
            }
        }

        let is_wrapped = grid_line[Column(max_col)].flags.contains(Flags::WRAPLINE);
        if is_wrapped {
            out.push_str(&row_text);
        } else {
            out.push_str(row_text.trim_end());
            if abs_line < r1 {
                out.push('\n');
            }
        }
    }

    if out.is_empty() { None } else { Some(out) }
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
) -> (Vec<TerminalRow>, (usize, usize), usize) {
    let content = term.renderable_content();
    let cursor_vp = point_to_viewport(content.display_offset, content.cursor.point);
    let display_offset = content.display_offset;
    let history_size = term.grid().history_size();

    let mut lines: Vec<TerminalRow> = (0..rows)
        .map(|_| TerminalRow {
            spans: Vec::new(),
            cells: vec![(' ', 1); cols],
        })
        .collect();

    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    struct SpanStyle {
        fg: Option<u32>,
        bg: Option<u32>,
        bold: bool,
        dim: bool,
        italic: bool,
        underline: bool,
        strikethrough: bool,
        hidden: bool,
    }

    let mut current_row_idx = usize::MAX;
    let mut cur_start_col = 0usize;
    let mut cur_col_len = 0usize;
    let mut cur_text = String::new();
    let mut cur_style = SpanStyle::default();
    let mut cur_is_ascii = true;

    let flush_span = |row_idx: usize,
                      lines: &mut Vec<TerminalRow>,
                      start_col: usize,
                      col_len: &mut usize,
                      text: &mut String,
                      style: SpanStyle| {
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
                underline: style.underline,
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
        if vp.line >= rows {
            continue;
        }
        let col = indexed.point.column.0;
        let flags = indexed.cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            if col < cols {
                lines[vp.line].cells[col] = (' ', 0);
            }
            continue;
        }

        let char_cols = if flags.contains(Flags::WIDE_CHAR) {
            2usize
        } else {
            1usize
        };
        if col < cols {
            lines[vp.line].cells[col] = (indexed.cell.c, char_cols as u8);
        }

        if vp.line != current_row_idx {
            flush_span(
                current_row_idx,
                &mut lines,
                cur_start_col,
                &mut cur_col_len,
                &mut cur_text,
                cur_style,
            );
            current_row_idx = vp.line;
        }

        let mut fg = color_to_rgb(indexed.cell.fg, content.colors);
        let mut bg = bg_color_to_rgb(indexed.cell.bg, content.colors);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
            if fg.is_none() {
                fg = Some(0x18181b);
            }
            if bg.is_none() {
                bg = Some(0xe4e4e7);
            }
        }
        let style = SpanStyle {
            fg,
            bg,
            bold: flags.contains(Flags::BOLD),
            dim: flags.contains(Flags::DIM) || is_dim_named_color(indexed.cell.fg),
            italic: flags.contains(Flags::ITALIC),
            underline: flags.intersects(Flags::ALL_UNDERLINES),
            strikethrough: flags.contains(Flags::STRIKEOUT),
            hidden: flags.contains(Flags::HIDDEN),
        };

        let ch = indexed.cell.c;
        let ch_ascii = ch.is_ascii();
        let can_merge = !cur_text.is_empty()
            && cur_is_ascii
            && ch_ascii
            && col == cur_start_col + cur_col_len
            && style == cur_style;

        if !can_merge {
            flush_span(
                current_row_idx,
                &mut lines,
                cur_start_col,
                &mut cur_col_len,
                &mut cur_text,
                cur_style,
            );
            cur_start_col = col;
            cur_col_len = 0;
            cur_style = style;
            cur_is_ascii = ch_ascii;
        }
        cur_col_len += char_cols;
        cur_text.push(ch);
    }
    flush_span(
        current_row_idx,
        &mut lines,
        cur_start_col,
        &mut cur_col_len,
        &mut cur_text,
        cur_style,
    );

    let cursor_rc = match cursor_vp {
        Some(p) => (p.line.min(rows.saturating_sub(1)), p.column.0),
        None => (0, 0),
    };
    (lines, cursor_rc, history_size)
}

fn color_to_rgb(color: Color, colors: &alacritty_terminal::term::color::Colors) -> Option<u32> {
    match color {
        Color::Spec(rgb) => Some(((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32),
        Color::Indexed(idx) => {
            if let Some(rgb) = colors[idx as usize] {
                Some(((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | rgb.b as u32)
            } else {
                Some(ansi_256_fallback(idx))
            }
        }
        Color::Named(
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground,
        ) => None,
        Color::Named(named) => Some(named_color_rgb(named)),
    }
}

fn bg_color_to_rgb(color: Color, colors: &alacritty_terminal::term::color::Colors) -> Option<u32> {
    match color {
        Color::Named(NamedColor::Background) => None,
        other => color_to_rgb(other, colors),
    }
}

fn named_color_rgb(named: NamedColor) -> u32 {
    match named {
        NamedColor::Black | NamedColor::DimBlack => 0x1a1d24,
        NamedColor::Red | NamedColor::DimRed => 0xe07070,
        NamedColor::Green | NamedColor::DimGreen => 0x5dba80,
        NamedColor::Yellow | NamedColor::DimYellow => 0xd4a44a,
        NamedColor::Blue | NamedColor::DimBlue => 0x6a9de0,
        NamedColor::Magenta | NamedColor::DimMagenta => 0xb07ad0,
        NamedColor::Cyan | NamedColor::DimCyan => 0x4aabb8,
        NamedColor::White | NamedColor::DimWhite => 0xd4d8e0,
        NamedColor::BrightBlack => 0x646a78,
        NamedColor::BrightRed => 0xe89090,
        NamedColor::BrightGreen => 0x7ecf9a,
        NamedColor::BrightYellow => 0xe0be6e,
        NamedColor::BrightBlue => 0x8ab4e8,
        NamedColor::BrightMagenta => 0xc49ae0,
        NamedColor::BrightCyan => 0x6ec2cc,
        NamedColor::BrightWhite => 0xf4f6f9,
        _ => 0xd4d8e0,
    }
}

fn ansi_256_fallback(idx: u8) -> u32 {
    match idx {
        0 => 0x1a1d24,
        1 => 0xe07070,
        2 => 0x5dba80,
        3 => 0xd4a44a,
        4 => 0x6a9de0,
        5 => 0xb07ad0,
        6 => 0x4aabb8,
        7 => 0xd4d8e0,
        8 => 0x646a78,
        9 => 0xe89090,
        10 => 0x7ecf9a,
        11 => 0xe0be6e,
        12 => 0x8ab4e8,
        13 => 0xc49ae0,
        14 => 0x6ec2cc,
        15 => 0xf4f6f9,
        16..=231 => {
            let n = idx - 16;
            let r = (n / 36) * 51;
            let g = ((n % 36) / 6) * 51;
            let b = (n % 6) * 51;
            ((r as u32) << 16) | ((g as u32) << 8) | b as u32
        }
        232..=255 => {
            let v = (idx - 232) * 10 + 8;
            ((v as u32) << 16) | ((v as u32) << 8) | v as u32
        }
    }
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

    fn make_test_term(cols: usize, rows: usize) -> Term<PtyEventListener> {
        let listener = PtyEventListener {
            title_state: Arc::new(Mutex::new(TerminalTitleState::default())),
            revision: Arc::new(AtomicU64::new(0)),
        };
        Term::new(TermConfig::default(), &PtyDimensions { cols, rows }, listener)
    }

    #[test]
    fn extract_grid_text_joins_scrollback_and_active_screen_with_clamping() {
        let mut term = make_test_term(12, 3);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        proc.advance(&mut term, b"hist0\r\nhist1\r\nact0\r\nact1\r\nact2");

        assert_eq!(term.grid().history_size(), 2);
        let extracted = extract_grid_text_from_term(&term, 0, 0, 4, 11).unwrap();
        assert_eq!(extracted, "hist0\nhist1\nact0\nact1\nact2");

        // 起止倒序与越界夹紧
        let reversed = extract_grid_text_from_term(&term, 99, 99, -5, 4).unwrap();
        assert_eq!(reversed, "hist0\nhist1\nact0\nact1\nact2");

        // 局部列范围截取
        let partial = extract_grid_text_from_term(&term, 1, 2, 3, 2).unwrap();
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
        let extracted =
            extract_grid_text_from_term(&term, 0, 0, (total - 1) as isize, 7).unwrap();
        assert_eq!(extracted, "1234567 abcdefg\nXYZ中文AB测试end\ntail");
    }

    #[test]
    fn snapshot_preserves_sgr_dim_and_resets_on_sgr_0() {
        let mut term = make_test_term(40, 2);
        let mut proc: ansi::Processor<ansi::StdSyncHandler> = ansi::Processor::new();
        proc.advance(&mut term, b"\x1b[2m\xe6\x8a\x8a\xe8\xbf\x99\xe4\xb8\x89\xe5\xa4\x84\xe4\xbf\xae\xe4\xb8\x80\xe4\xb8\x8b\x1b[0m OK");
        let (rows, _, _) = extract_snapshot_rows(&term, 40, 2);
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
}
