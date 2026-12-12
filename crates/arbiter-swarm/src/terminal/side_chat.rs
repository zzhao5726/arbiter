use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::{Parser, Perform};
use arbiter_plugin::provider::{CliProvider, SideChatSubmitMode, meets_side_chat_version};
use regex::Regex;

use super::{AgentState, ManagedTerminal, TermState};

const SIDE_CHAT_PTY_MAX_BYTES: usize = 4096;
const QUIET_WINDOW: Duration = Duration::from_millis(180);
const CONFIRM_WINDOW: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideChatDelivery {
    Confirmed,
    /// 门禁拦截，未写任何字节，可以切入旁聊抽屉。
    DrawerOnly(String),
    /// 可能已写入，用户需核查主会话。不得向 PTY 重发。
    DeliveryUncertain(String),
}

pub(super) struct Receipt {
    baseline: String,
    submitted: String,
    confirm_patterns: Vec<Regex>,
    error_patterns: Vec<Regex>,
    confirmed: bool,
    error: Option<String>,
    wake_on_error: mpsc::Sender<()>,
    output_parser: Parser,
    pending_text: String,
}

impl Receipt {
    pub(super) fn observe_bytes(&mut self, bytes: &[u8]) {
        struct Visible<'a>(&'a mut String);
        impl Perform for Visible<'_> {
            fn print(&mut self, ch: char) {
                self.0.push(ch);
            }
            fn execute(&mut self, byte: u8) {
                if matches!(byte, b'\r' | b'\n') {
                    self.0.push('\n');
                }
            }
        }
        if self.error.is_some() || self.error_patterns.is_empty() {
            return;
        }
        self.output_parser
            .advance(&mut Visible(&mut self.pending_text), bytes);
        // 本轮 PTY 输出的报错即时锁存，同一前缀也可能对应不同的错误。
        if let Some(error) = self
            .error_patterns
            .iter()
            .find_map(|pattern| pattern.find(&self.pending_text))
        {
            self.fail(error.as_str().to_owned());
        }
        // 只保留短尾，用来匹配跨传输块拆分的报错特征。
        if self.pending_text.len() > 4096 {
            let start = self
                .pending_text
                .ceil_char_boundary(self.pending_text.len() - 4096);
            self.pending_text.drain(..start);
        }
    }

    pub(super) fn fail(&mut self, error: String) {
        if self.error.is_none() {
            self.error = Some(error);
            let _ = self.wake_on_error.send(());
        }
    }

    pub(super) fn observe(&mut self, term: &Term<impl EventListener>) {
        if self.error.is_some() {
            return;
        }
        let screen = active_screen_text(term);
        if let Some(error) = new_screen_match(&self.error_patterns, &self.baseline, &screen, None) {
            self.fail(error.to_owned());
        } else if !self.confirmed {
            self.confirmed = new_screen_match(
                &self.confirm_patterns,
                &self.baseline,
                &screen,
                Some(&self.submitted),
            )
            .is_some();
        }
    }
}

fn new_screen_match<'a>(
    patterns: &[Regex],
    baseline: &str,
    screen: &'a str,
    submitted: Option<&str>,
) -> Option<&'a str> {
    // 按稳定特征的出现次数抵扣原屏。旧面板刷新计时不会多出一个回执，
    // 同一标题真正新增一条则可以确认。
    let is_signal =
        |found: &regex::Match<'_>| !submitted.is_some_and(|text| text.contains(found.as_str()));
    patterns.iter().find_map(|pattern| {
        let old_count = pattern.find_iter(baseline).filter(is_signal).count();
        pattern
            .find_iter(screen)
            .filter(is_signal)
            .nth(old_count)
            .map(|found| found.as_str())
    })
}

impl ManagedTerminal {
    /// 投递单帧后观察专属回执。需由后台线程调用，避免阻塞 UI。
    pub fn inject_side_chat_safe(&self, provider: &CliProvider, payload: &str) -> SideChatDelivery {
        use SideChatDelivery::{Confirmed, DeliveryUncertain, DrawerOnly};

        let Some(command) = provider
            .side_chat_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        else {
            return DrawerOnly("未启用原生旁聊命令".into());
        };
        if self.provider_id == "shell"
            || self.provider_id != provider.id
            || provider.side_chat_submit_mode != SideChatSubmitMode::SingleFrameBracketedCr
        {
            return DrawerOnly("当前会话不支持单帧原生旁聊".into());
        }
        if !meets_side_chat_version(
            self.cli_version_at_spawn(),
            provider.side_chat_min_version.as_deref(),
            provider.side_chat_max_version_exclusive.as_deref(),
        ) {
            return DrawerOnly("CLI 版本未知或超出旁聊已核验范围".into());
        }
        let compile = |patterns: &[String]| -> Result<Vec<Regex>, String> {
            patterns
                .iter()
                .map(|pattern| {
                    let regex = Regex::new(pattern).map_err(|err| err.to_string())?;
                    if regex.is_match("") {
                        return Err(format!("旁聊回执规则可匹配空文本: {pattern}"));
                    }
                    Ok(regex)
                })
                .collect()
        };
        let (confirm_patterns, error_patterns) = match (
            compile(&provider.side_chat_confirm_patterns),
            compile(&provider.side_chat_error_patterns),
        ) {
            (Ok(confirm), Ok(error)) if !confirm.is_empty() => (confirm, error),
            (Ok(_), Ok(_)) => return DrawerOnly("缺少原生旁聊的专属回执规则".into()),
            (Err(error), _) | (_, Err(error)) => return DrawerOnly(error),
        };
        let body: String = payload
            .chars()
            .filter_map(|ch| match ch {
                '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
                ch if ch.is_control() => None,
                ch => Some(ch),
            })
            .collect();
        let body = body.trim();
        if body.is_empty() {
            return DrawerOnly("旁聊正文为空".into());
        }
        let submitted = format!("{command} {body}");
        let frame = format!("\x1b[200~{submitted}\x1b[201~\r");
        if frame.len() > SIDE_CHAT_PTY_MAX_BYTES {
            return DrawerOnly("旁聊单帧超过 4096 字节".into());
        }
        let gate = |state: &TermState| {
            let mode = state.term.mode();
            if !self.is_alive() || self.detached.load(Ordering::Acquire) {
                Err("会话已经退出或分离")
            } else if !mode.contains(TermMode::BRACKETED_PASTE)
                || mode.contains(TermMode::ALT_SCREEN)
                || state.synchronized_output
            {
                Err("终端当前模式不允许单帧旁聊")
            } else if self.is_paste_submitting()
                || state.state != AgentState::Idle
                || state.waiting_user_cooldown
                || state
                    .last_unsubmitted_keystroke_at
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
                || state.side_chat_receipt.is_some()
            {
                Err("会话正在处理请求、等待用户输入或处于输入保护期")
            } else {
                Ok(())
            }
        };
        let lock_error = "终端状态锁异常";
        let (revision, io_revision) = {
            let Ok(state) = self.state.lock() else {
                return DrawerOnly(lock_error.into());
            };
            if let Err(reason) = gate(&state) {
                return DrawerOnly(reason.into());
            }
            (self.revision(), state.pty_io_revision)
        };
        thread::sleep(QUIET_WINDOW);

        let (wake_on_error, receipt_rx) = mpsc::channel();
        {
            let Ok(mut state) = self.state.lock() else {
                return DrawerOnly(lock_error.into());
            };
            if revision != self.revision() || io_revision != state.pty_io_revision {
                return DrawerOnly("终端在 180ms 静止窗口内发生变化".into());
            }
            if let Err(reason) = gate(&state) {
                return DrawerOnly(reason.into());
            }
            state.side_chat_receipt = Some(Receipt {
                baseline: active_screen_text(&state.term),
                submitted,
                confirm_patterns,
                error_patterns,
                confirmed: false,
                error: None,
                wake_on_error,
                output_parser: Parser::default(),
                pending_text: String::new(),
            });
            if let Err(error) = self.writer.write_bytes(frame.as_bytes()) {
                state.side_chat_receipt = None;
                return DeliveryUncertain(format!("单帧写入失败: {error:#}"));
            }
        }

        // 报错立即返回；收到肯定信号后仍观察到窗口结束，确保迟到的否定信号优先。
        let _ = receipt_rx.recv_timeout(CONFIRM_WINDOW);
        let Ok(mut state) = self.state.lock() else {
            return DeliveryUncertain(lock_error.into());
        };
        let Some(receipt) = state.side_chat_receipt.take() else {
            return DeliveryUncertain("未保留旁聊回执".into());
        };
        if let Some(error) = receipt.error {
            return DeliveryUncertain(format!("旁聊等待回执期间发生错误: {error}"));
        }
        if receipt.confirmed && self.is_alive() && !self.detached.load(Ordering::Acquire) {
            Confirmed
        } else {
            DeliveryUncertain("2 秒内未确认原生旁聊，请核查主终端输入框".into())
        }
    }
}

fn active_screen_text(term: &Term<impl EventListener>) -> String {
    use alacritty_terminal::grid::Dimensions;

    let rect = term.grid();
    let mut screen = String::new();
    for row in 0..rect.screen_lines() {
        let cells = &rect[Line(row as i32)];
        let mut line = String::new();
        for col in 0..rect.columns() {
            let cell = &cells[Column(col)];
            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                line.push(cell.c);
                line.extend(cell.zerowidth().into_iter().flatten().copied());
            }
        }
        let wrapped = cells[Column(rect.columns() - 1)]
            .flags
            .contains(Flags::WRAPLINE);
        screen.push_str(if wrapped { &line } else { line.trim_end() });
        if !wrapped {
            screen.push('\n');
        }
    }
    screen
}
