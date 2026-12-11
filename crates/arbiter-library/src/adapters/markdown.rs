use std::{collections::BTreeSet, io, ops::Range};

use crate::{AppliedEntry, Placement};

use super::{invalid, newline, text};

const BEGIN: &str = "<!-- arbiter:begin -->";
const END: &str = "<!-- arbiter:end -->";
const JOIN: &str = "markdown:added-line-break";
const CURSOR_HEADER: &str = "markdown:cursor-frontmatter";

pub(super) fn fence(source: &str) -> io::Result<Option<Range<usize>>> {
    let (mut start, mut found, mut offset) = (None, None, 0);
    for line in source.split_inclusive('\n') {
        match line.trim_end_matches([' ', '\t', '\r', '\n']) {
            BEGIN if start.is_none() && found.is_none() => start = Some(offset),
            END if start.is_some() => found = Some(start.take().unwrap()..offset + line.len()),
            BEGIN | END => return Err(invalid("duplicate or unmatched Markdown fence")),
            _ => {}
        }
        offset += line.len();
    }
    if start.is_some() {
        return Err(invalid("unclosed Markdown fence"));
    }
    Ok(found)
}

pub(super) fn patch(
    source: &str,
    cursor_rule: bool,
    previous: Option<&AppliedEntry>,
    placements: &[Placement<'_>],
    state: &mut BTreeSet<String>,
) -> io::Result<(String, bool)> {
    let mut output = source.to_owned();
    let current = fence(source)?;
    if current.is_some() && previous.is_none() && !placements.iter().any(|p| p.takeover) {
        return Err(invalid("unowned Markdown fence"));
    }
    let eol = newline(source);
    let header = format!("---{eol}alwaysApply: true{eol}---{eol}{eol}");
    let mut block = String::new();
    if !placements.is_empty() {
        block.push_str(BEGIN);
        block.push_str(eol);
        for (index, placement) in placements.iter().enumerate() {
            let body = text(placement.content)?;
            if body
                .lines()
                .any(|line| matches!(line.trim_end(), BEGIN | END))
            {
                return Err(invalid("reserved marker in Markdown payload"));
            }
            if index > 0 {
                block.push_str(eol);
            }
            block.push_str(body);
            if !body.ends_with('\n') {
                block.push_str(eol);
            }
        }
        block.push_str(END);
        block.push_str(eol);
    }
    if let Some(mut range) = current {
        if block.is_empty() && state.remove(JOIN) && range.end == source.len() {
            if source[..range.start].ends_with("\r\n") {
                range.start -= 2;
            } else if source[..range.start].ends_with('\n') {
                range.start -= 1;
            }
        }
        output.replace_range(range, &block);
    } else if !block.is_empty() {
        state.remove(JOIN);
        if !source.is_empty() && !source.ends_with('\n') {
            output.push_str(eol);
            state.insert(JOIN.to_owned());
        }
        if cursor_rule && source.is_empty() {
            output.push_str(&header);
            state.insert(CURSOR_HEADER.to_owned());
        }
        output.push_str(&block);
    }
    if block.is_empty() && state.remove(CURSOR_HEADER) && output.starts_with(&header) {
        output.replace_range(..header.len(), "");
    }
    let empty = output.is_empty();
    Ok((output, empty))
}
