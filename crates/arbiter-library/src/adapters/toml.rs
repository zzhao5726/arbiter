use std::{collections::BTreeSet, io, ops::Range};

use toml_edit::{DocumentMut, ImDocument, InlineTable, Item, Table, Value};

use crate::Placement;

use super::{config_key, invalid, newline, segments, splice, text};

const JOIN: &str = "toml:added-line-break";

fn collect(item: &Item, key: &str, names: &mut BTreeSet<String>) {
    let Some(table) = item.as_table_like() else {
        return;
    };
    for (name, value) in table.iter() {
        let path = format!("{key}{}", config_key(&[name]));
        collect(value, &path, names);
        names.insert(path);
    }
}

pub(super) fn names(source: &str) -> io::Result<BTreeSet<String>> {
    let doc = source.parse::<DocumentMut>().map_err(invalid)?;
    let mut names = BTreeSet::new();
    collect(doc.as_item(), "", &mut names);
    Ok(names)
}

fn whole_lines(source: &str, span: Range<usize>) -> Range<usize> {
    let start = source[..span.start].rfind('\n').map_or(0, |i| i + 1);
    let end = source[span.end..]
        .find('\n')
        .map_or(source.len(), |i| span.end + i + 1);
    start..end
}

fn table_lines(source: &str, table: &Table, out: &mut Vec<Range<usize>>) -> io::Result<()> {
    if let Some(span) = table.span() {
        out.push(whole_lines(source, span));
    } else if table.is_dotted() {
        return Err(invalid(
            "standalone dotted TOML subtree without a source span",
        ));
    }
    for (_, child) in table.iter() {
        if let Some(t) = child.as_table()
            && !t.is_dotted()
        {
            table_lines(source, t, out)?;
        } else if let Some(array) = child.as_array_of_tables() {
            for t in array.iter() {
                table_lines(source, t, out)?;
            }
        }
    }
    Ok(())
}

fn inline_ranges(table: &InlineTable) -> io::Result<Vec<(&str, Range<usize>)>> {
    let mut ranges: Vec<_> = table
        .iter()
        .map(|(key, val)| {
            let start = table
                .key(key)
                .and_then(|k| k.span())
                .ok_or_else(|| invalid("missing inline TOML key span"))?
                .start;
            let end = val
                .span()
                .ok_or_else(|| invalid("missing inline TOML value span"))?
                .end;
            Ok((key, start..end))
        })
        .collect::<io::Result<_>>()?;
    ranges.sort_by_key(|(_, range)| range.start);
    Ok(ranges)
}

fn removal(source: &str, root: &Table, parts: &[String]) -> io::Result<Vec<Range<usize>>> {
    let (leaf, parents) = parts
        .split_last()
        .ok_or_else(|| invalid("missing TOML key"))?;
    let mut parent = root as &dyn toml_edit::TableLike;
    let mut inline = None;
    let mut explicit = root;
    let mut dotted = 0;
    for (i, part) in parents.iter().enumerate() {
        let Some(item) = parent.get(part) else {
            return Ok(Vec::new());
        };
        parent = item
            .as_table_like()
            .ok_or_else(|| invalid("non-table TOML parent"))?;
        inline = item.as_inline_table();
        if let Some(t) = item.as_table()
            && !t.is_dotted()
        {
            explicit = t;
            dotted = i + 1;
        }
    }
    let Some(item) = parent.get(leaf) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    if let Some(container) = inline {
        let ranges = inline_ranges(container)?;
        let index = ranges
            .iter()
            .position(|(key, _)| *key == leaf)
            .ok_or_else(|| invalid("missing inline member"))?;
        let range = ranges[index].1.clone();
        let between = if let Some((_, next)) = ranges.get(index + 1) {
            range.end..next.start
        } else if index > 0 {
            ranges[index - 1].1.end..range.start
        } else {
            range.end..range.end
        };
        if !between.is_empty() {
            let comma = between.start
                + source[between]
                    .find(',')
                    .ok_or_else(|| invalid("missing TOML inline delimiter"))?;
            out.push(comma..comma + 1);
        }
        out.push(range);
    } else if let Some(t) = item.as_table()
        && !t.is_dotted()
    {
        table_lines(source, t, &mut out)?;
    } else if let Some(array) = item.as_array_of_tables() {
        for t in array.iter() {
            table_lines(source, t, &mut out)?;
        }
    } else {
        // Covers regular assignments as well as root or table dotted assignments.
        let wanted = &parts[dotted..];
        for (keys, value) in explicit.get_values() {
            if keys.len() >= wanted.len() && keys.iter().zip(wanted).all(|(k, p)| k.get() == p) {
                let start = keys[0]
                    .span()
                    .ok_or_else(|| invalid("missing TOML key span"))?
                    .start;
                let end = value
                    .span()
                    .ok_or_else(|| invalid("missing TOML value span"))?
                    .end;
                out.push(whole_lines(source, start..end));
            }
        }
        if out.is_empty() {
            return Err(invalid("unsupported TOML key layout"));
        }
    }
    Ok(out)
}

fn set_table_prefixes(table: &mut Table) {
    table.decor_mut().set_prefix("");
    for (_, child) in table.iter_mut() {
        if let Some(child) = child.as_table_mut() {
            set_table_prefixes(child);
        } else if let Some(array) = child.as_array_of_tables_mut() {
            for table in array.iter_mut() {
                set_table_prefixes(table);
            }
        }
    }
}

pub(super) fn patch(
    source: &str,
    old: &BTreeSet<&str>,
    placements: &[Placement<'_>],
    state: &mut BTreeSet<String>,
) -> io::Result<(String, bool)> {
    let wanted: BTreeSet<_> = placements.iter().map(|p| p.name.as_str()).collect();
    let keys: BTreeSet<_> = old.union(&wanted).copied().collect();
    let mut output = source.to_owned();
    for key in &keys {
        if key
            .match_indices('/')
            .skip(1)
            .any(|(i, _)| keys.contains(&key[..i]))
        {
            return Err(invalid("overlapping TOML managed keys"));
        }
        let doc = ImDocument::parse(output.as_str()).map_err(invalid)?;
        let spans = removal(&output, doc.as_table(), &segments(key)?)?;
        if !spans.is_empty()
            && !old.contains(key)
            && !placements.iter().any(|p| p.name == *key && p.takeover)
        {
            return Err(invalid("unowned TOML key"));
        }
        splice(
            &mut output,
            spans
                .into_iter()
                .map(|range| (range, String::new()))
                .collect(),
        )?;
    }
    // Only remove the generated separator if the managed suffix still reaches EOF.
    if state.remove(JOIN)
        && output.len() < source.len()
        && source.starts_with(&output)
        && output.ends_with('\n')
    {
        let len = if output.ends_with("\r\n") { 2 } else { 1 };
        output.truncate(output.len() - len);
    }
    let eol = newline(source);
    for p in placements {
        let parts = segments(&p.name)?;
        let (leaf, parents) = parts.split_last().unwrap();
        let mut payload = text(p.content)?
            .parse::<DocumentMut>()
            .map_err(invalid)?
            .into_table();
        set_table_prefixes(&mut payload);
        let parsed = ImDocument::parse(output.as_str()).map_err(invalid)?;
        let mut table = parsed.as_item();
        let mut inline = None;
        let mut consumed = 0;
        for part in parents {
            let Some(child) = table.as_table_like().and_then(|t| t.get(part)) else {
                break;
            };
            table = child;
            inline = child.as_inline_table();
            if child.as_table_like().is_none() {
                return Err(invalid("non-table TOML parent"));
            }
            consumed += 1;
        }
        if let Some(parent) = inline {
            if consumed != parents.len() {
                return Err(invalid(
                    "cannot create a nested TOML namespace inside an inline table",
                ));
            }
            let mut node = InlineTable::new();
            node.insert(leaf, Value::InlineTable(payload.into_inline_table()));
            let rendered = node.to_string();
            let pos = parent
                .span()
                .ok_or_else(|| invalid("missing TOML inline container span"))?
                .start
                + 1;
            let comma = if parent.is_empty() { "" } else { "," };
            output.insert_str(
                pos,
                &format!("{}{comma}", rendered[1..rendered.len() - 1].trim()),
            );
        } else {
            // Mutate and render only the new subtree; rendering the original AST would
            // normalize line endings and can reorder dotted keys.
            let mut fragment = DocumentMut::new();
            let mut table = fragment.as_table_mut();
            for part in parents {
                let mut child = Table::new();
                child.set_implicit(true);
                table = table
                    .entry(part)
                    .or_insert(Item::Table(child))
                    .as_table_mut()
                    .unwrap();
            }
            table.insert(leaf, Item::Table(payload));
            if !output.is_empty() && !output.ends_with('\n') {
                output.push_str(eol);
                state.insert(JOIN.to_owned());
            }
            output.push_str(
                &fragment
                    .to_string()
                    .replace("\r\n", "\n")
                    .replace('\n', eol),
            );
        }
    }
    output.parse::<DocumentMut>().map_err(invalid)?;
    let empty = output.is_empty();
    Ok((output, empty))
}
