use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::{Parser, Perform};
use arbiter_plugin::provider::{CliProvider, SideChatSubmitMode, meets_side_chat_version};
use regex::Regex;

use super::{AgentState, ManagedTerminal, TermState};

const SIDE_CHAT_PTY_MAX_BYTES: usize = 4096;
const QUIET_WINDOW: Duration = Duration::from_millis(180);
const CONFIRM_WINDOW: Duration = Duration::from_secs(2);
const CAPTURE_POLL_INTERVAL: Duration = Duration::from_millis(120);
const ANSWER_STABLE_CLOSED_IDLE: Duration = Duration::from_millis(350);
const ANSWER_STABLE_IDLE: Duration = Duration::from_millis(900);
const ANSWER_STABLE_BUSY: Duration = Duration::from_millis(1800);
const EMPTY_BLOCK_SETTLE_WINDOW: Duration = Duration::from_millis(2000);

/// 原生 `/btw` 回答捕获的有界等待超时（主终端 Idle 超 1200ms 也不提前结算）。
pub const SIDE_CHAT_CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);

/// 与 Hermes `_ellipsize(question, 60)` 对齐的提问预览最大字符数。
pub const SIDE_CHAT_PREVIEW_MAX_CHARS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideChatDelivery {
    Confirmed,
    /// 门禁拦截，未写任何字节，可以切入旁聊抽屉。
    DrawerOnly(String),
    /// 可能已写入，用户需核查主会话。不得向 PTY 重发。
    DeliveryUncertain(String),
}

/// 写前终端屏幕基线快照（含绝对行锚点，避免长回复滚出可见屏后丢头或旧块计数错乱）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatBaseline {
    /// 写前可见屏文本（供纯文本抵扣或日志排查使用）。
    pub screen_text: String,
    baseline_rows: Vec<(String, bool)>,
    screen_top_abs: Option<u64>,
}

impl SideChatBaseline {
    /// 从纯文本构造无绝对行锚点的基线（适用于调用方自行缓存屏幕快照的场景）。
    pub fn from_screen_text(screen_text: String) -> Self {
        Self {
            screen_text,
            baseline_rows: Vec::new(),
            screen_top_abs: None,
        }
    }
}

/// 带写前基线的原生旁聊注入结果，供随后直接衔接 `capture_native_side_chat_answer`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideChatInjectResult {
    pub delivery: SideChatDelivery,
    /// 180ms 静止窗口核验通过、写入 PTY 前一刻原子采集的基线；门禁拦写时为 `None`。
    pub baseline: Option<SideChatBaseline>,
    /// 实际写入 PTY `/btw` 后的规范化问题正文，可直接作为问题预览比对基准。
    pub submitted_body: Option<String>,
}

/// 原生 `/btw` 回答捕获结果（供旁聊抽屉按本轮精准结算、拒写空答与 fail-closed 隔离归属不清）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideChatCaptureOutcome {
    /// 确认归属本轮且清洗后非空的回答正文。
    Answered(String),
    /// 确认归属本轮但命中空答占位提示（如 `(No answer generated)`）或清洗后为空。
    Empty,
    /// 有界等待超时（默认 60s）仍未观察到匹配本轮的新增回答块。
    TimedOut,
    /// 存在未结前序轮次且无法可靠区分回答归属（回答头无问题预览或同题撞车），fail-closed。
    Indistinguishable(String),
    /// 归属本轮的明确 CLI 错误（如 `❌ /btw failed:`）。
    Failed(String),
    /// 被外部取消（新提问/关闭抽屉）或终端退出/分离。
    Cancelled,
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

/// 规范化旁聊提问预览文本，对齐 Hermes `_ellipsize(question, 60)` 截断规则。
///
/// 先按实际写入 PTY 的正文规则将换行/制表替换为空格并去除首尾空白（保留内部空白顺序）；
/// 若字符数超过 60，则取前 60 个字符并追加 `...`。
pub fn normalize_side_chat_question_preview(question: &str) -> String {
    let sanitized = sanitize_side_chat_body(question);
    hermes_ellipsize_chars(&sanitized, SIDE_CHAT_PREVIEW_MAX_CHARS)
}

fn sanitize_side_chat_body(raw: &str) -> String {
    raw.chars()
        .filter_map(|ch| match ch {
            '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            ch if ch.is_control() => None,
            ch => Some(ch),
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn hermes_ellipsize_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let prefix: String = text.chars().take(limit).collect();
    format!("{prefix}...")
}

fn strip_one_outer_quote_pair(s: &str) -> &str {
    let trimmed = s.trim();
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(inner) = trimmed
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return inner.trim();
        }
    }
    trimmed
}

fn split_before_selection_marker(text: &str) -> Option<&str> {
    for marker in [" 选区：", " 选区:", " 选区 "] {
        if let Some((head, _)) = text.split_once(marker) {
            let head = head.trim();
            if !head.is_empty() {
                return Some(head);
            }
        }
    }
    None
}

fn trim_trailing_ellipsis(s: &str) -> (&str, bool) {
    if let Some(stem) = s.strip_suffix("...") {
        (stem, true)
    } else if let Some(stem) = s.strip_suffix('…') {
        (stem, true)
    } else {
        (s, false)
    }
}

fn preview_matches_question(header_preview: &str, candidate_raw: &str) -> bool {
    let header = sanitize_side_chat_body(strip_one_outer_quote_pair(header_preview));
    let candidate = sanitize_side_chat_body(candidate_raw);
    if header.is_empty() || candidate.is_empty() {
        return false;
    }
    let cand_60 = hermes_ellipsize_chars(&candidate, SIDE_CHAT_PREVIEW_MAX_CHARS);
    if header == candidate || header == cand_60 {
        return true;
    }

    // 兼容调用方只传纯提问而终端回显了 "{question} 选区：..." 的场景
    if !candidate.contains("选区：")
        && !candidate.contains("选区:")
        && let Some(header_head) = split_before_selection_marker(&header)
        && header_head == candidate
    {
        return true;
    }

    let (h_stem, h_truncated) = trim_trailing_ellipsis(&header);
    let (c_stem, c_truncated) = trim_trailing_ellipsis(&candidate);

    if h_truncated && !h_stem.is_empty() {
        if candidate.starts_with(h_stem) || c_stem.starts_with(h_stem) {
            return true;
        }
        if c_truncated && !c_stem.is_empty() && h_stem.starts_with(c_stem) {
            return true;
        }
    }

    if c_truncated && !c_stem.is_empty() && header.starts_with(c_stem) {
        return true;
    }

    false
}

fn question_collides_with_unsettled(question: &str, unsettled_turn_previews: &[String]) -> bool {
    if unsettled_turn_previews.is_empty() {
        return false;
    }
    let curr_preview = normalize_side_chat_question_preview(question);
    if curr_preview.is_empty() {
        return true;
    }
    unsettled_turn_previews.iter().any(|prev| {
        let prev_norm = normalize_side_chat_question_preview(prev);
        if prev_norm.is_empty() {
            return false;
        }
        curr_preview == prev_norm
            || (preview_matches_question(&curr_preview, prev)
                && preview_matches_question(&prev_norm, question))
    })
}

fn compile_lossy_regexes(patterns: &[String]) -> Vec<Regex> {
    patterns
        .iter()
        .filter_map(|p| {
            let re = Regex::new(p).ok()?;
            (!re.is_match("")).then_some(re)
        })
        .collect()
}

fn builtin_waiting_regexes() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [
            r"(?i)Answering from a snapshot of this conversation",
            r"(?i)Side question dispatched",
            r"(?i)^[ \t]*(?:[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏⣾⣽⣻⢿⡿⣟⣯⣷◐◓◑◒✳✻✽✶✢·•⏳💬]+[ \t]*)?(?:answering|thinking|loading|generating|working|waiting(?:[ \t]+for[ \t]+response)?)(?:[ \t]*[\.…]+)?(?:[ \t]*\([0-9]+(?:\.[0-9]+)?s\))?[ \t]*$",
            r"^[ \t]*[⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏⣾⣽⣻⢿⡿⣟⣯⣷◐◓◑◒]+[ \t]*$",
        ]
        .into_iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    })
}

fn builtin_empty_regexes() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [r"(?i)\(No answer generated\)"]
            .into_iter()
            .filter_map(|p| Regex::new(p).ok())
            .collect()
    })
}

fn panel_dismiss_footer_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:[·•─\-│]*[ \t]*)?(?:press[ \t]+)?(?:esc|escape|space|enter|return|any[ \t]+key)(?:[ \t]*(?:,[ \t]*or|,|/|or)[ \t]*(?:esc|escape|space|enter|return))*[ \t]+to[ \t]+(?:dismiss|close|cancel|exit)[ \t]*\.?$",
        )
        .expect("valid panel dismiss footer regex")
    })
}

fn terminal_footer_segment_regexes() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        [
            r"(?i)^\?[ \t]*for[ \t]+(?:help|shortcuts)$",
            r"(?i)^shift\+tab[ \t]+(?:to[ \t]+)?(?:cycle|switch|toggle)(?:[ \t]+[a-z0-9_-]+){0,3}$",
            r"(?i)^ctrl\+[a-z][ \t]+(?:to[ \t]+)?(?:exit|quit|cancel|interrupt|clear|toggle|open|expand|hide|show)(?:[ \t]+[a-z0-9_-]+){0,3}$",
            r"(?i)^esc[ \t]+(?:to[ \t]+)?(?:cancel|interrupt|dismiss|close)(?:[ \t]+[a-z0-9_-]+){0,2}$",
            r"(?i)^/help[ \t]+for[ \t]+commands$",
        ]
        .into_iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    })
}

fn is_box_top_border(trimmed: &str) -> bool {
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    matches!(first, '╭' | '┌' | '┏')
        && trimmed
            .chars()
            .all(|c| matches!(c, '╭' | '╮' | '┌' | '┐' | '┏' | '┓' | '─' | '━' | '═' | ' '))
}

fn is_box_bottom_border(trimmed: &str) -> bool {
    trimmed.starts_with('╰') || trimmed.starts_with('└') || trimmed.starts_with('┗')
}

fn is_horizontal_panel_top_border(trimmed: &str) -> Option<char> {
    let first = trimmed.chars().next()?;
    let is_rule = |c: char| matches!(c, '─' | '━' | '═' | '-');
    if !is_rule(first) {
        return None;
    }
    let left_len = trimmed.chars().take_while(|&c| c == first).count();
    let right_len = trimmed.chars().rev().take_while(|&c| c == first).count();
    if left_len == 0 || right_len == 0 {
        return None;
    }
    let left_bytes: usize = trimmed.chars().take(left_len).map(char::len_utf8).sum();
    let right_bytes: usize = trimmed
        .chars()
        .rev()
        .take(right_len)
        .map(char::len_utf8)
        .sum();
    if left_bytes + right_bytes >= trimmed.len() {
        return None;
    }
    let middle = &trimmed[left_bytes..trimmed.len() - right_bytes];
    let inner = middle.trim();
    if inner.is_empty() || inner.chars().all(|c| is_rule(c) || c.is_whitespace()) {
        return None;
    }
    // ASCII `-` 须两侧有空白分隔且合计 >= 3 个横杠，避免误伤普通 `- text -`
    if first == '-'
        && (left_len + right_len < 3
            || !middle.starts_with(char::is_whitespace)
            || !middle.ends_with(char::is_whitespace))
    {
        return None;
    }
    Some(first)
}

fn is_horizontal_panel_bottom_border(trimmed: &str, rule_char: char) -> bool {
    if trimmed.chars().count() < 3 {
        return false;
    }
    if rule_char == '-' {
        trimmed.chars().all(|c| c == '-')
    } else {
        trimmed.chars().all(|c| matches!(c, '─' | '━' | '═'))
    }
}

fn is_pure_horizontal_rule(trimmed: &str) -> bool {
    !trimmed.is_empty()
        && trimmed.chars().count() >= 3
        && trimmed.chars().all(|c| {
            matches!(
                c,
                '─' | '━'
                    | '═'
                    | '╌'
                    | '┄'
                    | '┈'
                    | ' '
                    | '╭'
                    | '╮'
                    | '╰'
                    | '╯'
                    | '┌'
                    | '┐'
                    | '└'
                    | '┘'
                    | '├'
                    | '┤'
            )
        })
}

fn strip_box_side_borders(line: &str) -> String {
    let mut s = line.trim_end();
    if let Some(rest) = s
        .trim_start()
        .strip_prefix('│')
        .or_else(|| s.trim_start().strip_prefix('┃'))
    {
        // 保留边框内单空格后的缩进
        s = rest.strip_prefix(' ').unwrap_or(rest);
    }
    if let Some(rest) = s.strip_suffix('│').or_else(|| s.strip_suffix('┃')) {
        s = rest.trim_end();
    }
    s.trim_end().to_string()
}

fn is_bare_cli_prompt(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if matches!(trimmed, "❯" | "›" | ">" | "$" | "%" | "#" | "»" | "λ") {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "hermes>" | "hermes ❯" | "claude>" | "grok>" | "qwen>" | "kimi>"
    ) || trimmed
        .strip_prefix('❯')
        .or_else(|| trimmed.strip_prefix('›'))
        .is_some_and(|rest| {
            let r = rest.trim();
            r.is_empty() || r.starts_with("Try ") || r.starts_with("Ask ") || r.starts_with("Type ")
        })
}

fn is_panel_dismiss_footer(trimmed: &str) -> bool {
    !trimmed.is_empty() && panel_dismiss_footer_regex().is_match(trimmed)
}

fn is_terminal_footer_status_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if is_panel_dismiss_footer(trimmed) {
        return true;
    }
    let mut has_segment = false;
    for part in trimmed.split(['·', '•', '|', '│']) {
        for seg in part.split("  ") {
            let s = seg.trim();
            if s.is_empty() {
                continue;
            }
            has_segment = true;
            if !is_panel_dismiss_footer(s)
                && !terminal_footer_segment_regexes()
                    .iter()
                    .any(|re| re.is_match(s))
            {
                return false;
            }
        }
    }
    has_segment
}

fn is_waiting_line(trimmed: &str, custom_waiting: &[Regex]) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    custom_waiting.iter().any(|re| re.is_match(trimmed))
        || builtin_waiting_regexes()
            .iter()
            .any(|re| re.is_match(trimmed))
}

fn is_echoed_question_line(trimmed: &str, question: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("💬 Side question:")
        || trimmed.starts_with("💬  Side question:")
        || trimmed.starts_with("/btw ")
        || trimmed == "/btw"
    {
        return true;
    }
    let candidate = sanitize_side_chat_body(question);
    if candidate.is_empty() {
        return false;
    }
    let cand_60 = hermes_ellipsize_chars(&candidate, SIDE_CHAT_PREVIEW_MAX_CHARS);
    let stripped = trimmed
        .strip_prefix("❯ ")
        .or_else(|| trimmed.strip_prefix("› "))
        .or_else(|| trimmed.strip_prefix("> "))
        .or_else(|| trimmed.strip_prefix("Q: "))
        .or_else(|| trimmed.strip_prefix("Question: "))
        .unwrap_or(trimmed);
    let norm = sanitize_side_chat_body(strip_one_outer_quote_pair(stripped));
    if norm.is_empty() {
        return false;
    }
    norm == candidate || norm == cand_60
}

#[derive(Debug, Clone)]
struct AnswerAnchor {
    start: usize,
    end: usize,
}

fn collect_new_anchors(patterns: &[Regex], baseline: &str, current: &str) -> Vec<AnswerAnchor> {
    let mut anchors = Vec::new();
    for pattern in patterns {
        let old_count = pattern.find_iter(baseline).count();
        for found in pattern.find_iter(current).skip(old_count) {
            anchors.push(AnswerAnchor {
                start: found.start(),
                end: found.end(),
            });
        }
    }
    anchors.sort_by_key(|a| (a.start, std::cmp::Reverse(a.end)));
    // 同一起始行若被多条规则重复命中，只保留第一条
    let mut deduped: Vec<AnswerAnchor> = Vec::with_capacity(anchors.len());
    for anchor in anchors {
        let anchor_line_start = line_start_of(current, anchor.start);
        if deduped
            .last()
            .is_some_and(|prev| line_start_of(current, prev.start) == anchor_line_start)
        {
            continue;
        }
        deduped.push(anchor);
    }
    deduped
}

fn line_start_of(text: &str, byte_idx: usize) -> usize {
    text[..byte_idx].rfind('\n').map_or(0, |pos| pos + 1)
}

fn line_end_of(text: &str, byte_idx: usize) -> usize {
    text[byte_idx..]
        .find('\n')
        .map_or(text.len(), |rel| byte_idx + rel)
}

fn has_question_preview_marker(header_line: &str, anchor_end_in_line: usize) -> bool {
    let lower_header = header_line.to_ascii_lowercase();
    if lower_header.contains("/btw:")
        || lower_header.contains("/btw ")
        || lower_header.contains("side question:")
    {
        return true;
    }
    // 兼容 Kimi `╭─ btw · <question> ─╮` 及 `btw:` 等带问题预览的旁聊标题
    let anchor_part = header_line
        .get(..anchor_end_in_line)
        .unwrap_or(header_line)
        .to_ascii_lowercase();
    anchor_part
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "btw")
}

fn extract_header_preview(header_line: &str, anchor_end_in_line: usize) -> (Option<String>, bool) {
    let strict_question_header = has_question_preview_marker(header_line, anchor_end_in_line);

    let raw_tail = header_line.get(anchor_end_in_line..).unwrap_or("").trim();
    // 剔除行尾方框装饰字符（如 Grok `───╮`、Qwen `│`、Kimi `───╮`）
    let mut cleaned = raw_tail;
    loop {
        let next = cleaned
            .trim_end()
            .trim_end_matches(|c| matches!(c, '╮' | '┐' | '┓' | '│' | '┃' | '─' | '━' | '═'))
            .trim_end();
        if next.len() == cleaned.len() {
            break;
        }
        cleaned = next;
    }
    // 剔除前导分隔符（如 `:`、`·`、`—`、`-`）
    cleaned = cleaned
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '·' | '—' | '-'))
        .trim();
    let unquoted = strip_one_outer_quote_pair(cleaned);
    let normalized = sanitize_side_chat_body(unquoted);
    if normalized.is_empty() {
        (None, strict_question_header)
    } else {
        (Some(normalized), strict_question_header)
    }
}

fn header_starts_boxed(header_line: &str) -> bool {
    let trimmed = header_line.trim_start();
    trimmed.starts_with('╭')
        || trimmed.starts_with('┌')
        || trimmed.starts_with('┏')
        || trimmed.starts_with('│')
        || trimmed.starts_with('┃')
}

enum ActivePanel {
    None,
    Box,
    Horizontal { top_indent: usize, rule_char: char },
}

enum BlockCleanResult {
    Answer {
        text: String,
        block_closed: bool,
    },
    EmptyPlaceholder,
    Error(String),
    EmptyBody {
        block_closed: bool,
        has_waiting_signal: bool,
    },
}

fn clean_block_body(
    raw_body: &str,
    header_is_boxed: bool,
    question: &str,
    waiting_regexes: &[Regex],
    empty_regexes: &[Regex],
    error_regexes: &[Regex],
) -> BlockCleanResult {
    let mut panel = if header_is_boxed {
        ActivePanel::Box
    } else {
        ActivePanel::None
    };
    let mut block_closed = false;
    let mut seen_any_content = false;
    let mut raw_panel_lines: Vec<&str> = Vec::new();
    let mut body_lines: Vec<String> = Vec::new();

    for raw_line in raw_body.lines() {
        let trimmed = raw_line.trim();
        let indent = raw_line.chars().take_while(|c| *c == ' ').count();
        match panel {
            ActivePanel::None => {
                if !seen_any_content {
                    if trimmed.is_empty() {
                        continue;
                    }
                    if is_box_top_border(trimmed) {
                        panel = ActivePanel::Box;
                        continue;
                    }
                    if let Some(rule_char) = is_horizontal_panel_top_border(trimmed) {
                        panel = ActivePanel::Horizontal {
                            top_indent: indent,
                            rule_char,
                        };
                        continue;
                    }
                    if is_pure_horizontal_rule(trimmed) {
                        continue;
                    }
                }
                if !trimmed.is_empty() {
                    seen_any_content = true;
                }
                if is_pure_horizontal_rule(trimmed) {
                    continue;
                }
                raw_panel_lines.push(raw_line);
                body_lines.push(raw_line.trim_end().to_string());
            }
            ActivePanel::Box => {
                if is_box_bottom_border(trimmed) {
                    block_closed = true;
                    break;
                }
                if !trimmed.is_empty() {
                    seen_any_content = true;
                }
                let line = strip_box_side_borders(raw_line);
                if is_pure_horizontal_rule(line.trim()) {
                    continue;
                }
                raw_panel_lines.push(raw_line);
                body_lines.push(line);
            }
            ActivePanel::Horizontal {
                top_indent,
                rule_char,
            } => {
                if is_horizontal_panel_bottom_border(trimmed, rule_char) && indent <= top_indent {
                    block_closed = true;
                    break;
                }
                if !trimmed.is_empty() {
                    seen_any_content = true;
                }
                if is_pure_horizontal_rule(trimmed) {
                    continue;
                }
                raw_panel_lines.push(raw_line);
                body_lines.push(raw_line.trim_end().to_string());
            }
        }
    }

    if matches!(panel, ActivePanel::Horizontal { .. }) {
        let common_indent = body_lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.chars().take_while(|c| *c == ' ').count())
            .min()
            .unwrap_or(0);
        if common_indent > 0 {
            for line in &mut body_lines {
                if !line.trim().is_empty() {
                    *line = line.chars().skip(common_indent).collect();
                }
            }
        }
    }

    // 优先在归属已核对的块内原始行与清洗行上检查报错（兼容 Qwen 带边框的错误正则），跳过首行提问回显
    let mut raw_non_echo: Vec<&str> = Vec::new();
    let mut clean_non_echo: Vec<&str> = Vec::new();
    for (raw_line, line) in raw_panel_lines.iter().zip(body_lines.iter()) {
        let raw_trimmed = raw_line.trim();
        let clean_trimmed = line.trim();
        if raw_trimmed.is_empty() && clean_trimmed.is_empty() {
            continue;
        }
        if raw_non_echo.is_empty() && is_echoed_question_line(clean_trimmed, question) {
            continue;
        }
        if let Some(err) = error_regexes
            .iter()
            .find_map(|re| re.find(raw_line).or_else(|| re.find(clean_trimmed)))
        {
            let detail = if !clean_trimmed.is_empty() {
                clean_trimmed.to_string()
            } else {
                err.as_str().trim().to_string()
            };
            return BlockCleanResult::Error(detail);
        }
        raw_non_echo.push(raw_line);
        clean_non_echo.push(clean_trimmed);
    }
    if !error_regexes.is_empty() && raw_non_echo.len() > 1 {
        let joined_raw = raw_non_echo.join("\n");
        let joined_clean = clean_non_echo.join("\n");
        if let Some(err) = error_regexes
            .iter()
            .find_map(|re| re.find(&joined_raw).or_else(|| re.find(&joined_clean)))
        {
            return BlockCleanResult::Error(err.as_str().trim().to_string());
        }
    }
    for (raw_line, line) in raw_panel_lines.iter().zip(body_lines.iter()) {
        let raw_trimmed = raw_line.trim();
        let clean_trimmed = line.trim();
        if raw_trimmed.is_empty() && clean_trimmed.is_empty() {
            continue;
        }
        if empty_regexes
            .iter()
            .any(|re| re.is_match(raw_line) || re.is_match(clean_trimmed))
            || builtin_empty_regexes()
                .iter()
                .any(|re| re.is_match(raw_line) || re.is_match(clean_trimmed))
        {
            return BlockCleanResult::EmptyPlaceholder;
        }
    }

    // 仅自底向上裁掉末尾可辨认的提示符/快捷键底栏，保留已确认面板内的真实操作说明：
    // - Horizontal（如 Hermes Rich 面板）：面板底线已界定正文终点，仅裁末尾空行；
    // - Box（如 Claude/Grok 浮层框）：仅裁末尾空行与整行关闭浮层提示；
    // - None（无边框输出）：裁末尾空行、裸 CLI 提示符与整行 CLI 底部快捷键状态栏。
    while let Some(last) = body_lines.last() {
        let t = last.trim();
        let drop_tail = match panel {
            ActivePanel::Horizontal { .. } => t.is_empty(),
            ActivePanel::Box => t.is_empty() || is_panel_dismiss_footer(t),
            ActivePanel::None => {
                t.is_empty() || is_bare_cli_prompt(t) || is_terminal_footer_status_line(t)
            }
        };
        if drop_tail {
            body_lines.pop();
        } else {
            break;
        }
    }

    let mut has_waiting_signal = false;
    let mut cleaned: Vec<String> = Vec::with_capacity(body_lines.len());
    for line in body_lines {
        let t = line.trim();
        if t.is_empty() {
            if !cleaned.is_empty() && cleaned.last().is_some_and(|prev| !prev.is_empty()) {
                cleaned.push(String::new());
            }
            continue;
        }
        if is_waiting_line(t, waiting_regexes) {
            has_waiting_signal = true;
            continue;
        }
        if matches!(panel, ActivePanel::None) && is_bare_cli_prompt(t) {
            continue;
        }
        if cleaned.is_empty() && is_echoed_question_line(t, question) {
            continue;
        }
        cleaned.push(line.trim_end().to_string());
    }
    while cleaned.last().is_some_and(|l| l.is_empty()) {
        cleaned.pop();
    }

    if cleaned.is_empty() {
        BlockCleanResult::EmptyBody {
            block_closed,
            has_waiting_signal,
        }
    } else {
        BlockCleanResult::Answer {
            text: cleaned.join("\n"),
            block_closed,
        }
    }
}

enum CaptureProbe {
    NotYet,
    WaitingInBlock {
        block_closed: bool,
        has_waiting_signal: bool,
    },
    StreamingAnswer {
        answer: String,
        block_closed: bool,
    },
    Terminal(SideChatCaptureOutcome),
}

/// 判断 Provider 是否配置了有效的原生旁聊实际回答起始规则（不回退到投递确认规则）。
pub fn has_native_side_chat_answer_patterns(provider: &CliProvider) -> bool {
    !compile_lossy_regexes(&provider.side_chat_answer_start_patterns).is_empty()
}

/// 原生单帧旁聊的静态准入结果：通过后包含投递命令与已编译的回执规则。
pub struct StaticNativeSideChatGate {
    pub command: String,
    pub confirm_patterns: Vec<Regex>,
    pub error_patterns: Vec<Regex>,
}

/// 校验原生单帧旁聊的静态准入条件（命令、终端提供方匹配、提交模式、CLI 版本区间与回执规则）。
/// 预检与实际投递共用同一判断，返回 `Err(reason)` 表示原生通道不可用。
pub fn static_native_side_chat_gate(
    term_provider_id: &str,
    provider: &CliProvider,
    cli_version: Option<&str>,
) -> Result<StaticNativeSideChatGate, String> {
    let Some(command) = provider
        .side_chat_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
    else {
        return Err("未启用原生旁聊命令".into());
    };
    if term_provider_id == "shell"
        || term_provider_id != provider.id
        || provider.side_chat_submit_mode != SideChatSubmitMode::SingleFrameBracketedCr
    {
        return Err("当前会话不支持单帧原生旁聊".into());
    }
    if !meets_side_chat_version(
        cli_version,
        provider.side_chat_min_version.as_deref(),
        provider.side_chat_max_version_exclusive.as_deref(),
    ) {
        return Err("CLI 版本未知或超出旁聊已核验范围".into());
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
    let confirm_patterns = compile(&provider.side_chat_confirm_patterns)?;
    let error_patterns = compile(&provider.side_chat_error_patterns)?;
    if confirm_patterns.is_empty() {
        return Err("缺少原生旁聊的专属回执规则".into());
    }
    Ok(StaticNativeSideChatGate {
        command: command.to_string(),
        confirm_patterns,
        error_patterns,
    })
}

fn effective_answer_patterns(provider: &CliProvider) -> (Vec<Regex>, bool) {
    let patterns = compile_lossy_regexes(&provider.side_chat_answer_start_patterns);
    let distinct = !patterns.is_empty()
        && provider.side_chat_answer_start_patterns != provider.side_chat_confirm_patterns;
    (patterns, distinct)
}

fn probe_native_side_chat_answer(
    provider: &CliProvider,
    baseline: &str,
    current: &str,
    question: &str,
    unsettled_turn_previews: &[String],
) -> CaptureProbe {
    if !unsettled_turn_previews.is_empty()
        && question_collides_with_unsettled(question, unsettled_turn_previews)
    {
        return CaptureProbe::Terminal(SideChatCaptureOutcome::Indistinguishable(
            "存在未结前序旁聊且与本轮提问预览一致，无法可靠区分归属，请在主终端核对".into(),
        ));
    }

    let (answer_patterns, distinct_answer_anchor) = effective_answer_patterns(provider);
    if answer_patterns.is_empty() {
        return CaptureProbe::NotYet;
    }
    let confirm_patterns = if distinct_answer_anchor {
        compile_lossy_regexes(&provider.side_chat_confirm_patterns)
    } else {
        Vec::new()
    };
    let waiting_patterns = compile_lossy_regexes(&provider.side_chat_waiting_patterns);
    let empty_patterns = compile_lossy_regexes(&provider.side_chat_empty_patterns);
    let error_patterns = compile_lossy_regexes(&provider.side_chat_error_patterns);

    let anchors = collect_new_anchors(&answer_patterns, baseline, current);
    let mut skipped_ranges: Vec<(usize, usize)> = Vec::new();
    let mut best_match: Option<CaptureProbe> = None;

    for (idx, anchor) in anchors.iter().enumerate() {
        let line_start = line_start_of(current, anchor.start);
        let line_end = line_end_of(current, anchor.end);
        let header_line = &current[line_start..line_end];
        let anchor_end_in_line = anchor.end.saturating_sub(line_start);

        let body_start = if line_end < current.len() {
            line_end + 1
        } else {
            current.len()
        };
        let mut block_end = anchors
            .get(idx + 1)
            .map_or(current.len(), |next| line_start_of(current, next.start));
        // 若当前回答块后紧跟新一轮投递确认（如 `💬 Side question:`），在其之前止步
        if body_start < block_end {
            let tail = &current[body_start..block_end];
            if let Some(rel) = confirm_patterns
                .iter()
                .filter_map(|re| re.find(tail).map(|m| m.start()))
                .min()
            {
                block_end = body_start + line_start_of(tail, rel);
            }
        }
        let raw_body = if body_start < block_end {
            &current[body_start..block_end]
        } else {
            ""
        };
        let header_boxed = header_starts_boxed(header_line);

        let (mut header_preview, mut strict_header) =
            extract_header_preview(header_line, anchor_end_in_line);
        // 若标题行本身未携带严格问题预览（例如 Claude 仅打印 `Side question` 或含元数据），尝试从首行 `/btw <question>` 提取
        if (header_preview.is_none() || !strict_header)
            && let Some(first_non_empty) = raw_body
                .lines()
                .map(|l| {
                    if header_boxed {
                        strip_box_side_borders(l)
                    } else {
                        l.trim().to_string()
                    }
                })
                .find(|l| !l.trim().is_empty() && !is_box_top_border(l.trim()))
            && let Some(rest) = first_non_empty
                .trim()
                .strip_prefix("/btw ")
                .or_else(|| first_non_empty.trim().strip_prefix("/BTW "))
        {
            let normalized = sanitize_side_chat_body(strip_one_outer_quote_pair(rest));
            if !normalized.is_empty() {
                header_preview = Some(normalized);
                strict_header = true;
            }
        }

        // 归属判定：遍历 baseline 之后每一个新增回答块
        if !unsettled_turn_previews.is_empty() {
            let Some(preview) = header_preview.as_deref() else {
                return CaptureProbe::Terminal(SideChatCaptureOutcome::Indistinguishable(
                    "存在未结前序旁聊且当前 CLI 回答头不含问题预览，无法可靠区分归属，请在主终端核对".into(),
                ));
            };
            let matches_current = preview_matches_question(preview, question);
            let matches_unsettled = unsettled_turn_previews
                .iter()
                .any(|prev| preview_matches_question(preview, prev));
            match (matches_current, matches_unsettled) {
                (true, true) => {
                    return CaptureProbe::Terminal(SideChatCaptureOutcome::Indistinguishable(
                        "新增回答块预览同时匹配前序未结提问与本轮提问，无法可靠区分归属，请在主终端核对".into(),
                    ));
                }
                (false, true) => {
                    // 首问迟到的成功/空答/报错面板：明确跳过继续等待本轮
                    skipped_ranges.push((line_start, block_end));
                    continue;
                }
                (false, false) => {
                    if strict_header {
                        // 明确归属其他提问的回答块，跳过
                        skipped_ranges.push((line_start, block_end));
                        continue;
                    }
                    // 标题内容无法与本轮或前序匹配（如仅含模型名等元数据），fail-closed
                    return CaptureProbe::Terminal(SideChatCaptureOutcome::Indistinguishable(
                        "存在未结前序旁聊且回答标题无法可靠关联到本轮提问，请在主终端核对".into(),
                    ));
                }
                (true, false) => {}
            }
        } else if strict_header
            && let Some(preview) = header_preview.as_deref()
            && !preview_matches_question(preview, question)
        {
            // 对 Kimi/Hermes/Grok/Qwen/Claude 等严格带问题预览的标题，即使无未结前序也必须核对归属，跳过错题面板
            skipped_ranges.push((line_start, block_end));
            continue;
        }

        match clean_block_body(
            raw_body,
            header_boxed,
            question,
            &waiting_patterns,
            &empty_patterns,
            &error_patterns,
        ) {
            BlockCleanResult::Answer { text, block_closed } => {
                best_match = Some(CaptureProbe::StreamingAnswer {
                    answer: text,
                    block_closed,
                });
            }
            BlockCleanResult::EmptyPlaceholder => {
                best_match = Some(CaptureProbe::Terminal(SideChatCaptureOutcome::Empty));
            }
            BlockCleanResult::Error(err) => {
                best_match = Some(CaptureProbe::Terminal(SideChatCaptureOutcome::Failed(err)));
            }
            BlockCleanResult::EmptyBody {
                block_closed,
                has_waiting_signal,
            } => {
                if best_match.is_none() {
                    best_match = Some(CaptureProbe::WaitingInBlock {
                        block_closed,
                        has_waiting_signal,
                    });
                }
            }
        }
    }

    if let Some(found) = best_match {
        return found;
    }

    // 检查回答块之外的新增报错（如 Hermes 独立的 `❌ /btw failed:`），跳过已忽略迟到块内部的报错
    if !error_patterns.is_empty() {
        for pattern in &error_patterns {
            let old_count = pattern.find_iter(baseline).count();
            for m in pattern.find_iter(current).skip(old_count) {
                let inside_skipped = skipped_ranges
                    .iter()
                    .any(|(s, e)| m.start() >= *s && m.start() < *e);
                if inside_skipped {
                    continue;
                }
                if unsettled_turn_previews.is_empty() {
                    return CaptureProbe::Terminal(SideChatCaptureOutcome::Failed(
                        m.as_str().to_string(),
                    ));
                } else {
                    return CaptureProbe::Terminal(SideChatCaptureOutcome::Indistinguishable(
                        "存在未结前序旁聊且收到无问题归属标识的报错输出，请在主终端核对".into(),
                    ));
                }
            }
        }
    }

    CaptureProbe::NotYet
}

/// 从写前 `baseline` 与当前终端文本 `current` 中无状态提取匹配本轮提问的原生 `/btw` 回答。
///
/// - 返回 `Some(SideChatCaptureOutcome::Answered(text))`：确认归属本轮且清洗后非空；
/// - 返回 `Some(SideChatCaptureOutcome::Empty)`：命中 `side_chat_empty_patterns`（如 `(No answer generated)`）；
/// - 返回 `Some(SideChatCaptureOutcome::Indistinguishable(reason))`：存在未结前序且无法可靠区分归属；
/// - 返回 `Some(SideChatCaptureOutcome::Failed(err))`：明确报错；
/// - 返回 `None`：尚未观察到归属本轮的实质回答（含仅见投递确认、仅见等待态或跳过了迟到的前序面板）。
pub fn extract_native_side_chat_answer(
    provider: &CliProvider,
    baseline: &str,
    current: &str,
    question: &str,
    unsettled_turn_previews: &[String],
) -> Option<SideChatCaptureOutcome> {
    match probe_native_side_chat_answer(
        provider,
        baseline,
        current,
        question,
        unsettled_turn_previews,
    ) {
        CaptureProbe::StreamingAnswer { answer, .. } => {
            Some(SideChatCaptureOutcome::Answered(answer))
        }
        CaptureProbe::Terminal(outcome) => Some(outcome),
        CaptureProbe::NotYet | CaptureProbe::WaitingInBlock { .. } => None,
    }
}

impl ManagedTerminal {
    /// 采集当前终端屏幕与绝对行坐标基线，供后续原生旁聊回答增量提取使用。
    pub fn side_chat_capture_baseline(&self) -> Option<SideChatBaseline> {
        let state = self.state.lock().ok()?;
        Some(capture_baseline(&state))
    }

    /// 投递单帧后观察专属回执。需由后台线程调用，避免阻塞 UI。
    pub fn inject_side_chat_safe(&self, provider: &CliProvider, payload: &str) -> SideChatDelivery {
        self.inject_side_chat_with_baseline(provider, payload)
            .delivery
    }

    /// 投递单帧原生 `/btw` 并返回写前原子基线与规范化提问正文。需由后台线程调用，避免阻塞 UI。
    pub fn inject_side_chat_with_baseline(
        &self,
        provider: &CliProvider,
        payload: &str,
    ) -> SideChatInjectResult {
        use SideChatDelivery::{Confirmed, DeliveryUncertain, DrawerOnly};

        let rejected = |reason: String| SideChatInjectResult {
            delivery: DrawerOnly(reason),
            baseline: None,
            submitted_body: None,
        };

        let gate = match static_native_side_chat_gate(
            &self.provider_id,
            provider,
            self.cli_version_at_spawn(),
        ) {
            Ok(gate) => gate,
            Err(reason) => return rejected(reason),
        };
        let command = gate.command;
        let confirm_patterns = gate.confirm_patterns;
        let error_patterns = gate.error_patterns;
        let body = sanitize_side_chat_body(payload);
        if body.is_empty() {
            return rejected("旁聊正文为空".into());
        }
        let submitted = format!("{command} {body}");
        let frame = format!("\x1b[200~{submitted}\x1b[201~\r");
        if frame.len() > SIDE_CHAT_PTY_MAX_BYTES {
            return rejected("旁聊单帧超过 4096 字节".into());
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
                || self.is_draft_dirty_needs_manual_check()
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
                return rejected(lock_error.into());
            };
            if let Err(reason) = gate(&state) {
                return rejected(reason.into());
            }
            (self.revision(), state.pty_io_revision)
        };
        thread::sleep(QUIET_WINDOW);

        let (wake_on_error, receipt_rx) = mpsc::channel();
        let baseline_snapshot;
        {
            let Ok(mut state) = self.state.lock() else {
                return rejected(lock_error.into());
            };
            if revision != self.revision() || io_revision != state.pty_io_revision {
                return rejected("终端在 180ms 静止窗口内发生变化".into());
            }
            if let Err(reason) = gate(&state) {
                return rejected(reason.into());
            }
            let snap = capture_baseline(&state);
            let baseline_text = snap.screen_text.clone();
            baseline_snapshot = snap;
            state.side_chat_receipt = Some(Receipt {
                baseline: baseline_text,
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
                return SideChatInjectResult {
                    delivery: DeliveryUncertain(format!("单帧写入失败: {error:#}")),
                    baseline: Some(baseline_snapshot),
                    submitted_body: Some(body),
                };
            }
        }

        // 报错立即返回；收到肯定信号后仍观察到窗口结束，确保迟到的否定信号优先。
        let _ = receipt_rx.recv_timeout(CONFIRM_WINDOW);
        let Ok(mut state) = self.state.lock() else {
            return SideChatInjectResult {
                delivery: DeliveryUncertain(lock_error.into()),
                baseline: Some(baseline_snapshot),
                submitted_body: Some(body),
            };
        };
        let Some(receipt) = state.side_chat_receipt.take() else {
            return SideChatInjectResult {
                delivery: DeliveryUncertain("未保留旁聊回执".into()),
                baseline: Some(baseline_snapshot),
                submitted_body: Some(body),
            };
        };
        let delivery = if let Some(error) = receipt.error {
            DeliveryUncertain(format!("旁聊等待回执期间发生错误: {error}"))
        } else if receipt.confirmed && self.is_alive() && !self.detached.load(Ordering::Acquire) {
            Confirmed
        } else {
            DeliveryUncertain("2 秒内未确认原生旁聊，请核查主终端输入框".into())
        };
        SideChatInjectResult {
            delivery,
            baseline: Some(baseline_snapshot),
            submitted_body: Some(body),
        }
    }

    /// 等待并捕获写前 `baseline` 之后归属本轮提问的原生 `/btw` 实际回答块。需在后台线程调用。
    ///
    /// - 在未观察到匹配本轮提问的新增实际回答块前，即使主终端 `Idle` 超 1200ms 也绝不提前结算；
    /// - 自动跳过匹配 `unsettled_turn_previews` 的首问迟到面板（含成功/空答/报错）；
    /// - 存在未结前序且无法可靠区分归属（回答头无预览或同题撞车）时 fail-closed 返回 `Indistinguishable`；
    /// - 命中 `side_chat_empty_patterns` 或清洗后为空一律返回 `Empty`。
    pub fn capture_native_side_chat_answer(
        &self,
        provider: &CliProvider,
        baseline: &SideChatBaseline,
        question: &str,
        unsettled_turn_previews: &[String],
        timeout: Option<Duration>,
        cancel: Option<&AtomicBool>,
    ) -> SideChatCaptureOutcome {
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
            || !self.is_alive()
            || self.detached.load(Ordering::Acquire)
        {
            return SideChatCaptureOutcome::Cancelled;
        }
        if !unsettled_turn_previews.is_empty()
            && question_collides_with_unsettled(question, unsettled_turn_previews)
        {
            return SideChatCaptureOutcome::Indistinguishable(
                "存在未结前序旁聊且与本轮提问预览一致，无法可靠区分归属，请在主终端核对".into(),
            );
        }

        let (answer_patterns, distinct_answer_anchor) = effective_answer_patterns(provider);
        if answer_patterns.is_empty() {
            return SideChatCaptureOutcome::Indistinguishable(
                "未配置原生旁聊实际回答规则，已禁用自动采纳，请在主终端核对回答".into(),
            );
        }
        let budget = timeout.unwrap_or(SIDE_CHAT_CAPTURE_TIMEOUT);
        let start = Instant::now();

        let mut last_answer: Option<String> = None;
        let mut answer_stable_since: Option<Instant> = None;
        let mut empty_block_since: Option<Instant> = None;
        let mut last_revision = self.revision();
        let mut seen_busy_in_block = false;

        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
                || !self.is_alive()
                || self.detached.load(Ordering::Acquire)
            {
                return SideChatCaptureOutcome::Cancelled;
            }

            let (curr_state, curr_rev, effective_baseline, window_text) = {
                let Ok(state) = self.state.lock() else {
                    return SideChatCaptureOutcome::Cancelled;
                };
                let (eff_base, window) = snapshot_window_since_baseline(&state, baseline);
                (state.state, self.revision(), eff_base, window)
            };

            match probe_native_side_chat_answer(
                provider,
                &effective_baseline,
                &window_text,
                question,
                unsettled_turn_previews,
            ) {
                CaptureProbe::Terminal(outcome) => return outcome,
                CaptureProbe::NotYet => {
                    last_answer = None;
                    answer_stable_since = None;
                    empty_block_since = None;
                }
                CaptureProbe::WaitingInBlock {
                    block_closed,
                    has_waiting_signal,
                } => {
                    last_answer = None;
                    answer_stable_since = None;
                    if curr_state == AgentState::Busy {
                        seen_busy_in_block = true;
                    }
                    if has_waiting_signal || curr_state == AgentState::Busy {
                        empty_block_since = None;
                    } else if distinct_answer_anchor || block_closed || seen_busy_in_block {
                        if curr_rev != last_revision {
                            empty_block_since = Some(Instant::now());
                        } else {
                            let since = *empty_block_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= EMPTY_BLOCK_SETTLE_WINDOW {
                                return SideChatCaptureOutcome::Empty;
                            }
                        }
                    } else {
                        empty_block_since = None;
                    }
                }
                CaptureProbe::StreamingAnswer {
                    answer,
                    block_closed,
                } => {
                    empty_block_since = None;
                    if last_answer.as_deref() == Some(answer.as_str()) && curr_rev == last_revision
                    {
                        let threshold = if block_closed && curr_state == AgentState::Idle {
                            ANSWER_STABLE_CLOSED_IDLE
                        } else if curr_state == AgentState::Idle {
                            ANSWER_STABLE_IDLE
                        } else {
                            ANSWER_STABLE_BUSY
                        };
                        if answer_stable_since.is_some_and(|since| since.elapsed() >= threshold) {
                            return SideChatCaptureOutcome::Answered(answer);
                        }
                    } else {
                        last_answer = Some(answer);
                        answer_stable_since = Some(Instant::now());
                    }
                }
            }

            last_revision = curr_rev;
            let elapsed = start.elapsed();
            if elapsed >= budget {
                return SideChatCaptureOutcome::TimedOut;
            }
            let remaining = budget.saturating_sub(elapsed);
            thread::sleep(CAPTURE_POLL_INTERVAL.min(remaining));
        }
    }

    /// 门禁回流旁聊结论至主会话。需由后台线程调用，避免阻塞 UI。
    ///
    /// 严格校验 `AgentState::Idle`（`WaitingApproval` 等非 Idle 一律 0 字节拦截禁强发）、
    /// `BRACKETED_PASTE`、非 `ALT_SCREEN`、无未提交草稿与 180ms 写前静止窗口。
    pub fn inject_side_chat_return_safe(&self, payload: &str) -> SideChatDelivery {
        use SideChatDelivery::{Confirmed, DeliveryUncertain, DrawerOnly};

        if self.provider_id == "shell" {
            return DrawerOnly("Shell 终端不支持旁聊结论回流（0 字节写入）".into());
        }
        let normalized = payload.replace("\r\n", "\n").replace('\r', "\n");
        let body: String = normalized
            .chars()
            .filter_map(|ch| match ch {
                '\n' | '\t' => Some(ch),
                '\u{2028}' | '\u{2029}' => Some('\n'),
                ch if ch.is_control() => None,
                ch => Some(ch),
            })
            .collect();
        let body = body.trim();
        if body.is_empty() {
            return DrawerOnly("回流结论为空（0 字节写入）".into());
        }
        let frame = format!("\x1b[200~{body}\x1b[201~\r");
        if frame.len() > SIDE_CHAT_PTY_MAX_BYTES {
            return DrawerOnly(
                "回流正文超过 4096 字节上限，请使用「复制结论」手动粘贴（0 字节写入）".into(),
            );
        }

        let gate = |state: &TermState| -> Result<(), &'static str> {
            let mode = state.term.mode();
            if !self.is_alive() || self.detached.load(Ordering::Acquire) {
                Err("会话已经退出或分离（0 字节写入）")
            } else if state.state == AgentState::WaitingApproval {
                Err("主会话正在等待审批，已拦截回流（0 字节写入）")
            } else if state.state != AgentState::Idle {
                Err("主会话当前非空闲状态，已拦截回流（0 字节写入）")
            } else if !mode.contains(TermMode::BRACKETED_PASTE)
                || mode.contains(TermMode::ALT_SCREEN)
                || state.synchronized_output
            {
                Err("终端当前模式不允许回流主会话（0 字节写入）")
            } else if self.is_paste_submitting()
                || self.is_draft_dirty_needs_manual_check()
                || state.waiting_user_cooldown
                || state
                    .last_unsubmitted_keystroke_at
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
                || state.side_chat_receipt.is_some()
            {
                Err("主会话存在未提交草稿、正在投递或处于输入保护期，已拦截回流（0 字节写入）")
            } else {
                Ok(())
            }
        };

        let lock_error = "终端状态锁异常（0 字节写入）";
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

        let Ok(mut state) = self.state.lock() else {
            return DrawerOnly(lock_error.into());
        };
        if revision != self.revision() || io_revision != state.pty_io_revision {
            return DrawerOnly(
                "主会话在 180ms 静止窗口内发生变化，已拦截回流（0 字节写入）".into(),
            );
        }
        if let Err(reason) = gate(&state) {
            return DrawerOnly(reason.into());
        }
        if let Err(error) = self.writer.write_bytes(frame.as_bytes()) {
            return DeliveryUncertain(format!("回流主会话写入失败: {error:#}"));
        }
        state.record_pty_input();
        self.revision.fetch_add(1, Ordering::Relaxed);
        Confirmed
    }
}

fn extract_grid_row(grid: &Grid<Cell>, line_idx: Line, cols: usize) -> (String, bool) {
    if cols == 0 {
        return (String::new(), false);
    }
    let cells = &grid[line_idx];
    let mut line = String::new();
    for col in 0..cols {
        let cell = &cells[Column(col)];
        if !cell
            .flags
            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        {
            line.push(cell.c);
            line.extend(cell.zerowidth().into_iter().flatten().copied());
        }
    }
    let wrapped = cells[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    if !wrapped {
        line.truncate(line.trim_end().len());
    }
    (line, wrapped)
}

fn join_physical_rows(rows: &[(String, bool)]) -> String {
    let mut out = String::new();
    for (line, wrapped) in rows {
        out.push_str(line);
        if !*wrapped {
            out.push('\n');
        }
    }
    out
}

fn capture_baseline(state: &TermState) -> SideChatBaseline {
    let grid = state.term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let mut baseline_rows = Vec::with_capacity(rows);
    for row in 0..rows {
        baseline_rows.push(extract_grid_row(grid, Line(row as i32), cols));
    }
    let screen_text = join_physical_rows(&baseline_rows);
    let screen_top_abs = state
        .evicted_lines
        .saturating_add(grid.history_size() as u64);
    SideChatBaseline {
        screen_text,
        baseline_rows,
        screen_top_abs: Some(screen_top_abs),
    }
}

fn snapshot_window_since_baseline(
    state: &TermState,
    baseline: &SideChatBaseline,
) -> (String, String) {
    let Some(base_top_abs) = baseline.screen_top_abs else {
        return (
            baseline.screen_text.clone(),
            active_screen_text(&state.term),
        );
    };
    let grid = state.term.grid();
    let rows = grid.screen_lines();
    let cols = grid.columns();
    let hist = grid.history_size();
    let curr_top_abs = state.evicted_lines.saturating_add(hist as u64);
    let scrolled = curr_top_abs.saturating_sub(base_top_abs);
    let start_hist_offset = scrolled.min(hist as u64) as usize;

    let evicted_from_baseline = scrolled.saturating_sub(hist as u64) as usize;
    let effective_baseline = if evicted_from_baseline == 0 || baseline.baseline_rows.is_empty() {
        baseline.screen_text.clone()
    } else if evicted_from_baseline >= baseline.baseline_rows.len() {
        String::new()
    } else {
        join_physical_rows(&baseline.baseline_rows[evicted_from_baseline..])
    };

    let mut current_rows = Vec::with_capacity(start_hist_offset + rows);
    for back in (1..=start_hist_offset).rev() {
        current_rows.push(extract_grid_row(grid, Line(-(back as i32)), cols));
    }
    for row in 0..rows {
        current_rows.push(extract_grid_row(grid, Line(row as i32), cols));
    }
    (effective_baseline, join_physical_rows(&current_rows))
}

fn active_screen_text(term: &Term<impl EventListener>) -> String {
    let rect = term.grid();
    let rows = rect.screen_lines();
    let cols = rect.columns();
    let mut screen = String::new();
    for row in 0..rows {
        let (line, wrapped) = extract_grid_row(rect, Line(row as i32), cols);
        screen.push_str(&line);
        if !wrapped {
            screen.push('\n');
        }
    }
    screen
}
