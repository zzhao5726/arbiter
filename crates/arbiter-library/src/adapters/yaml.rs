//! Hermes 单文档块映射补丁。YAML 解析仅用于确认键/结构；原文件始终按行区间 splice。

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Range,
};

use yaml_rust2::{Yaml, YamlLoader};

use crate::{Placement, sha256_hex};

use super::{config_key, invalid, newline, segments};

const JOIN: &str = "yaml:added-line-break";
const EMPTY_FLOW: &str = "yaml:empty-flow:";

fn document(source: &str) -> io::Result<Option<Yaml>> {
    let mut docs = YamlLoader::load_from_str(source).map_err(invalid)?;
    match docs.len() {
        0 => Ok(None),
        1 if docs[0].as_hash().is_some() => Ok(docs.pop()),
        _ => Err(invalid("Hermes config must be a single YAML mapping")),
    }
}

pub(super) fn names(source: &str) -> io::Result<BTreeSet<String>> {
    fn add(node: &Yaml, prefix: &str, keys: &mut BTreeSet<String>) {
        if let Some(map) = node.as_hash() {
            for (key, value) in map {
                if let Some(key) = key.as_str() {
                    let path = format!("{prefix}{}", config_key(&[key]));
                    add(value, &path, keys);
                    keys.insert(path);
                }
            }
        }
    }
    let mut keys = BTreeSet::new();
    if let Some(doc) = document(source)? {
        add(&doc, "", &mut keys);
    }
    Ok(keys)
}

struct Field {
    start: usize,
    header_end: usize,
    end: usize,
    boundary: usize,
    indent: usize,
    colon: usize,
}

fn indent(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn fields(
    source: &str,
    range: Range<usize>,
    keys: &BTreeSet<&str>,
    min_indent: usize,
) -> io::Result<BTreeMap<String, Field>> {
    let rows: Vec<_> = source[range.clone()]
        .split_inclusive('\n')
        .scan(range.start, |offset, line| {
            let at = *offset;
            *offset += line.len();
            Some((at, line))
        })
        .collect();
    let mut fields: Vec<(String, Field)> = Vec::new();
    let mut depth = None;
    let mut boundary = range.end;
    for (at, line) in rows {
        let padded = indent(line);
        let rest = line[padded..].trim_end();
        if rest.is_empty() || rest.starts_with('#') {
            continue;
        }
        if matches!(rest, "---" | "...") || rest.starts_with("... #") {
            if rest.starts_with("...") {
                boundary = at;
                break;
            }
            continue;
        }
        if padded < min_indent || rest.starts_with('%') {
            continue;
        }
        if depth.is_none_or(|i| i == padded) {
            for (colon, _) in rest.match_indices(':') {
                let suffix = &rest[colon + 1..];
                if !suffix.is_empty() && !suffix.starts_with(char::is_whitespace) {
                    continue;
                }
                let probe = format!("{}: null", &rest[..colon]);
                let Ok(Some(node)) = document(&probe) else {
                    continue;
                };
                let Some(key) = node
                    .as_hash()
                    .and_then(|map| map.front())
                    .and_then(|(k, _)| k.as_str())
                else {
                    continue;
                };
                if keys.contains(key) {
                    if let Some((_, last)) = fields.last_mut() {
                        last.boundary = at;
                    }
                    depth = Some(padded);
                    fields.push((
                        key.to_owned(),
                        Field {
                            start: at,
                            header_end: at + line.len(),
                            end: at + line.len(),
                            boundary,
                            indent: padded,
                            colon: at + padded + colon,
                        },
                    ));
                    break;
                }
            }
        }
        if let Some((_, last)) = fields.last_mut() {
            last.end = at + line.len();
        }
    }
    if let Some((_, last)) = fields.last_mut() {
        last.boundary = boundary;
    }
    let count = fields.len();
    let result: BTreeMap<_, _> = fields.into_iter().collect();
    if result.len() != count || result.len() != keys.len() {
        return Err(invalid(
            "cannot locate unique YAML block keys (flow/complex keys are unsupported)",
        ));
    }
    Ok(result)
}

fn keys(node: Option<&Yaml>) -> io::Result<BTreeSet<&str>> {
    let Some(node) = node else {
        return Ok(BTreeSet::new());
    };
    node.as_hash()
        .ok_or_else(|| invalid("expected a YAML mapping"))?
        .keys()
        .map(|key| {
            key.as_str()
                .ok_or_else(|| invalid("non-string key in YAML block"))
        })
        .collect()
}

fn marker(key: &str, begin: bool) -> String {
    format!(
        "# arbiter:{} {}",
        if begin { "begin" } else { "end" },
        sha256_hex(key.as_bytes())
    )
}

fn owned_range(source: &str, field: &Field, key: &str) -> io::Result<Range<usize>> {
    let prev_end = field.start.saturating_sub(1);
    let prev_start = source[..prev_end].rfind('\n').map_or(0, |i| i + 1);
    let next = source[field.end..]
        .split_inclusive('\n')
        .next()
        .unwrap_or("");
    let begin = field.start > 0 && source[prev_start..field.start].trim() == marker(key, true);
    let end = next.trim() == marker(key, false);
    match (begin, end) {
        (true, true) => Ok(prev_start..field.end + next.len()),
        (false, false) => Ok(field.start..field.end), // 用户确认接管时，仍只替换这个字段。
        _ => Err(invalid("unpaired Hermes managed markers")),
    }
}

fn block(indent: usize, leaf: &str, key: &str, content: &[u8], eol: &str) -> io::Result<String> {
    // JSON flow values are a YAML subset; no arbitrary YAML text can change indentation.
    let value: serde_json::Value = serde_json::from_slice(content).map_err(invalid)?;
    let leaf = serde_json::to_string(leaf).map_err(invalid)?;
    let pad = " ".repeat(indent);
    Ok(format!(
        "{pad}{}{eol}{pad}{leaf}: {value}{eol}{pad}{}{eol}",
        marker(key, true),
        marker(key, false)
    ))
}

pub(super) fn patch(
    source: &str,
    old: &BTreeSet<&str>,
    placements: &[Placement<'_>],
    state: &mut BTreeSet<String>,
) -> io::Result<(String, bool)> {
    let eol = newline(source);
    let wanted: BTreeMap<_, _> = placements.iter().map(|p| (p.name.as_str(), p)).collect();
    let mut all = old.clone();
    all.extend(wanted.keys().copied());
    let mut output = source.to_owned();
    for key in all {
        let path = segments(key)?;
        let [parent, leaf] = path.as_slice() else {
            return Err(invalid("Hermes target requires a section and a key"));
        };
        let doc = document(&output)?;
        let roots = fields(&output, 0..output.len(), &keys(doc.as_ref())?, 0)?;
        let place = wanted.get(key);
        if let Some(parent_field) = roots.get(parent) {
            let raw_suffix = &output[parent_field.colon + 1..parent_field.header_end];
            let suffix = raw_suffix.trim();
            if let Some(after) = suffix.strip_prefix("{}")
                && (after.trim().is_empty() || after.trim_start().starts_with('#'))
                && place.is_some()
            {
                let offset = raw_suffix.len() - raw_suffix.trim_start().len();
                let at = parent_field.colon + 1 + offset;
                output.replace_range(at..at + 2, "");
                state.insert(format!("{EMPTY_FLOW}{offset}{}", config_key(&[parent])));
                // 重新生成本轮的行区间：去掉 `{}` 后头行缩短了两个字节。
                let indent = parent_field.indent + 2;
                let pos = parent_field.header_end - 2;
                let mut patch = block(indent, leaf, key, place.unwrap().content, eol)?;
                if !output[..pos].ends_with('\n') {
                    patch.insert_str(0, eol);
                    state.insert(format!("{JOIN}{}", config_key(&[parent])));
                }
                output.insert_str(pos, &patch);
                continue;
            }
            if !suffix.is_empty() && !suffix.starts_with('#') {
                return Err(invalid("Hermes managed section must be a block mapping"));
            }
            let node = &doc.as_ref().unwrap()[parent.as_str()];
            let children = if node.is_null() {
                BTreeSet::new()
            } else {
                keys(Some(node))?
            };
            let fields = fields(
                &output,
                parent_field.header_end..parent_field.boundary,
                &children,
                parent_field.indent + 1,
            )?;
            if let Some(field) = fields.get(leaf) {
                if !old.contains(key) && !place.is_some_and(|p| p.takeover) {
                    return Err(invalid("unowned Hermes YAML key"));
                }
                let range = owned_range(&output, field, key)?;
                let patch = place
                    .map(|p| block(field.indent, leaf, key, p.content, eol))
                    .transpose()?
                    .unwrap_or_default();
                output.replace_range(range, &patch);
            } else if let Some(p) = place {
                let indent = fields
                    .values()
                    .next()
                    .map_or(parent_field.indent + 2, |f| f.indent);
                let pos = parent_field.header_end;
                let mut patch = block(indent, leaf, key, p.content, eol)?;
                if !output[..pos].ends_with('\n') {
                    patch.insert_str(0, eol);
                    state.insert(format!("{JOIN}{}", config_key(&[parent])));
                }
                output.insert_str(pos, &patch);
            }
        } else if let Some(p) = place {
            let indent = roots.values().next().map_or(0, |f| f.indent);
            let pos = roots.values().map(|f| f.start).min().unwrap_or_else(|| {
                output
                    .split_inclusive('\n')
                    .scan(0, |at, line| {
                        let pos = *at;
                        *at += line.len();
                        Some((pos, line))
                    })
                    .find(|(_, line)| line.trim() == "..." || line.trim().starts_with("... #"))
                    .map_or(output.len(), |(at, _)| at)
            });
            let parent_key = config_key(&[parent]);
            let header = serde_json::to_string(parent).map_err(invalid)?;
            let mut patch = format!("{}{header}:{eol}", " ".repeat(indent));
            patch.push_str(&block(indent + 2, leaf, key, p.content, eol)?);
            if pos > 0 && !output[..pos].ends_with('\n') {
                patch.insert_str(0, eol);
                state.insert(JOIN.to_owned());
            }
            output.insert_str(pos, &patch);
            state.insert(parent_key);
        }
    }
    let doc = document(&output)?;
    let roots = fields(&output, 0..output.len(), &keys(doc.as_ref())?, 0)?;
    let mut edits = Vec::new();
    let flows: Vec<_> = state
        .iter()
        .filter(|k| k.starts_with(EMPTY_FLOW))
        .cloned()
        .collect();
    for tag in flows {
        let (offset, key) = tag[EMPTY_FLOW.len()..]
            .split_once('/')
            .ok_or_else(|| invalid("invalid Hermes empty-flow metadata"))?;
        let path = segments(&format!("/{key}"))?;
        let parent = &path[0];
        if let Some(field) = roots.get(parent)
            && doc.as_ref().unwrap()[parent.as_str()].is_null()
        {
            let pad: usize = offset.parse().map_err(invalid)?;
            let suffix = &output[field.colon + 1..field.header_end];
            if suffix
                .get(..pad)
                .is_some_and(|s| s.bytes().all(|b| b == b' '))
            {
                let at = field.colon + 1 + pad;
                edits.push((at..at, "{}".to_owned()));
            }
            state.remove(&tag);
        }
    }
    let tracked: Vec<_> = state
        .iter()
        .filter(|k| k.starts_with('/') || k.starts_with(&format!("{JOIN}/")))
        .cloned()
        .collect();
    for tag in tracked {
        let key = tag.strip_prefix(JOIN).unwrap_or(&tag);
        let path = segments(key)?;
        let parent = &path[0];
        if let Some(field) = roots.get(parent) {
            if doc.as_ref().unwrap()[parent.as_str()].is_null() {
                if tag.starts_with(JOIN)
                    && field.header_end == output.len()
                    && output.ends_with('\n')
                {
                    edits.push((output.len() - eol.len()..output.len(), String::new()));
                } else if !tag.starts_with(JOIN)
                    && field.header_end == field.boundary
                    && output[field.colon + 1..field.header_end].trim().is_empty()
                {
                    let mut start = field.start;
                    if state.remove(JOIN) && field.header_end == output.len() && start > 0 {
                        start -= eol.len();
                    }
                    edits.push((start..field.header_end, String::new()));
                }
                state.remove(&tag);
            }
        } else {
            state.remove(&tag);
        }
    }
    super::splice(&mut output, edits)?;
    document(&output)?;
    let empty = output.is_empty();
    Ok((output, empty))
}
