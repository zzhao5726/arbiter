use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    ops::Range,
};

use jsonc_parser::{
    ParseOptions,
    cst::{CstNode, CstRootNode},
};

use crate::{Placement, sha256_hex};

use super::{config_key, invalid, segments, splice, text};

const ROOT: &str = "jsonc:created-root";

#[derive(Clone)]
struct Entry {
    whole: Range<usize>,
    value: Range<usize>,
    comma: Option<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Container {
    Object,
    Array,
}

#[derive(Default)]
struct Index {
    entries: BTreeMap<String, Vec<Entry>>,
    containers: BTreeMap<String, (Container, Range<usize>, bool)>,
}

pub(super) fn is_member(key: &str) -> bool {
    member(key).is_some()
}

fn member(key: &str) -> Option<(&str, &str)> {
    let (parent, leaf) = key.rsplit_once("/~2")?;
    (!parent.is_empty() && leaf.len() == 64 && leaf.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some((parent, leaf))
}

pub(super) fn value_hash(value: &serde_json::Value) -> io::Result<String> {
    // Only a single array member is canonicalized, never the target document.
    let mut normalized = value.clone();
    normalized.sort_all_objects();
    Ok(sha256_hex(
        &serde_json::to_vec(&normalized).map_err(invalid)?,
    ))
}

impl Index {
    fn parse(source: &str) -> io::Result<Self> {
        let body = source.strip_prefix('\u{feff}').unwrap_or(source);
        let root = CstRootNode::parse(body, &ParseOptions::default()).map_err(invalid)?;
        if root.to_string() != body {
            return Err(invalid("JSONC CST offsets do not match input bytes"));
        }
        let mut result = Self::default();
        if let Some(node) = root.value() {
            if node.as_object().is_none() {
                return Err(invalid("JSONC config root must be an object"));
            }
            let start = source.len() - body.len() + offset(&root.children(), node.child_index());
            result.walk(&node, start, "")?;
        }
        Ok(result)
    }

    fn walk(&mut self, node: &CstNode, start: usize, key: &str) -> io::Result<()> {
        let kind = if node.as_object().is_some() {
            Container::Object
        } else if node.as_array().is_some() {
            Container::Array
        } else {
            return Ok(());
        };
        let children = node.children();
        let mut end = start;
        let mut pending: Option<(String, Entry)> = None;
        let mut seen = false;
        for child in children {
            let at = end;
            end += child.to_string().len();
            if child.is_comma() {
                if let Some((_, entry)) = pending.as_mut() {
                    entry.comma = Some(at..end);
                }
            } else if !child.is_trivia() && !child.is_token() {
                if let Some((name, entry)) = pending.take() {
                    self.entries.entry(name).or_default().push(entry);
                }
                seen = true;
                let (name, value, val_at) = if kind == Container::Object {
                    let prop = child
                        .as_object_prop()
                        .ok_or_else(|| invalid("invalid CST object member"))?;
                    let name = prop
                        .decoded_name()
                        .ok_or_else(|| invalid("invalid JSONC key"))?;
                    let value = prop
                        .value()
                        .ok_or_else(|| invalid("missing property value"))?;
                    let val_at = at + offset(&prop.children(), value.child_index());
                    (format!("{key}{}", config_key(&[&name])), value, val_at)
                } else {
                    // Only materialize the member, not the enclosing document.
                    let locator = match child.to_serde_value() {
                        Some(parsed) => format!("{key}/~2{}", value_hash(&parsed)?),
                        None => format!("{key}/~3{at}"), // An unmanaged number may exceed serde_json's range.
                    };
                    (locator, child, at)
                };
                if kind == Container::Object {
                    self.walk(&value, val_at, &name)?;
                }
                let val_end = val_at + value.to_string().len();
                pending = Some((
                    name,
                    Entry {
                        whole: at..val_end,
                        value: val_at..val_end,
                        comma: None,
                    },
                ));
            }
        }
        if let Some((name, entry)) = pending {
            self.entries.entry(name).or_default().push(entry);
        }
        self.containers
            .insert(key.to_owned(), (kind, start..end, seen));
        Ok(())
    }

    fn entry(&self, key: &str) -> io::Result<Option<&Entry>> {
        // A matching leaf below duplicate object ancestors is ambiguous too.
        for (at, _) in key.match_indices('/').skip(1) {
            if self.entries.get(&key[..at]).is_some_and(|v| v.len() > 1) {
                return Err(invalid("duplicate JSONC parent key"));
            }
        }
        match self.entries.get(key).map(Vec::as_slice) {
            None | Some([]) => Ok(None),
            Some([entry]) => Ok(Some(entry)),
            _ => Err(invalid("duplicate JSONC key or array member")),
        }
    }

    fn remove(&self, source: &mut String, key: &str) -> io::Result<()> {
        let Some(entry) = self.entry(key)? else {
            return Ok(());
        };
        let (parent, _) = key
            .rsplit_once('/')
            .ok_or_else(|| invalid("invalid JSONC locator"))?;
        let comma = entry.comma.clone().or_else(|| {
            self.entries
                .iter()
                .filter(|(k, _)| k.rsplit_once('/').is_some_and(|(p, _)| p == parent))
                .flat_map(|(_, entries)| entries)
                .filter(|other| other.whole.end <= entry.whole.start)
                .max_by_key(|other| other.whole.end)
                .and_then(|other| other.comma.clone())
        });
        let mut edits = vec![(entry.whole.clone(), String::new())];
        if let Some(comma) = comma {
            edits.push((comma, String::new()));
        }
        splice(source, edits)
    }
}

fn offset(nodes: &[CstNode], index: usize) -> usize {
    nodes
        .iter()
        .take(index)
        .map(|node| node.to_string().len())
        .sum()
}

pub(super) fn names(source: &str) -> io::Result<BTreeSet<String>> {
    Ok(Index::parse(source)?.entries.into_keys().collect())
}

pub(super) fn patch(
    source: &str,
    old: &BTreeSet<&str>,
    placements: &[Placement<'_>],
    state: &mut BTreeSet<String>,
) -> io::Result<(String, bool)> {
    let wanted: BTreeSet<_> = placements.iter().map(|p| p.name.as_str()).collect();
    // Whole-key management must not overlap independently managed child keys.
    let all: BTreeSet<_> = old.union(&wanted).copied().collect();
    for name in &all {
        if name
            .match_indices('/')
            .skip(1)
            .any(|(i, _)| all.contains(&name[..i]))
        {
            return Err(invalid("overlapping JSONC managed keys"));
        }
    }
    let mut output = source.to_owned();
    for key in old.difference(&wanted) {
        Index::parse(&output)?.remove(&mut output, key)?;
    }
    for placement in placements {
        let value = text(placement.content)?.trim();
        let parsed: serde_json::Value = serde_json::from_str(value).map_err(invalid)?;
        let array = member(&placement.name);
        if let Some((_, digest)) = array {
            if value_hash(&parsed)? != digest {
                return Err(invalid("JSONC array member must match its digest"));
            }
        }
        let index = Index::parse(&output)?;
        if let Some(entry) = index.entry(&placement.name)? {
            if !old.contains(placement.name.as_str()) && !placement.takeover {
                return Err(invalid("unowned JSONC member"));
            }
            if array.is_none() && output[entry.value.clone()] != *value {
                output.replace_range(entry.value.clone(), value);
            }
            continue;
        }
        if !index.containers.contains_key("") {
            output.insert_str(if output.starts_with('\u{feff}') { 3 } else { 0 }, "{}");
            state.insert(ROOT.to_owned());
        }
        let path = array.map_or(placement.name.as_str(), |(path, _)| path);
        let parts = segments(path)?;
        for i in 0..parts.len() {
            let parent = config_key(&parts[..i].iter().map(String::as_str).collect::<Vec<_>>());
            let key = format!("{parent}{}", config_key(&[&parts[i]]));
            let final_part = i + 1 == parts.len();
            let index = Index::parse(&output)?;
            if index.entry(&key)?.is_none() {
                let new = if !final_part {
                    "{}"
                } else if array.is_some() {
                    "[]"
                } else {
                    value
                };
                let encoded = serde_json::to_string(&parts[i]).map_err(invalid)?;
                insert(
                    &index,
                    &mut output,
                    &parent,
                    Container::Object,
                    &format!("{encoded}:{new}"),
                )?;
                if !final_part || array.is_some() {
                    state.insert(key);
                }
            }
        }
        if array.is_some() {
            insert(
                &Index::parse(&output)?,
                &mut output,
                path,
                Container::Array,
                value,
            )?;
        }
    }
    // Prune only containers created by this adapter, deepest first, and only if
    // the byte content is still empty (comments and user-added whitespace count).
    let created: Vec<_> = state
        .iter()
        .filter(|key| key.starts_with('/'))
        .rev()
        .cloned()
        .collect();
    for key in created {
        let index = Index::parse(&output)?;
        if index.entry(&key)?.is_none() {
            state.remove(&key);
        } else if index
            .containers
            .get(&key)
            .is_some_and(|(_, range, _)| matches!(&output[range.clone()], "{}" | "[]"))
        {
            index.remove(&mut output, &key)?;
            state.remove(&key);
        }
    }
    let index = Index::parse(&output)?;
    if state.contains(ROOT)
        && let Some((_, range, _)) = index.containers.get("")
        && &output[range.clone()] == "{}"
    {
        output.replace_range(range.clone(), "");
        state.remove(ROOT);
    }
    let empty = output.is_empty();
    Ok((output, empty))
}

fn insert(
    index: &Index,
    output: &mut String,
    key: &str,
    kind: Container,
    entry: &str,
) -> io::Result<()> {
    let (_, range, seen) = index
        .containers
        .get(key)
        .filter(|(actual, _, _)| *actual == kind)
        .ok_or_else(|| invalid(format!("incompatible JSONC container: {key}")))?;
    // Inserting at the opening token owns its separator; no reindent or trivia move.
    let suffix = if *seen { "," } else { "" };
    output.insert_str(range.start + 1, &format!("{entry}{suffix}"));
    Ok(())
}
