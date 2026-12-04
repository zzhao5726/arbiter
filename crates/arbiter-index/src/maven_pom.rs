use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::model::{
    FileOutlineItem, MatchConfidence, NavCandidate, NavResolution, SymbolDef, SymbolKind,
};

pub fn is_maven_pom_path(path: &Path) -> bool {
    let name_match = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("pom.xml"));
    let ext_match = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pom"));
    name_match || ext_match
}

pub use is_maven_pom_path as is_maven_pom;

#[derive(Debug, Clone)]
struct TextCoord {
    text: String,
    start: usize,
    end: usize,
    line: u32,
    col: u32,
}

#[derive(Debug, Clone)]
struct PomParent {
    group_id: Option<TextCoord>,
    artifact_id: Option<TextCoord>,
    version: Option<TextCoord>,
    relative_path: Option<TextCoord>,
    has_relative_path_tag: bool,
    block_range: (usize, usize),
    line: u32,
    col: u32,
}

#[derive(Debug, Clone)]
struct PomCoordBlock {
    kind: &'static str, // "dependency" or "plugin"
    is_management: bool,
    group_id: Option<TextCoord>,
    artifact_id: Option<TextCoord>,
    version: Option<TextCoord>,
    block_range: (usize, usize),
    line: u32,
    col: u32,
}

#[derive(Debug, Clone)]
struct PomProperty {
    name: String,
    value: String,
    line: u32,
    col: u32,
}

#[derive(Debug, Clone)]
struct PomModule {
    name: String,
    line: u32,
    col: u32,
    range: (usize, usize),
}

#[derive(Debug, Clone, Default)]
struct ParsedPom {
    group_id: Option<TextCoord>,
    artifact_id: Option<TextCoord>,
    version: Option<TextCoord>,
    parent: Option<PomParent>,
    properties: Vec<PomProperty>,
    modules: Vec<PomModule>,
    coords: Vec<PomCoordBlock>,
}

struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut starts = vec![0];
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                starts.push(idx + 1);
            }
        }
        Self { starts }
    }

    fn offset_to_line_col(&self, offset: usize) -> (u32, u32) {
        let pos = self
            .starts
            .partition_point(|&s| s <= offset)
            .saturating_sub(1);
        let line_start = self.starts.get(pos).copied().unwrap_or(0);
        let col = offset.saturating_sub(line_start) as u32 + 1;
        (pos as u32 + 1, col)
    }

    fn line_col_to_offset(&self, src: &str, line_1: u32, col_1: u32) -> usize {
        let line_idx = line_1.saturating_sub(1) as usize;
        let Some(&line_start) = self.starts.get(line_idx) else {
            return src.len();
        };
        let line_end = self
            .starts
            .get(line_idx + 1)
            .map(|&n| n.saturating_sub(1))
            .unwrap_or(src.len());
        let slice = &src[line_start..line_end];
        let target_chars = col_1.saturating_sub(1) as usize;
        let rel_byte = slice
            .char_indices()
            .nth(target_chars)
            .map(|(b, _)| b)
            .unwrap_or(slice.len());
        line_start + rel_byte
    }
}

/// Mask `<!-- ... -->` comments with spaces (preserving `\n` and byte offsets).
fn mask_xml_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        if &bytes[i..i + 4] == b"<!--" {
            let mut j = i + 4;
            while j + 2 < bytes.len() && &bytes[j..j + 3] != b"-->" {
                j += 1;
            }
            let end = if j + 2 < bytes.len() {
                j + 3
            } else {
                bytes.len()
            };
            for slot in &mut out[i..end] {
                if *slot != b'\n' && *slot != b'\r' {
                    *slot = b' ';
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_ns_prefix(tag: &str) -> &str {
    tag.rsplit(':').next().unwrap_or(tag)
}

#[derive(Default)]
struct CoordBuilder {
    kind: &'static str,
    is_management: bool,
    block_start: usize,
    group_id: Option<TextCoord>,
    artifact_id: Option<TextCoord>,
    version: Option<TextCoord>,
    relative_path: Option<TextCoord>,
    has_relative_path_tag: bool,
}

fn parse_pom(content: &str) -> ParsedPom {
    let masked = mask_xml_comments(content);
    let li = LineIndex::new(&masked);
    let bytes = masked.as_bytes();
    let mut pom = ParsedPom::default();

    struct StackEntry {
        name: String,
        content_start: usize,
    }
    let mut stack: Vec<StackEntry> = Vec::new();
    let mut cur_parent: Option<CoordBuilder> = None;
    let mut cur_coord: Option<CoordBuilder> = None;

    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = masked[i..].find('<') else {
            break;
        };
        let tag_start = i + rel_lt;
        if tag_start + 1 >= bytes.len() {
            break;
        }
        // Skip processing instructions <?...?> and <!DOCTYPE ...> / <![CDATA[...]]>
        if bytes[tag_start + 1] == b'?' || bytes[tag_start + 1] == b'!' {
            if masked[tag_start..].starts_with("<![CDATA[") {
                if let Some(cd_end) = masked[tag_start + 9..].find("]]>") {
                    i = tag_start + 9 + cd_end + 3;
                    continue;
                }
            }
            if let Some(gt) = masked[tag_start + 2..].find('>') {
                i = tag_start + 2 + gt + 1;
                continue;
            }
            break;
        }

        let Some(rel_gt) = masked[tag_start + 1..].find('>') else {
            break;
        };
        let tag_end = tag_start + 1 + rel_gt;
        let inner = masked[tag_start + 1..tag_end].trim();
        let next_pos = tag_end + 1;

        if let Some(close_raw) = inner.strip_prefix('/') {
            let tag_name = strip_ns_prefix(close_raw.split_whitespace().next().unwrap_or(""));
            if let Some(match_idx) = stack.iter().rposition(|e| e.name == tag_name) {
                let entry = stack.remove(match_idx);
                stack.truncate(match_idx);
                let path_names: Vec<&str> = stack.iter().map(|s| s.name.as_str()).collect();
                let raw_val = &masked[entry.content_start..tag_start];
                let trimmed = raw_val.trim();
                let leading_ws = raw_val.len() - raw_val.trim_start().len();
                let val_start = entry.content_start + leading_ws;
                let (line, col) = li.offset_to_line_col(val_start);

                if path_names == ["project"] {
                    match tag_name {
                        "groupId" if !trimmed.is_empty() => {
                            pom.group_id = Some(TextCoord {
                                text: trimmed.to_string(),
                                start: tag_start.min(entry.content_start.saturating_sub(tag_name.len() + 2)),
                                end: next_pos,
                                line,
                                col,
                            });
                        }
                        "artifactId" if !trimmed.is_empty() => {
                            pom.artifact_id = Some(TextCoord {
                                text: trimmed.to_string(),
                                start: val_start,
                                end: val_start + trimmed.len(),
                                line,
                                col,
                            });
                        }
                        "version" if !trimmed.is_empty() => {
                            pom.version = Some(TextCoord {
                                text: trimmed.to_string(),
                                start: val_start,
                                end: val_start + trimmed.len(),
                                line,
                                col,
                            });
                        }
                        "parent" => {
                            if let Some(pb) = cur_parent.take() {
                                let (pl, pc) = li.offset_to_line_col(pb.block_start);
                                let line_anchor = pb
                                    .artifact_id
                                    .as_ref()
                                    .map(|a| (a.line, a.col))
                                    .unwrap_or((pl, pc));
                                pom.parent = Some(PomParent {
                                    group_id: pb.group_id,
                                    artifact_id: pb.artifact_id,
                                    version: pb.version,
                                    relative_path: pb.relative_path,
                                    has_relative_path_tag: pb.has_relative_path_tag,
                                    block_range: (pb.block_start, next_pos),
                                    line: line_anchor.0,
                                    col: line_anchor.1,
                                });
                            }
                        }
                        _ => {}
                    }
                } else if path_names == ["project", "parent"] {
                    if let Some(pb) = cur_parent.as_mut() {
                        let tc = TextCoord {
                            text: trimmed.to_string(),
                            start: entry.content_start.saturating_sub(tag_name.len() + 2),
                            end: next_pos,
                            line,
                            col,
                        };
                        match tag_name {
                            "groupId" if !trimmed.is_empty() => pb.group_id = Some(tc),
                            "artifactId" if !trimmed.is_empty() => pb.artifact_id = Some(tc),
                            "version" if !trimmed.is_empty() => pb.version = Some(tc),
                            "relativePath" => {
                                pb.has_relative_path_tag = true;
                                pb.relative_path = Some(tc);
                            }
                            _ => {}
                        }
                    }
                } else if path_names.ends_with(&["properties"])
                    && path_names.first().copied() == Some("project")
                {
                    let full_start = entry.content_start.saturating_sub(tag_name.len() + 2);
                    let (tl, tc) = li.offset_to_line_col(full_start);
                    pom.properties.push(PomProperty {
                        name: tag_name.to_string(),
                        value: trimmed.to_string(),
                        line: tl,
                        col: tc,
                    });
                } else if path_names.ends_with(&["modules"]) && tag_name == "module" {
                    if !trimmed.is_empty() {
                        let full_start = entry.content_start.saturating_sub(tag_name.len() + 2);
                        pom.modules.push(PomModule {
                            name: trimmed.to_string(),
                            line,
                            col,
                            range: (full_start, next_pos),
                        });
                    }
                } else if (tag_name == "dependency" || tag_name == "plugin")
                    && let Some(cb) = cur_coord.take()
                {
                    let (cl, cc) = li.offset_to_line_col(cb.block_start);
                    let anchor = cb
                        .artifact_id
                        .as_ref()
                        .map(|a| (a.line, a.col))
                        .unwrap_or((cl, cc));
                    pom.coords.push(PomCoordBlock {
                        kind: cb.kind,
                        is_management: cb.is_management,
                        group_id: cb.group_id,
                        artifact_id: cb.artifact_id,
                        version: cb.version,
                        block_range: (cb.block_start, next_pos),
                        line: anchor.0,
                        col: anchor.1,
                    });
                } else if let Some(cb) = cur_coord.as_mut() {
                    let expected_parent = cb.kind;
                    if path_names.last().copied() == Some(expected_parent) {
                        let tc = TextCoord {
                            text: trimmed.to_string(),
                            start: entry.content_start.saturating_sub(tag_name.len() + 2),
                            end: next_pos,
                            line,
                            col,
                        };
                        match tag_name {
                            "groupId" if !trimmed.is_empty() => cb.group_id = Some(tc),
                            "artifactId" if !trimmed.is_empty() => cb.artifact_id = Some(tc),
                            "version" if !trimmed.is_empty() => cb.version = Some(tc),
                            _ => {}
                        }
                    }
                }
            }
        } else {
            let self_closing = inner.ends_with('/');
            let open_core = inner.trim_end_matches('/').trim();
            let tag_name = strip_ns_prefix(open_core.split_whitespace().next().unwrap_or(""));
            if !tag_name.is_empty() {
                if self_closing {
                    let path_names: Vec<&str> = stack.iter().map(|s| s.name.as_str()).collect();
                    if path_names == ["project", "parent"] && tag_name == "relativePath" {
                        if let Some(pb) = cur_parent.as_mut() {
                            pb.has_relative_path_tag = true;
                            pb.relative_path = None;
                        }
                    }
                } else {
                    let path_names: Vec<&str> = stack.iter().map(|s| s.name.as_str()).collect();
                    if path_names == ["project"] && tag_name == "parent" {
                        cur_parent = Some(CoordBuilder {
                            kind: "parent",
                            block_start: tag_start,
                            ..Default::default()
                        });
                    } else if tag_name == "dependency"
                        && path_names.last().copied() == Some("dependencies")
                    {
                        cur_coord = Some(CoordBuilder {
                            kind: "dependency",
                            is_management: path_names.contains(&"dependencyManagement"),
                            block_start: tag_start,
                            ..Default::default()
                        });
                    } else if tag_name == "plugin"
                        && path_names.last().copied() == Some("plugins")
                    {
                        cur_coord = Some(CoordBuilder {
                            kind: "plugin",
                            is_management: path_names.contains(&"pluginManagement"),
                            block_start: tag_start,
                            ..Default::default()
                        });
                    }
                    stack.push(StackEntry {
                        name: tag_name.to_string(),
                        content_start: next_pos,
                    });
                }
            }
        }
        i = next_pos;
    }

    pom
}

/// Check if cursor offset sits inside `${prop_name}`.
fn extract_prop_placeholder_at(content: &str, offset: usize) -> Option<String> {
    let clamped = offset.min(content.len());
    let search_start = clamped.saturating_sub(128);
    let prefix = &content[search_start..clamped];
    let dollar_rel = prefix.rfind("${")?;
    let abs_open = search_start + dollar_rel;
    // Ensure there isn't a closing brace before cursor
    if content[abs_open + 2..clamped].contains('}') {
        return None;
    }
    let rest_end = (abs_open + 160).min(content.len());
    let close_rel = content[abs_open + 2..rest_end].find('}')?;
    let name = content[abs_open + 2..abs_open + 2 + close_rel].trim();
    if name.is_empty()
        || name.contains('\n')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return None;
    }
    Some(name.to_string())
}

fn expand_pom_props(raw: &str, props: &HashMap<String, String>) -> String {
    let mut cur = raw.to_string();
    for _ in 0..4 {
        let mut changed = false;
        let mut out = String::with_capacity(cur.len());
        let mut i = 0usize;
        while i < cur.len() {
            if cur[i..].starts_with("${")
                && let Some(end_rel) = cur[i + 2..].find('}')
            {
                let key = cur[i + 2..i + 2 + end_rel].trim();
                if let Some(val) = props.get(key) {
                    out.push_str(val);
                    i = i + 2 + end_rel + 1;
                    changed = true;
                    continue;
                }
            }
            let ch = cur[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        cur = out;
        if !changed {
            break;
        }
    }
    cur
}

fn collect_pom_props_map(pom: &ParsedPom) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for p in &pom.properties {
        map.entry(p.name.clone()).or_insert_with(|| p.value.clone());
    }
    if let Some(g) = pom
        .group_id
        .as_ref()
        .or_else(|| pom.parent.as_ref().and_then(|p| p.group_id.as_ref()))
    {
        map.insert("project.groupId".to_string(), g.text.clone());
    }
    if let Some(a) = &pom.artifact_id {
        map.insert("project.artifactId".to_string(), a.text.clone());
    }
    if let Some(v) = pom
        .version
        .as_ref()
        .or_else(|| pom.parent.as_ref().and_then(|p| p.version.as_ref()))
    {
        map.insert("project.version".to_string(), v.text.clone());
    }
    if let Some(parent) = &pom.parent {
        if let Some(g) = &parent.group_id {
            map.insert("project.parent.groupId".to_string(), g.text.clone());
        }
        if let Some(a) = &parent.artifact_id {
            map.insert("project.parent.artifactId".to_string(), a.text.clone());
        }
        if let Some(v) = &parent.version {
            map.insert("project.parent.version".to_string(), v.text.clone());
        }
    }
    map
}

fn collect_workspace_poms(workspace_roots: &[PathBuf], cur_pom: &Path) -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();
    let mut roots: Vec<PathBuf> = workspace_roots.to_vec();
    if let Some(parent) = cur_pom.parent() {
        roots.push(parent.to_path_buf());
        if let Some(gp) = parent.parent() {
            roots.push(gp.to_path_buf());
        }
    }

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        walk_pom_dir(&root, 0, &mut seen, &mut out);
        if out.len() >= 400 {
            break;
        }
    }
    out
}

fn walk_pom_dir(dir: &Path, depth: usize, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    if depth > 7 || out.len() >= 400 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if p.is_dir() {
            if name_str.starts_with('.')
                || matches!(
                    name_str.as_ref(),
                    "target" | "node_modules" | "dist" | "build" | "out"
                )
            {
                continue;
            }
            walk_pom_dir(&p, depth + 1, seen, out);
        } else if is_maven_pom_path(&p) {
            let canonical = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(canonical) {
                out.push(p);
            }
        }
    }
}

fn resolve_m2_pom_path(group_id: &str, artifact_id: &str, version: Option<&str>) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if group_id.trim().is_empty() || artifact_id.trim().is_empty() {
        return None;
    }
    let mut base = home.join(".m2").join("repository");
    for seg in group_id.trim().split('.') {
        if !seg.is_empty() {
            base.push(seg);
        }
    }
    base.push(artifact_id.trim());
    if !base.is_dir() {
        return None;
    }
    if let Some(ver) = version.map(str::trim).filter(|v| !v.is_empty() && !v.contains("${")) {
        let exact = base.join(ver).join(format!("{artifact_id}-{ver}.pom"));
        if exact.is_file() {
            return Some(exact);
        }
    }
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&base) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let ver_name = entry.file_name().to_string_lossy().to_string();
                let pom = p.join(format!("{artifact_id}-{ver_name}.pom"));
                if pom.is_file() {
                    candidates.push((ver_name, pom));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

fn normalize_lexical_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(
                    out.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    out.pop();
                } else {
                    out.push(comp);
                }
            }
            _ => out.push(comp),
        }
    }
    out
}

fn resolve_relative_pom_file(cur_pom: &Path, raw_rel: &str) -> Option<PathBuf> {
    let cur_dir = cur_pom.parent()?;
    let rel = raw_rel.trim();
    if rel.is_empty() {
        return None;
    }
    let joined = normalize_lexical_path(&cur_dir.join(rel));
    if joined.is_dir() {
        let p = joined.join("pom.xml");
        return p.is_file().then_some(p);
    }
    if joined.is_file() {
        return Some(joined);
    }
    None
}

fn find_pom_by_coords(
    cur_pom: &Path,
    group_id: Option<&str>,
    artifact_id: &str,
    version: Option<&str>,
    relative_hint: Option<&str>,
    workspace_roots: &[PathBuf],
) -> Vec<(PathBuf, ParsedPom, MatchConfidence, String)> {
    let mut hits = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    if let Some(rel) = relative_hint
        && let Some(p) = resolve_relative_pom_file(cur_pom, rel)
        && let Ok(txt) = fs::read_to_string(&p)
    {
        let parsed = parse_pom(&txt);
        let art_ok = parsed
            .artifact_id
            .as_ref()
            .is_some_and(|a| a.text == artifact_id);
        let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if (art_ok || !artifact_id.is_empty()) && seen.insert(canon) {
            hits.push((
                p,
                parsed,
                if art_ok {
                    MatchConfidence::Exact
                } else {
                    MatchConfidence::High
                },
                format!("relativePath `{rel}`"),
            ));
        }
    }

    if hits.is_empty() {
        let cur_canon = fs::canonicalize(cur_pom).unwrap_or_else(|_| cur_pom.to_path_buf());
        for p in collect_workspace_poms(workspace_roots, cur_pom) {
            let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if canon == cur_canon || seen.contains(&canon) {
                continue;
            }
            let Ok(txt) = fs::read_to_string(&p) else {
                continue;
            };
            let parsed = parse_pom(&txt);
            let Some(p_art) = parsed.artifact_id.as_ref().map(|a| a.text.as_str()) else {
                continue;
            };
            if p_art != artifact_id {
                continue;
            }
            let p_grp = parsed
                .group_id
                .as_ref()
                .or_else(|| parsed.parent.as_ref().and_then(|pr| pr.group_id.as_ref()))
                .map(|g| g.text.clone());
            let grp_match = match (group_id, p_grp.as_deref()) {
                (Some(want), Some(have)) => want == have,
                _ => true,
            };
            let conf = if group_id.is_some() && grp_match {
                MatchConfidence::Exact
            } else if grp_match {
                MatchConfidence::High
            } else {
                MatchConfidence::Medium
            };
            seen.insert(canon);
            let grp_disp = p_grp.unwrap_or_else(|| "*".to_string());
            hits.push((
                p,
                parsed,
                conf,
                format!("工作区 POM {grp_disp}:{artifact_id}"),
            ));
        }
    }

    if hits.is_empty()
        && let Some(grp) = group_id
        && let Some(m2_pom) = resolve_m2_pom_path(grp, artifact_id, version)
        && let Ok(txt) = fs::read_to_string(&m2_pom)
    {
        let parsed = parse_pom(&txt);
        hits.push((
            m2_pom,
            parsed,
            MatchConfidence::High,
            format!("本地仓库 ~/.m2 ({grp}:{artifact_id})"),
        ));
    }

    hits.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    hits
}

fn locate_parent_pom(
    cur_pom: &Path,
    pom: &ParsedPom,
    parent: &PomParent,
    workspace_roots: &[PathBuf],
) -> Vec<(PathBuf, ParsedPom, MatchConfidence, String)> {
    let props = collect_pom_props_map(pom);
    let grp = parent
        .group_id
        .as_ref()
        .map(|g| expand_pom_props(&g.text, &props));
    let Some(art) = parent
        .artifact_id
        .as_ref()
        .map(|a| expand_pom_props(&a.text, &props))
    else {
        return Vec::new();
    };
    let ver = parent
        .version
        .as_ref()
        .map(|v| expand_pom_props(&v.text, &props));

    let rel_hint: Option<&str> = if parent.has_relative_path_tag {
        parent
            .relative_path
            .as_ref()
            .map(|r| r.text.as_str())
            .filter(|s| !s.trim().is_empty())
    } else {
        Some("../pom.xml")
    };

    find_pom_by_coords(
        cur_pom,
        grp.as_deref(),
        &art,
        ver.as_deref(),
        rel_hint,
        workspace_roots,
    )
}

fn find_property_in_chain(
    cur_pom: &Path,
    pom: &ParsedPom,
    prop_name: &str,
    workspace_roots: &[PathBuf],
) -> Option<(PathBuf, PomProperty, HashMap<String, String>)> {
    if let Some(hit) = pom.properties.iter().find(|p| p.name == prop_name) {
        return Some((cur_pom.to_path_buf(), hit.clone(), collect_pom_props_map(pom)));
    }
    let mut cur_path = cur_pom.to_path_buf();
    let mut cur_parsed = pom.clone();
    let mut visited: HashSet<PathBuf> = HashSet::from([
        fs::canonicalize(cur_pom).unwrap_or_else(|_| cur_pom.to_path_buf()),
    ]);

    for _ in 0..6 {
        let Some(parent) = cur_parsed.parent.as_ref() else {
            break;
        };
        let hits = locate_parent_pom(&cur_path, &cur_parsed, parent, workspace_roots);
        let Some((next_path, next_pom, _, _)) = hits.into_iter().next() else {
            break;
        };
        let canon = fs::canonicalize(&next_path).unwrap_or_else(|_| next_path.clone());
        if !visited.insert(canon) {
            break;
        }
        if let Some(hit) = next_pom.properties.iter().find(|p| p.name == prop_name) {
            return Some((next_path, hit.clone(), collect_pom_props_map(&next_pom)));
        }
        cur_path = next_path;
        cur_parsed = next_pom;
    }
    None
}

fn collect_chain_props(
    cur_pom: &Path,
    pom: &ParsedPom,
    workspace_roots: &[PathBuf],
) -> HashMap<String, String> {
    let mut merged = collect_pom_props_map(pom);
    let mut cur_path = cur_pom.to_path_buf();
    let mut cur_parsed = pom.clone();
    let mut visited: HashSet<PathBuf> = HashSet::from([
        fs::canonicalize(cur_pom).unwrap_or_else(|_| cur_pom.to_path_buf()),
    ]);
    for _ in 0..5 {
        let Some(parent) = cur_parsed.parent.as_ref() else {
            break;
        };
        let hits = locate_parent_pom(&cur_path, &cur_parsed, parent, workspace_roots);
        let Some((next_path, next_pom, _, _)) = hits.into_iter().next() else {
            break;
        };
        let canon = fs::canonicalize(&next_path).unwrap_or_else(|_| next_path.clone());
        if !visited.insert(canon) {
            break;
        }
        for (k, v) in collect_pom_props_map(&next_pom) {
            merged.entry(k).or_insert(v);
        }
        cur_path = next_path;
        cur_parsed = next_pom;
    }
    merged
}

fn make_pom_candidate(
    path: PathBuf,
    name: String,
    kind: SymbolKind,
    line: u32,
    col: u32,
    sig: Option<String>,
    confidence: MatchConfidence,
    reason: String,
) -> NavCandidate {
    NavCandidate {
        def: SymbolDef {
            name: name.clone(),
            qualified_name: format!("{}:{}", path.display(), line),
            kind,
            file: path,
            line,
            col,
            end_line: line,
            parent_name: Some("pom.xml".to_string()),
            package_ns: None,
            signature: sig,
            return_or_type: None,
            repo_id: "maven".to_string(),
        },
        confidence,
        score: match confidence {
            MatchConfidence::Exact => 100,
            MatchConfidence::High => 85,
            MatchConfidence::Medium => 60,
            MatchConfidence::Low => 30,
        },
        reason,
    }
}

fn hits_to_resolution(
    hits: Vec<(PathBuf, ParsedPom, MatchConfidence, String)>,
    fallback_label: &str,
    not_found_msg: String,
) -> NavResolution {
    if hits.is_empty() {
        return NavResolution::NotFound {
            reason: not_found_msg,
        };
    }
    let cands: Vec<NavCandidate> = hits
        .into_iter()
        .map(|(path, parsed, conf, reason)| {
            let (line, col, name) = if let Some(art) = parsed.artifact_id {
                (art.line, art.col, art.text)
            } else {
                (1, 1, fallback_label.to_string())
            };
            let grp = parsed
                .group_id
                .as_ref()
                .or_else(|| parsed.parent.as_ref().and_then(|p| p.group_id.as_ref()))
                .map(|g| g.text.as_str())
                .unwrap_or("");
            let sig = if grp.is_empty() {
                None
            } else {
                Some(format!("{grp}:{name}"))
            };
            make_pom_candidate(path, name, SymbolKind::Module, line, col, sig, conf, reason)
        })
        .collect();
    if cands.len() == 1 {
        NavResolution::Jump(cands.into_iter().next().unwrap())
    } else {
        NavResolution::Choose(cands)
    }
}

/// Inspect `<tag>com.foo.Bar</tag>` to see if cursor sits on a Java FQCN so AST index can resolve it.
fn looks_like_java_fqcn_at(content: &str, offset: usize) -> bool {
    let clamped = offset.min(content.len());
    let bytes = content.as_bytes();
    let is_fqcn_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'$');
    let mut s = clamped;
    while s > 0 && is_fqcn_char(bytes[s - 1]) {
        s -= 1;
    }
    let mut e = clamped;
    while e < bytes.len() && is_fqcn_char(bytes[e]) {
        e += 1;
    }
    let token = &content[s..e];
    token.contains('.')
        && token
            .rsplit('.')
            .next()
            .is_some_and(|last| last.chars().next().is_some_and(|c| c.is_ascii_uppercase()))
}

pub fn resolve_maven_pom_definition(
    active_file: &Path,
    content: &str,
    line_1: u32,
    col_1: u32,
    workspace_roots: &[PathBuf],
) -> Option<NavResolution> {
    let li = LineIndex::new(content);
    let offset = li.line_col_to_offset(content, line_1, col_1);
    let pom = parse_pom(content);

    // 1. `${property}` placeholder resolution (supports current POM + parent POM chain)
    if let Some(prop_name) = extract_prop_placeholder_at(content, offset) {
        if let Some((target_file, prop, _)) =
            find_property_in_chain(active_file, &pom, &prop_name, workspace_roots)
        {
            return Some(NavResolution::Jump(make_pom_candidate(
                target_file,
                prop.name,
                SymbolKind::Property,
                prop.line,
                prop.col,
                Some(format!("<{0}>{1}</{0}>", prop_name, prop.value)),
                MatchConfidence::Exact,
                format!("Maven 属性 ${{{prop_name}}}"),
            )));
        }
        return Some(NavResolution::NotFound {
            reason: format!("未在当前或父级 pom.xml 中找到属性 `${{{prop_name}}}`"),
        });
    }

    // 2. `<module>sub-dir</module>`
    if let Some(m) = pom
        .modules
        .iter()
        .find(|m| offset >= m.range.0 && offset <= m.range.1)
    {
        if let Some(target_pom) = resolve_relative_pom_file(active_file, &m.name) {
            let (line, col) = fs::read_to_string(&target_pom)
                .ok()
                .and_then(|t| parse_pom(&t).artifact_id.map(|a| (a.line, a.col)))
                .unwrap_or((1, 1));
            return Some(NavResolution::Jump(make_pom_candidate(
                target_pom,
                m.name.clone(),
                SymbolKind::Module,
                line,
                col,
                Some(format!("<module>{}</module>", m.name)),
                MatchConfidence::Exact,
                format!("Maven 子模块 `{}`", m.name),
            )));
        }
        return Some(NavResolution::NotFound {
            reason: format!("未找到模块 `{}` 对应的 pom.xml", m.name),
        });
    }

    // 3. `<parent>` block & `<relativePath>`
    if let Some(parent) = pom.parent.as_ref()
        && offset >= parent.block_range.0
        && offset <= parent.block_range.1
    {
        if let Some(rel) = parent.relative_path.as_ref()
            && offset >= rel.start
            && offset <= rel.end
            && !rel.text.trim().is_empty()
        {
            if let Some(target_pom) = resolve_relative_pom_file(active_file, &rel.text) {
                let (line, col, name) = fs::read_to_string(&target_pom)
                    .ok()
                    .and_then(|t| parse_pom(&t).artifact_id.map(|a| (a.line, a.col, a.text)))
                    .unwrap_or((1, 1, "parent".to_string()));
                return Some(NavResolution::Jump(make_pom_candidate(
                    target_pom,
                    name,
                    SymbolKind::Module,
                    line,
                    col,
                    Some(rel.text.clone()),
                    MatchConfidence::Exact,
                    format!("relativePath `{}`", rel.text),
                )));
            }
            return Some(NavResolution::NotFound {
                reason: format!("未找到 relativePath `{}` 对应的 pom.xml", rel.text),
            });
        }

        let hits = locate_parent_pom(active_file, &pom, parent, workspace_roots);
        let grp_s = parent
            .group_id
            .as_ref()
            .map(|g| g.text.as_str())
            .unwrap_or("?");
        let art_s = parent
            .artifact_id
            .as_ref()
            .map(|a| a.text.as_str())
            .unwrap_or("?");
        return Some(hits_to_resolution(
            hits,
            art_s,
            format!("未在工作区或 ~/.m2 找到父 POM `{grp_s}:{art_s}`"),
        ));
    }

    // 4. `<dependency>` or `<plugin>` block
    if let Some(cb) = pom
        .coords
        .iter()
        .find(|c| offset >= c.block_range.0 && offset <= c.block_range.1)
    {
        let Some(art_tc) = cb.artifact_id.as_ref() else {
            return Some(NavResolution::NotFound {
                reason: "该依赖/插件未声明 <artifactId>".to_string(),
            });
        };
        let props = collect_chain_props(active_file, &pom, workspace_roots);
        let art = expand_pom_props(&art_tc.text, &props);
        let mut grp = cb
            .group_id
            .as_ref()
            .map(|g| expand_pom_props(&g.text, &props));
        if grp.is_none() && cb.kind == "plugin" {
            grp = Some("org.apache.maven.plugins".to_string());
        }
        let mut ver = cb
            .version
            .as_ref()
            .map(|v| expand_pom_props(&v.text, &props));
        if ver.is_none() && !cb.is_management {
            // Try looking up version from current POM's dependencyManagement/pluginManagement
            ver = pom
                .coords
                .iter()
                .find(|m| {
                    m.is_management
                        && m.kind == cb.kind
                        && m.artifact_id.as_ref().is_some_and(|a| a.text == art)
                        && (grp.is_none() || m.group_id.as_ref().is_some_and(|g| Some(&g.text) == grp.as_ref()))
                })
                .and_then(|m| m.version.as_ref())
                .map(|v| expand_pom_props(&v.text, &props));
        }
        let hits = find_pom_by_coords(
            active_file,
            grp.as_deref(),
            &art,
            ver.as_deref(),
            None,
            workspace_roots,
        );
        let coord_disp = match grp.as_deref() {
            Some(g) => format!("{g}:{art}"),
            None => art.clone(),
        };
        return Some(hits_to_resolution(
            hits,
            &art,
            format!("未在工作区或 ~/.m2 找到 POM `{coord_disp}`"),
        ));
    }

    // 5. Fallback for Java FQCN values inside XML (e.g. <mainClass>com.foo.App</mainClass>)
    if looks_like_java_fqcn_at(content, offset) {
        return None;
    }

    Some(NavResolution::NotFound {
        reason: "当前 POM 位置无可跳转的模块、依赖或属性".to_string(),
    })
}

pub fn resolve_maven_pom_super(
    active_file: &Path,
    content: &str,
    workspace_roots: &[PathBuf],
) -> NavResolution {
    let pom = parse_pom(content);
    let Some(parent) = pom.parent.as_ref() else {
        return NavResolution::NotFound {
            reason: "当前 pom.xml 未声明 <parent>".to_string(),
        };
    };
    let hits = locate_parent_pom(active_file, &pom, parent, workspace_roots);
    let grp_s = parent
        .group_id
        .as_ref()
        .map(|g| g.text.as_str())
        .unwrap_or("?");
    let art_s = parent
        .artifact_id
        .as_ref()
        .map(|a| a.text.as_str())
        .unwrap_or("?");
    hits_to_resolution(
        hits,
        art_s,
        format!("未在工作区或 ~/.m2 找到父 POM `{grp_s}:{art_s}`"),
    )
}

pub fn hover_maven_pom(
    active_file: &Path,
    content: &str,
    line_1: u32,
    col_1: u32,
    workspace_roots: &[PathBuf],
) -> Option<String> {
    let li = LineIndex::new(content);
    let offset = li.line_col_to_offset(content, line_1, col_1);
    let pom = parse_pom(content);

    if let Some(prop_name) = extract_prop_placeholder_at(content, offset) {
        if let Some((target_file, prop, props_map)) =
            find_property_in_chain(active_file, &pom, &prop_name, workspace_roots)
        {
            let expanded = expand_pom_props(&prop.value, &props_map);
            let fname = target_file
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("pom.xml");
            return Some(format!(
                "**Maven 属性** `${{{prop_name}}}` = `{expanded}`\n\n定义于 `{fname}:{}`",
                prop.line
            ));
        }
        return Some(format!(
            "**Maven 属性** `${{{prop_name}}}`\n\n未在当前或父级 pom.xml 中解析到定义"
        ));
    }

    if let Some(m) = pom
        .modules
        .iter()
        .find(|m| offset >= m.range.0 && offset <= m.range.1)
    {
        let resolved = resolve_relative_pom_file(active_file, &m.name)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "未找到 pom.xml".to_string());
        return Some(format!(
            "**Maven 子模块** `{}`\n\n路径: `{resolved}`",
            m.name
        ));
    }

    if let Some(parent) = pom.parent.as_ref()
        && offset >= parent.block_range.0
        && offset <= parent.block_range.1
    {
        let props = collect_pom_props_map(&pom);
        let g = parent
            .group_id
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| "-".to_string());
        let a = parent
            .artifact_id
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| "-".to_string());
        let v = parent
            .version
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| "-".to_string());
        let path_note = locate_parent_pom(active_file, &pom, parent, workspace_roots)
            .into_iter()
            .next()
            .map(|(p, _, _, _)| format!("\n\n目标: `{}`", p.display()))
            .unwrap_or_default();
        return Some(format!("**Maven Parent**\n\n`{g}:{a}:{v}`{path_note}"));
    }

    if let Some(cb) = pom
        .coords
        .iter()
        .find(|c| offset >= c.block_range.0 && offset <= c.block_range.1)
    {
        let props = collect_chain_props(active_file, &pom, workspace_roots);
        let g = cb
            .group_id
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| {
                if cb.kind == "plugin" {
                    "org.apache.maven.plugins".to_string()
                } else {
                    "-".to_string()
                }
            });
        let a = cb
            .artifact_id
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| "-".to_string());
        let v = cb
            .version
            .as_ref()
            .map(|x| expand_pom_props(&x.text, &props))
            .unwrap_or_else(|| "由父 POM / BOM 管理".to_string());
        let kind_label = if cb.kind == "plugin" {
            "Maven Plugin"
        } else {
            "Maven Dependency"
        };
        let path_note = find_pom_by_coords(
            active_file,
            (g != "-").then_some(g.as_str()),
            &a,
            cb.version.as_ref().map(|_| v.as_str()),
            None,
            workspace_roots,
        )
        .into_iter()
        .next()
        .map(|(p, _, _, _)| format!("\n\n目标: `{}`", p.display()))
        .unwrap_or_default();
        return Some(format!("**{kind_label}**\n\n`{g}:{a}:{v}`{path_note}"));
    }

    None
}

pub fn extract_maven_pom_outline(content: &str) -> Vec<FileOutlineItem> {
    let pom = parse_pom(content);
    let mut items = Vec::new();

    if let Some(art) = &pom.artifact_id {
        let sig = pom
            .group_id
            .as_ref()
            .map(|g| format!("{}:{}", g.text, art.text));
        items.push(FileOutlineItem {
            name: art.text.clone(),
            kind: SymbolKind::Module,
            line: art.line,
            col: art.col,
            end_line: art.line,
            parent_name: None,
            signature: sig,
            depth: 0,
        });
    }

    if let Some(parent) = &pom.parent {
        let label = match (&parent.group_id, &parent.artifact_id) {
            (Some(g), Some(a)) => format!("parent: {}:{}", g.text, a.text),
            (_, Some(a)) => format!("parent: {}", a.text),
            _ => "parent".to_string(),
        };
        items.push(FileOutlineItem {
            name: label,
            kind: SymbolKind::Class,
            line: parent.line,
            col: parent.col,
            end_line: parent.line,
            parent_name: pom.artifact_id.as_ref().map(|a| a.text.clone()),
            signature: parent.version.as_ref().map(|v| v.text.clone()),
            depth: 1,
        });
    }

    for m in &pom.modules {
        items.push(FileOutlineItem {
            name: m.name.clone(),
            kind: SymbolKind::Module,
            line: m.line,
            col: m.col,
            end_line: m.line,
            parent_name: Some("modules".to_string()),
            signature: Some(format!("<module>{}</module>", m.name)),
            depth: 1,
        });
    }

    for p in &pom.properties {
        items.push(FileOutlineItem {
            name: p.name.clone(),
            kind: SymbolKind::Property,
            line: p.line,
            col: p.col,
            end_line: p.line,
            parent_name: Some("properties".to_string()),
            signature: Some(p.value.clone()),
            depth: 1,
        });
    }

    for cb in &pom.coords {
        if let Some(art) = &cb.artifact_id {
            let sig = cb
                .group_id
                .as_ref()
                .map(|g| format!("{}:{}", g.text, art.text));
            items.push(FileOutlineItem {
                name: art.text.clone(),
                kind: SymbolKind::Field,
                line: cb.line,
                col: cb.col,
                end_line: cb.line,
                parent_name: Some(if cb.kind == "plugin" {
                    "plugins".to_string()
                } else {
                    "dependencies".to_string()
                }),
                signature: sig,
                depth: 1,
            });
        }
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("arbiter-maven-pom-test-{label}-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_parent_module_dependency_and_parent_property() {
        let root = make_temp_dir("basic");
        let root_pom_path = root.join("pom.xml");
        let root_pom = r#"<project>
    <modelVersion>4.0.0</modelVersion>
    <groupId>com.jianjoe</groupId>
    <artifactId>jianjoe-auth-server</artifactId>
    <version>${revision}${changelist}</version>
    <properties>
        <revision>1.0.0</revision>
        <changelist>-SNAPSHOT</changelist>
    </properties>
    <modules>
        <module>auth-biz-api</module>
        <module>auth-biz</module>
    </modules>
</project>"#;
        fs::write(&root_pom_path, root_pom).unwrap();

        let api_dir = root.join("auth-biz-api");
        fs::create_dir_all(&api_dir).unwrap();
        let api_pom_path = api_dir.join("pom.xml");
        let api_pom = r#"<project>
    <parent>
        <groupId>com.jianjoe</groupId>
        <artifactId>jianjoe-auth-server</artifactId>
        <version>${revision}${changelist}</version>
    </parent>
    <artifactId>auth-biz-api</artifactId>
</project>"#;
        fs::write(&api_pom_path, api_pom).unwrap();

        let biz_dir = root.join("auth-biz");
        fs::create_dir_all(&biz_dir).unwrap();
        let biz_pom_path = biz_dir.join("pom.xml");
        let biz_pom = r#"<project>
    <parent>
        <groupId>com.jianjoe</groupId>
        <artifactId>jianjoe-auth-server</artifactId>
        <version>${revision}${changelist}</version>
    </parent>
    <artifactId>auth-biz</artifactId>
    <dependencies>
        <dependency>
            <groupId>com.jianjoe</groupId>
            <artifactId>auth-biz-api</artifactId>
        </dependency>
    </dependencies>
</project>"#;
        fs::write(&biz_pom_path, biz_pom).unwrap();

        let roots = vec![root.clone()];

        // 1) Click on <artifactId>jianjoe-auth-server</artifactId> inside <parent> -> root pom.xml line 4
        let res_parent = resolve_maven_pom_definition(&biz_pom_path, biz_pom, 4, 25, &roots)
            .expect("parent resolution");
        match res_parent {
            NavResolution::Jump(c) => {
                assert_eq!(c.def.file, root_pom_path);
                assert_eq!(c.def.line, 4);
                assert_eq!(c.def.name, "jianjoe-auth-server");
            }
            other => panic!("expected parent Jump, got {other:?}"),
        }

        // 2) Click on ${revision} on line 5 -> root pom.xml property line 7
        let res_prop = resolve_maven_pom_definition(&biz_pom_path, biz_pom, 5, 22, &roots)
            .expect("property resolution");
        match res_prop {
            NavResolution::Jump(c) => {
                assert_eq!(c.def.file, root_pom_path);
                assert_eq!(c.def.line, 7);
                assert_eq!(c.def.name, "revision");
            }
            other => panic!("expected prop Jump, got {other:?}"),
        }

        // 3) Click on dependency auth-biz-api on line 11 -> auth-biz-api/pom.xml line 7
        let res_dep = resolve_maven_pom_definition(&biz_pom_path, biz_pom, 11, 28, &roots)
            .expect("dep resolution");
        match res_dep {
            NavResolution::Jump(c) => {
                assert_eq!(c.def.file, api_pom_path);
                assert_eq!(c.def.line, 7);
                assert_eq!(c.def.name, "auth-biz-api");
            }
            other => panic!("expected dep Jump, got {other:?}"),
        }

        // 4) Click on <module>auth-biz</module> in root pom -> auth-biz/pom.xml
        let res_mod = resolve_maven_pom_definition(&root_pom_path, root_pom, 12, 20, &roots)
            .expect("module resolution");
        match res_mod {
            NavResolution::Jump(c) => {
                assert_eq!(c.def.file, biz_pom_path);
                assert_eq!(c.def.name, "auth-biz");
            }
            other => panic!("expected module Jump, got {other:?}"),
        }

        // 5) Outline includes artifact, parent, properties, and dependencies
        let outline = extract_maven_pom_outline(biz_pom);
        assert!(outline.iter().any(|o| o.name == "auth-biz"));
        assert!(outline.iter().any(|o| o.name.starts_with("parent:")));
        assert!(outline.iter().any(|o| o.name == "auth-biz-api"));

        let _ = fs::remove_dir_all(&root);
    }
}
