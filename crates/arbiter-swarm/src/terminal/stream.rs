use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::{Params, Parser, Perform, ansi};

use super::{
    ProgressState, PromptMark, PromptMarkKind, TermState, TerminalNotification, TerminalProgress,
    feed_bytes,
};

const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
const MAX_SYNC_BYTES: usize = 2 * 1024 * 1024;
const MAX_PROMPT_MARKS: usize = 4096;
const MAX_OSC_PAYLOAD: usize = 8192;

#[derive(Default)]
pub(super) struct OscState {
    pub(super) dynamic_cwd: Option<PathBuf>,
    pub(super) progress: Option<TerminalProgress>,
    // 进度条被强杀的 CLI 不会再发 OSC 9;4 清除，靠更新时间过期防止永久锁死 Idle 判定。
    pub(super) progress_updated_at: Option<Instant>,
    pub(super) prompt_marks: VecDeque<PromptMark>,
    pending_kitty: Option<KittyNotice>,
}

struct KittyNotice {
    id: String,
    title: String,
    body: String,
}

enum Action {
    Sync(bool),
    Cwd(PathBuf),
    Progress(ProgressState, Option<u8>),
    Mark(PromptMarkKind, Option<i32>),
    Notify(TerminalNotification),
    Kitty {
        id: String,
        body: bool,
        done: bool,
        text: String,
    },
}

impl Action {
    fn apply(self, state: &mut TermState) {
        match self {
            Self::Sync(_) => unreachable!(),
            Self::Cwd(path) => state.osc.dynamic_cwd = Some(path),
            Self::Progress(progress, percent) => {
                let previous = state.osc.progress.map_or(0, |old| old.percent);
                let percent = if progress == ProgressState::Hidden {
                    0
                } else {
                    percent.unwrap_or(previous)
                };
                state.osc.progress = Some(TerminalProgress {
                    state: progress,
                    percent,
                });
                state.osc.progress_updated_at = Some(Instant::now());
            }
            Self::Mark(kind, exit_code) => {
                if state.term.mode().contains(TermMode::ALT_SCREEN) {
                    return;
                }
                let grid = state.term.grid();
                let abs_line = state.evicted_lines as usize
                    + grid.history_size()
                    + grid.cursor.point.line.0.max(0) as usize;
                let marks = &mut state.osc.prompt_marks;
                if marks.len() == MAX_PROMPT_MARKS {
                    marks.pop_front();
                }
                marks.push_back(PromptMark {
                    abs_line,
                    kind,
                    exit_code,
                });
            }
            Self::Notify(notice) => state.events.notify(notice),
            Self::Kitty {
                id,
                body,
                done,
                text,
            } => {
                if state
                    .events
                    .replaying
                    .load(std::sync::atomic::Ordering::Acquire)
                {
                    return;
                }
                let pending = &mut state.osc.pending_kitty;
                if pending.as_ref().is_none_or(|n| n.id != id) {
                    *pending = Some(KittyNotice {
                        id,
                        title: String::new(),
                        body: String::new(),
                    });
                }
                let notice = pending.as_mut().unwrap();
                let field = if body {
                    &mut notice.body
                } else {
                    &mut notice.title
                };
                if field.len() + text.len() <= MAX_OSC_PAYLOAD {
                    field.push_str(&text);
                }
                if done {
                    let KittyNotice { title, body, .. } = pending.take().unwrap();
                    if !title.is_empty() || !body.is_empty() {
                        state.events.notify(TerminalNotification::Osc {
                            code: 99,
                            title: (!title.is_empty()).then_some(title),
                            body,
                        });
                    }
                }
            }
        }
    }
}

#[derive(Default)]
struct Scan(Option<Action>);

impl Perform for Scan {
    fn terminated(&self) -> bool {
        self.0.is_some()
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if !ignore
            && intermediates == b"?"
            && matches!(action, 'h' | 'l')
            && params.iter().any(|param| param[0] == 2026)
        {
            self.0 = Some(Action::Sync(action == 'h'));
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.0 = parse_osc(params);
    }
}

fn parse_osc(params: &[&[u8]]) -> Option<Action> {
    let (code, args) = params.split_first()?;
    if !matches!(*code, b"7" | b"9" | b"99" | b"133" | b"777")
        || args.iter().map(|arg| arg.len() + 1).sum::<usize>() > MAX_OSC_PAYLOAD
    {
        return None;
    }
    match (*code, args) {
        (b"7", [..]) if !args.is_empty() => cwd_from_file_uri(&args.join(&b';')).map(Action::Cwd),
        (b"9", [b"4", raw_state, rest @ ..]) => {
            let state = match *raw_state {
                b"0" => ProgressState::Hidden,
                b"1" => ProgressState::Normal,
                b"2" => ProgressState::Error,
                b"3" => ProgressState::Indeterminate,
                b"4" => ProgressState::Paused,
                _ => return None,
            };
            let percent = match rest.first() {
                Some(raw) if !raw.is_empty() => {
                    Some(std::str::from_utf8(raw).ok()?.parse::<u32>().ok()?.min(100) as u8)
                }
                _ => None,
            };
            Some(Action::Progress(state, percent))
        }
        (b"9", [b"4"]) => None,
        (b"9", [_, ..]) => notice(9, None, args),
        (b"99", [meta, payload @ ..]) if !payload.is_empty() => {
            let mut id = "";
            let mut body = false;
            let mut done = true;
            for pair in std::str::from_utf8(meta).ok()?.split(':') {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                match (key, value) {
                    ("i", value) => id = value,
                    ("p", "title") => body = false,
                    ("p", "body") => body = true,
                    ("p", _) | ("e", "1") => return None,
                    ("d", "0") => done = false,
                    _ => (),
                }
            }
            Some(Action::Kitty {
                id: id.into(),
                body,
                done,
                text: osc_text(payload)?,
            })
        }
        (b"99", [_]) => notice(99, None, args),
        (b"777", [b"notify", title, body @ ..]) => {
            notice(777, Some(std::str::from_utf8(title).ok()?.to_owned()), body)
        }
        (b"133", [kind, rest @ ..]) => {
            let kind = match *kind {
                b"A" => PromptMarkKind::PromptStart,
                b"B" => PromptMarkKind::CommandStart,
                b"C" => PromptMarkKind::OutputStart,
                b"D" => PromptMarkKind::CommandEnd,
                _ => return None,
            };
            let exit = if kind == PromptMarkKind::CommandEnd {
                rest.first()
                    .and_then(|raw| std::str::from_utf8(raw).ok()?.parse::<i32>().ok())
            } else {
                None
            };
            Some(Action::Mark(kind, exit))
        }
        _ => None,
    }
}

fn osc_text(args: &[&[u8]]) -> Option<String> {
    String::from_utf8(args.join(&b';')).ok()
}

fn notice(code: u16, title: Option<String>, body: &[&[u8]]) -> Option<Action> {
    let body = osc_text(body)?;
    (!body.is_empty() || title.as_ref().is_some_and(|s| !s.is_empty())).then_some(Action::Notify(
        TerminalNotification::Osc { code, title, body },
    ))
}

fn cwd_from_file_uri(uri: &[u8]) -> Option<PathBuf> {
    file_uri_path(uri, false)
}

pub fn local_file_uri_path(uri: &str) -> Option<PathBuf> {
    file_uri_path(uri.as_bytes(), true)
}

fn file_uri_path(uri: &[u8], local_only: bool) -> Option<PathBuf> {
    let (scheme, authority_and_path) = uri.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case(b"file://") {
        return None;
    }
    let start = authority_and_path.iter().position(|&b| b == b'/')?;
    let authority = &authority_and_path[..start];
    if local_only && !authority.is_empty() && !authority.eq_ignore_ascii_case(b"localhost") {
        static HOSTNAME: OnceLock<Option<String>> = OnceLock::new();
        if !HOSTNAME
            .get_or_init(|| sysinfo::System::host_name().ok())
            .as_ref()
            .is_some_and(|name| authority.eq_ignore_ascii_case(name.as_bytes()))
        {
            return None;
        }
    }
    let mut bytes = authority_and_path[start..].iter().copied();
    let mut path = Vec::new();
    while let Some(byte) = bytes.next() {
        let decoded = match byte {
            b'%' => {
                let hi = (bytes.next()? as char).to_digit(16)?;
                let lo = (bytes.next()? as char).to_digit(16)?;
                (hi * 16 + lo) as u8
            }
            b'?' | b'#' => return None,
            byte => byte,
        };
        if decoded == 0 {
            return None;
        }
        path.push(decoded);
    }
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(path))
    };
    #[cfg(not(unix))]
    let path = {
        let path = String::from_utf8(path).ok()?;
        #[cfg(windows)]
        let path = match path.as_bytes() {
            [b'/', drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &path[1..],
            _ if local_only => return None,
            _ => &path,
        };
        PathBuf::from(path)
    };
    path.is_absolute().then_some(path)
}

/// OSC 扫描器和网格共用一个同步缓冲，避免 OSC 133 读到未提交的光标。
/// VTE 仍负责解释网格指令；这里只停用它内部的第二份 DEC 2026 缓冲。
#[derive(Default)]
struct ExternalSync;

impl ansi::Timeout for ExternalSync {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

/// 跨分片持久的 ANSI 序列状态，纯控制序列（含被拆开的 CSI/OSC/DCS/ESC）不算可见输出。
#[derive(Default, Clone, Copy)]
enum AnsiState {
    #[default]
    Ground,
    Esc,
    Csi,
    /// OSC/DCS/SOS/PM/APC 字符串体
    Str,
    StrEsc,
}

impl AnsiState {
    fn has_visible_text(&mut self, chunk: &[u8]) -> bool {
        let mut visible = false;
        for &b in chunk {
            *self = match (*self, b) {
                (Self::Str | Self::StrEsc, 0x1b) => Self::StrEsc,
                (Self::Ground | Self::Esc | Self::Csi, 0x1b) => Self::Esc,
                (Self::Ground, 0x20..) if b != 0x7f => {
                    visible = true;
                    Self::Ground
                }
                (Self::Esc, b'[') => Self::Csi,
                (Self::Esc, b']' | b'P' | b'X' | b'^' | b'_') => Self::Str,
                (Self::Esc, 0x20..=0x2f) => Self::Esc,
                (Self::Csi, 0x40..=0x7e) | (Self::Esc, _) => Self::Ground,
                (Self::Str, 0x07) | (Self::StrEsc, b'\\') => Self::Ground,
                (Self::Str | Self::StrEsc, _) => Self::Str,
                (state, _) => state,
            };
        }
        visible
    }
}

#[derive(Default)]
pub(super) struct TerminalStream {
    ansi: AnsiState,
    parser: Parser,
    grid: ansi::Processor<ExternalSync>,
    deadline: Option<Instant>,
    buffered: Vec<u8>,
    actions: Vec<(usize, Action)>,
    reset_epoch: u64,
}

#[derive(Default)]
pub(super) struct AppliedOutput {
    pub(super) changed: bool,
    pub(super) visible: bool,
    pub(super) approval_hint: bool,
}

impl TerminalStream {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn advance(
        &mut self,
        state: &mut TermState,
        mut input: &[u8],
        finish: bool,
    ) -> AppliedOutput {
        if self.reset_epoch != state.reset_epoch {
            *self = Self {
                reset_epoch: state.reset_epoch,
                ..Default::default()
            };
        }
        let mut output = AppliedOutput::default();
        if self
            .deadline
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.flush(state, &mut output);
        }
        while !input.is_empty() {
            // 每个切片终止于一项 OSC/DEC 动作，或者本批最后一个字节。
            let mut scan = Scan::default();
            let n = self.parser.advance_until_terminated(&mut scan, input);
            let (bytes, rest) = input.split_at(n);
            input = rest;
            if self.buffered.len() + bytes.len() > MAX_SYNC_BYTES && self.deadline.is_some() {
                self.flush(state, &mut output);
            }
            if self.deadline.is_some() {
                self.buffered.extend_from_slice(bytes);
            } else {
                Self::apply_bytes(&mut self.grid, &mut self.ansi, state, bytes, &mut output);
            }
            match scan.0 {
                Some(Action::Sync(true)) => {
                    self.deadline
                        .get_or_insert_with(|| Instant::now() + SYNC_TIMEOUT);
                }
                Some(Action::Sync(false)) => self.flush(state, &mut output),
                Some(action) if self.deadline.is_some() => {
                    self.actions.push((self.buffered.len(), action))
                }
                Some(action) => action.apply(state),
                None => (),
            }
        }
        if finish && self.deadline.is_some() {
            self.flush(state, &mut output);
        }
        state.synchronized_output = self.deadline.is_some();
        output
    }

    fn flush(&mut self, state: &mut TermState, output: &mut AppliedOutput) {
        self.deadline = None;
        let mut start = 0;
        for (end, action) in self.actions.drain(..) {
            Self::apply_bytes(
                &mut self.grid,
                &mut self.ansi,
                state,
                &self.buffered[start..end],
                output,
            );
            action.apply(state);
            start = end;
        }
        Self::apply_bytes(&mut self.grid, &mut self.ansi, state, &self.buffered[start..], output);
        self.buffered.clear();
    }

    fn apply_bytes(
        grid: &mut ansi::Processor<ExternalSync>,
        ansi: &mut AnsiState,
        state: &mut TermState,
        bytes: &[u8],
        output: &mut AppliedOutput,
    ) {
        if !bytes.is_empty() {
            feed_bytes(state, grid, bytes);
            output.changed = true;
            output.visible |= ansi.has_visible_text(bytes);
            output.approval_hint |= bytes
                .iter()
                .any(|b| matches!(b, b'?' | b']' | b':' | b'\n'));
        }
    }
}
