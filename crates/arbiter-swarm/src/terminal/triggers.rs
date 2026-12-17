use std::collections::{HashMap, HashSet};

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use super::{TerminalNotification, TerminalRow};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum TriggerAction {
    #[default]
    ApprovalDetect,
    Highlight {
        fg: String,
        bg: String,
    },
    Notify {
        title: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TerminalTriggerRule {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub action: TriggerAction,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

enum Action {
    ApprovalDetect,
    Highlight { fg: Option<u32>, bg: Option<u32> },
    Notify { title: String },
}

#[derive(Default)]
pub(super) struct TriggerEngine {
    rules: Vec<(Regex, Action)>,
    ready: Vec<Regex>,
    previous_approval: ApprovalObservation,
    active_notices: HashSet<(usize, String)>,
}

#[derive(Default)]
struct ApprovalObservation {
    lines: HashMap<String, usize>,
    actions: HashMap<(usize, String, usize), String>,
}

pub(super) enum ApprovalDeliveryCheck {
    Clear,
    Repainting,
    Detected,
}

impl TriggerEngine {
    pub(super) fn new(approval_patterns: &[String], custom: &[TerminalTriggerRule]) -> Self {
        let defaults = [
            r"\[Y/n\]",
            r"\[y/N\]",
            r"Yes,\s*allow",
            r"Enter to confirm",
            r"Do you want to proceed",
            r"Allow .*\?",
        ];
        let approval_rules = defaults
            .into_iter()
            .chain(approval_patterns.iter().map(String::as_str))
            .filter_map(|pattern| {
                Regex::new(pattern)
                    .ok()
                    .map(|regex| (regex, Action::ApprovalDetect))
            });
        let rgb = |raw: &str| {
            raw.strip_prefix('#')
                .filter(|hex| hex.len() == 6)
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        };
        let custom_rules = custom
            .iter()
            .filter(|rule| rule.enabled && !rule.pattern.is_empty())
            .filter_map(|rule| {
                let regex = RegexBuilder::new(&rule.pattern)
                    .case_insensitive(!rule.case_sensitive)
                    .build()
                    .ok()?;
                let action = match &rule.action {
                    TriggerAction::ApprovalDetect => Action::ApprovalDetect,
                    TriggerAction::Highlight { fg, bg } => Action::Highlight {
                        fg: rgb(fg),
                        bg: rgb(bg),
                    },
                    TriggerAction::Notify { title } => Action::Notify {
                        title: title.clone(),
                    },
                };
                Some((regex, action))
            });
        Self {
            rules: approval_rules.chain(custom_rules).collect(),
            ..Default::default()
        }
    }

    /// provider 的 `ready_patterns`：非法正则忽略，空集合永不命中。
    pub(super) fn with_ready(mut self, ready_patterns: &[String]) -> Self {
        self.ready = ready_patterns.iter().filter_map(|p| Regex::new(p).ok()).collect();
        self
    }

    pub(super) fn tail_has_ready(&self, lines: &[String]) -> bool {
        lines
            .iter()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .take(20)
            .any(|line| self.ready.iter().any(|regex| regex.is_match(line)))
    }

    pub(super) fn has_notices(&self) -> bool {
        self.rules
            .iter()
            .any(|(_, action)| matches!(action, Action::Notify { .. }))
    }

    pub(super) fn rewrote_approval_action(&self, rewritten: &[bool]) -> bool {
        self.previous_approval.actions
            .keys()
            .any(|(_, _, row)| rewritten.get(*row) == Some(&true))
    }

    /// 进入 Idle 时把屏幕上既有的残留审批记为基线：仅它们不再触发，上方新出现或重绘的审批仍然是 fresh。
    pub(super) fn snapshot_current_approval_baseline(&mut self, lines: &[String]) {
        self.previous_approval = self.observe_approval(lines, &[]).1;
    }

    pub(super) fn approval_matches(&mut self, lines: &[String], rewritten: &[bool]) -> bool {
        let (fresh, observed) = self.observe_approval(lines, rewritten);
        self.previous_approval = observed;
        fresh
    }

    /// 非消费式检查尾屏 20 行非空行是否仍有审批/未信任目录弹窗，不更新去重基线。
    pub(super) fn tail_has_approval(&self, lines: &[String]) -> bool {
        lines
            .iter()
            .rev()
            .filter(|line| !line.trim().is_empty())
            .take(20)
            .any(|line| {
                self.rules.iter().any(|(regex, action)| {
                    matches!(action, Action::ApprovalDetect) && regex.is_match(line)
                })
            })
    }

    pub(super) fn approval_before_delivery(
        &mut self,
        lines: &[String],
        rewritten: &[bool],
    ) -> ApprovalDeliveryCheck {
        let (fresh, observed) = self.observe_approval(lines, rewritten);
        if fresh {
            self.previous_approval = observed;
            ApprovalDeliveryCheck::Detected
        } else if self.rewrote_approval_action(rewritten) {
            ApprovalDeliveryCheck::Repainting
        } else {
            ApprovalDeliveryCheck::Clear
        }
    }

    fn observe_approval(
        &self,
        lines: &[String],
        rewritten: &[bool],
    ) -> (bool, ApprovalObservation) {
        let tail: Vec<_> = lines
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, line)| !line.trim().is_empty())
            .take(20)
            .collect();
        let mut observed = ApprovalObservation::default();
        let mut redrawn = false;
        for &(row, line) in &tail {
            if !self.rules.iter().any(|(regex, action)| {
                matches!(action, Action::ApprovalDetect) && regex.is_match(line)
            }) {
                continue;
            }
            *observed.lines.entry(line.clone()).or_default() += 1;
            // 动作可以与批准问题隔着标题和说明。尾部追加的输出不属于旧权限框。
            let before = row.saturating_sub(8);
            for (offset, text) in lines[before..row].iter().enumerate() {
                let action_row = before + offset;
                let Some(action) = approval_action(text) else {
                    continue;
                };
                let key = (row, line.clone(), action_row);
                if rewritten.get(action_row) == Some(&true)
                    && self.previous_approval.actions.get(&key)
                        .is_some_and(|previous| previous != action)
                {
                    redrawn = true;
                }
                observed.actions.insert(key, action.to_string());
            }
        }
        // 同位置、同文案的权限框只有在其原动作行确实被改写时才重新触发。
        let fresh = redrawn || observed.lines.iter().any(|(line, count)| {
            *count > self.previous_approval.lines.get(line).copied().unwrap_or_default()
        });
        (fresh, observed)
    }

    pub(super) fn notices(&mut self, lines: &[String]) -> Vec<TerminalNotification> {
        let mut current = HashSet::new();
        let mut notices = Vec::new();
        for (index, (pattern, action)) in self.rules.iter().enumerate() {
            let Action::Notify { title } = action else {
                continue;
            };
            for line in lines
                .iter()
                .filter(|line| !line.is_empty() && pattern.is_match(line))
            {
                let entry = (index, line.clone());
                if !self.active_notices.contains(&entry) && !current.contains(&entry) {
                    notices.push(TerminalNotification::Trigger {
                        title: title.clone(),
                        body: line.clone(),
                    });
                }
                current.insert(entry);
            }
        }
        self.active_notices = current;
        notices
    }

    pub(super) fn highlight(&self, lines: &mut [TerminalRow]) {
        if !self
            .rules
            .iter()
            .any(|(_, action)| matches!(action, Action::Highlight { .. }))
        {
            return;
        }
        for row in lines {
            let text: String = row.spans.iter().map(|span| span.text.as_str()).collect();
            for (pattern, action) in &self.rules {
                if let Action::Highlight { fg, bg } = action
                    && pattern.is_match(text.trim_end())
                {
                    for span in &mut row.spans {
                        span.fg = fg.or(span.fg);
                        span.bg = bg.or(span.bg);
                    }
                }
            }
        }
    }
}

fn approval_action(text: &str) -> Option<&str> {
    let text =
        text.trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '│' | '┃' | '║'));
    let (label, action) = text.split_once([':', '：'])?;
    let action = action
        .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '│' | '┃' | '║'))
        .trim_start();
    let labels = [
        "Command", "Shell command", "Tool", "Tool call", "Action", "Run",
        "命令", "执行命令", "工具", "操作",
    ];
    (!action.is_empty()
        && labels
            .iter()
            .any(|allowed| label.trim_end().eq_ignore_ascii_case(allowed)))
    .then_some(action)
}

/// 读取当前输出画面，与用户滚回去查看的历史区域无关。
pub(super) fn screen_lines(term: &Term<impl EventListener>) -> Vec<String> {
    let grid = term.grid();
    let mut lines = Vec::with_capacity(grid.screen_lines());
    for row in 0..grid.screen_lines() {
        let cells = &grid[Line(row as i32)];
        let mut line = String::new();
        for col in 0..grid.columns() {
            let cell = &cells[Column(col)];
            if !cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                line.push(cell.c);
                line.extend(cell.zerowidth().into_iter().flatten().copied());
            }
        }
        line.truncate(line.trim_end().len());
        lines.push(line);
    }
    lines
}
