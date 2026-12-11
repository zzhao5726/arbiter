use std::collections::HashSet;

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
    active_notices: HashSet<(usize, String)>,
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
            active_notices: HashSet::new(),
        }
    }

    pub(super) fn needs_screen(&self, check_approval: bool) -> bool {
        check_approval
            || self
                .rules
                .iter()
                .any(|(_, action)| matches!(action, Action::Notify { .. }))
    }

    pub(super) fn approval_matches(&self, lines: &[String]) -> bool {
        lines.iter().rev().take(6).any(|text| {
            !text.is_empty()
                && self.rules.iter().any(|(regex, action)| {
                    matches!(action, Action::ApprovalDetect) && regex.is_match(text)
                })
        })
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
