use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arbiter_index::{
    AsyncLspClient, LspLocationHit, MatchConfidence, NavAction, NavCandidate, NavResolution,
    ProjectBaseIndex, RefKind, ReferenceQueryResult, SymbolDef, SymbolKind, SymbolRef,
    WorkspaceIndexView, analyze_cursor_context, hits_to_location_links, hover_maven_pom,
    is_maven_pom, parse_lsp_uri, path_to_uri_string, uri_string_to_path,
};
use gpui_kit::component::input::{DefinitionProvider, HoverProvider, Position, Rope, RopeExt};
use gpui_kit::*;
use lsp_types::{
    Hover, HoverContents, LocationLink, MarkupContent, MarkupKind, Range as LspRange, Uri,
};

use crate::inline_peek::InlinePeekMode;
use crate::state::{
    ArbiterApp, JumpChooserState, OpenFileKind, editor_lang_for_path, nav_action_title,
};

const MAX_LSP_SYNC_TEXT_BYTES: usize = 2 * 1024 * 1024;
const MAX_PENDING_NAV_ENTRIES: usize = 64;
const HOVER_DEBOUNCE_MS: u64 = 150;
const MAX_PREVIEW_SCAN_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub(crate) enum PendingNavShowDoc {
    Usages {
        symbol: String,
        file: PathBuf,
        line_0: u32,
        col_0: u32,
    },
    Chooser {
        title: String,
        action: NavAction,
        origin_file: PathBuf,
        #[allow(dead_code)]
        origin_line: u32,
        #[allow(dead_code)]
        origin_col: u32,
        candidates: Vec<NavCandidate>,
    },
    Notice {
        is_err: bool,
        msg: String,
    },
}

/// 代际隔离的待跳转文档注册表（容量上限 64，克隆读取不销毁，防多悬浮/连点串台）。
pub(crate) struct PendingNavRegistry {
    next_gen: AtomicU64,
    entries: Mutex<HashMap<u64, PendingNavShowDoc>>,
    order: Mutex<VecDeque<u64>>,
}

impl PendingNavRegistry {
    pub(crate) fn new() -> Self {
        Self {
            next_gen: AtomicU64::new(0),
            entries: Mutex::new(HashMap::new()),
            order: Mutex::new(VecDeque::with_capacity(MAX_PENDING_NAV_ENTRIES)),
        }
    }

    pub(crate) fn insert(&self, item: PendingNavShowDoc) -> u64 {
        let gen_id = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let Ok(mut entries) = self.entries.lock() else {
            return gen_id;
        };
        let Ok(mut order) = self.order.lock() else {
            entries.insert(gen_id, item);
            return gen_id;
        };
        entries.insert(gen_id, item);
        order.push_back(gen_id);
        while order.len() > MAX_PENDING_NAV_ENTRIES {
            if let Some(oldest) = order.pop_front() {
                entries.remove(&oldest);
            }
        }
        gen_id
    }

    pub(crate) fn get(&self, gen_id: u64) -> Option<PendingNavShowDoc> {
        self.entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(&gen_id).cloned())
    }
}

fn parse_arbiter_nav_gen(uri: &str) -> Option<u64> {
    let rest = uri.strip_prefix("arbiter://")?;
    let trimmed = rest.trim_start_matches('/');
    let id_part = trimmed.strip_prefix("nav/")?.split(['?', '#']).next()?;
    id_part.trim_matches('/').parse::<u64>().ok()
}

fn extract_line_text(text: &Rope, line_0: usize) -> (usize, String) {
    let line_start = text.line_start_offset(line_0);
    let line_end = text.line_end_offset(line_0);
    let line_text = text.slice(line_start..line_end).to_string();
    (line_start, line_text)
}

fn extract_symbol_hint(line: &str, col_1: u32) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = (col_1.saturating_sub(1) as usize).min(chars.len().saturating_sub(1));
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let center = if is_ident(chars[idx]) {
        idx
    } else if idx > 0 && is_ident(chars[idx - 1]) {
        idx - 1
    } else {
        return None;
    };
    let mut start = center;
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let mut end = center + 1;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    let token: String = chars[start..end].iter().collect();
    (!token.is_empty()).then_some(token)
}

fn pom_token_lsp_range_on_line(
    text: &Rope,
    line_start: usize,
    line_text: &str,
    offset: usize,
) -> LspRange {
    if !line_text.is_empty() && offset >= line_start {
        let local_off = (offset - line_start).min(line_text.len());
        let bytes = line_text.as_bytes();
        let is_val = |b: u8| {
            !matches!(
                b,
                b'<' | b'>' | b'"' | b'\'' | b'\r' | b'\n' | b' ' | b'\t'
            )
        };
        let mut s = local_off;
        while s > 0 && is_val(bytes[s - 1]) {
            s -= 1;
        }
        let mut e = local_off;
        while e < bytes.len() && is_val(bytes[e]) {
            e += 1;
        }
        if s < e && line_text.is_char_boundary(s) && line_text.is_char_boundary(e) {
            return LspRange {
                start: text.offset_to_position(line_start + s),
                end: text.offset_to_position(line_start + e),
            };
        }
    }
    if let Some(r) = text.word_range(offset) {
        return LspRange {
            start: text.offset_to_position(r.start),
            end: text.offset_to_position(r.end),
        };
    }
    let p = text.offset_to_position(offset);
    LspRange { start: p, end: p }
}

fn make_pending_nav_link(
    nav_registry: &PendingNavRegistry,
    item: PendingNavShowDoc,
    origin_selection_range: Option<LspRange>,
) -> Option<LocationLink> {
    let gen_id = nav_registry.insert(item);
    let target_uri = Uri::from_str(&format!("arbiter://nav/{gen_id}")).ok()?;
    let self_range = origin_selection_range.unwrap_or_default();
    Some(LocationLink {
        origin_selection_range,
        target_uri,
        target_range: self_range,
        target_selection_range: self_range,
    })
}

fn format_hover_def_markdown(def: &SymbolDef, reason: Option<String>) -> String {
    let lang = editor_lang_for_path(&def.file);
    let sig_line = def.signature.as_deref().unwrap_or(&def.qualified_name);
    let mut md = format!(
        "```{lang}\n{sig_line}\n```\n**[{}]** `{}`",
        def.kind.badge_label(),
        def.qualified_name
    );
    if let Some(ret) = def.return_or_type.as_deref() {
        md.push_str(&format!("\n\n类型/返回: `{ret}`"));
    }
    let file_name = def
        .file
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    md.push_str(&format!("\n\n位置: `{file_name}:{}`", def.line));
    if let Some(r) = reason {
        md.push_str(&format!(" · {r}"));
    }
    md
}

fn filter_non_self_lsp_hits(
    hits: Vec<LspLocationHit>,
    cur_file: &Path,
    line_1: u32,
) -> Vec<LspLocationHit> {
    hits.into_iter()
        .filter(|h| !(h.target.file_path() == Some(cur_file) && h.line == line_1))
        .collect()
}

fn lsp_hit_to_nav_candidate(h: LspLocationHit) -> NavCandidate {
    let is_virtual = h.target.is_virtual();
    let display_name = h.target.display_name();
    let file = if is_virtual {
        PathBuf::from(&h.raw_uri)
    } else {
        h.path.clone()
    };
    let qualified_name = if is_virtual {
        format!("{display_name}:{}", h.line)
    } else {
        format!("{}:{}", h.path.display(), h.line)
    };
    NavCandidate {
        def: SymbolDef {
            name: display_name,
            qualified_name,
            kind: SymbolKind::Function,
            file,
            line: h.line,
            col: h.col,
            end_line: h.end_line,
            parent_name: None,
            package_ns: None,
            signature: Some(if is_virtual {
                h.raw_uri
            } else {
                "LSP 精确目标".to_string()
            }),
            return_or_type: None,
            repo_id: "LSP".to_string(),
        },
        confidence: MatchConfidence::Exact,
        score: 100,
        reason: "LSP".to_string(),
    }
}

fn read_single_line_from_file(path: &Path, target_line_1: u32) -> Option<String> {
    if target_line_1 == 0 {
        return None;
    }
    let file = File::open(path).ok()?;
    if file
        .metadata()
        .is_ok_and(|m| m.len() > MAX_PREVIEW_SCAN_FILE_BYTES)
    {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    for idx in 1..=target_line_1 {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            return None;
        }
        if idx == target_line_1 {
            return String::from_utf8(buf)
                .ok()
                .map(|s| s.trim_end_matches(['\r', '\n']).to_string());
        }
    }
    None
}

fn find_symbol_col_1(line_text: &str, sym: &str) -> Option<u32> {
    if sym.is_empty() {
        return None;
    }
    let mut search_from = 0usize;
    while let Some(rel) = line_text[search_from..].find(sym) {
        let start = search_from + rel;
        let end = start + sym.len();
        let left_ok = start == 0
            || line_text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let right_ok = end == line_text.len()
            || line_text[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if left_ok && right_ok {
            return Some(line_text[..start].chars().count() as u32 + 1);
        }
        search_from = start + sym.chars().next().map_or(1, char::len_utf8);
    }
    line_text
        .find(sym)
        .map(|idx| line_text[..idx].chars().count() as u32 + 1)
}

fn resolve_col_1_for_line(
    line_text: &str,
    sym: &str,
    cursor_pos_on_line: Option<u32>,
) -> u32 {
    if let Some(col_0) = cursor_pos_on_line
        && let Some((_, ch)) = line_text.char_indices().nth(col_0 as usize)
        && (ch.is_alphanumeric() || ch == '_' || sym.contains(ch))
    {
        return col_0 + 1;
    }
    find_symbol_col_1(line_text, sym).unwrap_or(1)
}

fn build_lsp_reference_result(
    sym: &str,
    target_def: Option<SymbolDef>,
    hits: Vec<LspLocationHit>,
    active_override: Option<&(PathBuf, String)>,
) -> ReferenceQueryResult {
    let mut needed_lines_by_file: HashMap<PathBuf, HashSet<u32>> = HashMap::new();
    let mut unique_sources: HashSet<String> = HashSet::new();

    for h in &hits {
        unique_sources.insert(h.raw_uri.clone());
        if let Some(local_path) = h.target.file_path() {
            let matches_override = active_override
                .is_some_and(|(ov_path, _)| ov_path.as_path() == local_path);
            if !matches_override {
                needed_lines_by_file
                    .entry(local_path.to_path_buf())
                    .or_default()
                    .insert(h.line);
            }
        }
    }

    let mut line_cache: HashMap<(PathBuf, u32), String> = HashMap::new();
    for (path, lines) in needed_lines_by_file {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        if file
            .metadata()
            .is_ok_and(|m| m.len() > MAX_PREVIEW_SCAN_FILE_BYTES)
        {
            continue;
        }
        let max_line = lines.iter().copied().max().unwrap_or(0);
        if max_line == 0 {
            continue;
        }
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        for idx in 1..=max_line {
            buf.clear();
            let Ok(n) = reader.read_until(b'\n', &mut buf) else {
                break;
            };
            if n == 0 {
                break;
            }
            if lines.contains(&idx)
                && let Ok(text) = std::str::from_utf8(&buf)
            {
                let trimmed = text.trim().to_string();
                line_cache.insert((path.clone(), idx), trimmed);
            }
        }
    }

    let override_lines: Option<(&Path, Vec<&str>)> = active_override
        .map(|(p, txt)| (p.as_path(), txt.lines().collect::<Vec<_>>()));

    let references: Vec<SymbolRef> = hits
        .into_iter()
        .map(|h| {
            let is_virtual = h.target.is_virtual();
            let file = if is_virtual {
                PathBuf::from(&h.raw_uri)
            } else {
                h.path.clone()
            };
            let line_preview = if let Some(local_path) = h.target.file_path() {
                if let Some((ov_path, ov_lines)) = override_lines.as_ref()
                    && *ov_path == local_path
                {
                    ov_lines
                        .get(h.line.saturating_sub(1) as usize)
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|| sym.to_string())
                } else {
                    line_cache
                        .get(&(local_path.to_path_buf(), h.line))
                        .cloned()
                        .unwrap_or_else(|| h.target.display_name())
                }
            } else {
                format!("{} :{}", h.target.display_name(), h.line)
            };
            SymbolRef {
                name: sym.to_string(),
                ref_kind: RefKind::Usage,
                file,
                line: h.line,
                col: h.col,
                enclosing_symbol: None,
                line_preview,
                repo_id: "LSP".to_string(),
                confidence: MatchConfidence::Exact,
            }
        })
        .collect();

    let definitions: Vec<SymbolDef> = target_def.iter().cloned().collect();
    let scoped_definitions_count = definitions.len();
    ReferenceQueryResult {
        symbol: sym.to_string(),
        target_qualified_name: target_def.map(|t| t.qualified_name),
        total_files_scanned: unique_sources.len(),
        scoped_definitions_count,
        definitions,
        references,
    }
}

pub(crate) struct ArbiterDefinitionProvider {
    pub(crate) app: WeakEntity<ArbiterApp>,
    pub(crate) nav_registry: Arc<PendingNavRegistry>,
}

impl DefinitionProvider for ArbiterDefinitionProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<LocationLink>>> {
        let Some(app_entity) = self.app.upgrade() else {
            return Task::ready(Ok(Vec::new()));
        };

        let (
            cur_file,
            is_virtual,
            pid_opt,
            wid_opt,
            base_opt,
            overlay_opt,
            lsp,
            all_roots,
            extra_roots,
        ) = app_entity.read_with(cx, |app, _| {
            let pid = app.active_project_id;
            let wid = app.active_workspace_id;
            (
                app.current_file.clone(),
                app.current_virtual_uri.is_some(),
                pid,
                wid,
                pid.and_then(|p| app.base_indexes.get(&p).cloned()),
                wid.and_then(|w| app.overlay_indexes.get(&w).cloned()),
                app.lsp.clone(),
                app.all_workspace_roots_for_lsp(),
                app.writable_workspace_roots()
                    .into_iter()
                    .map(|(_, p)| p)
                    .collect::<Vec<_>>(),
            )
        });

        let clamped_offset = offset.min(text.len());
        let within_2mb = text.len() <= MAX_LSP_SYNC_TEXT_BYTES;
        let is_pom = !is_virtual && cur_file.as_deref().is_some_and(is_maven_pom);
        let cur_pos = text.offset_to_position(clamped_offset);
        let (line_start, line_text) = extract_line_text(text, cur_pos.line as usize);

        let (origin_selection_range, line_1, col_1) = if is_pom {
            let sel = pom_token_lsp_range_on_line(text, line_start, &line_text, clamped_offset);
            (Some(sel), cur_pos.line + 1, cur_pos.character + 1)
        } else {
            let Some(range) = text.word_range(clamped_offset) else {
                return Task::ready(Ok(Vec::new()));
            };
            let symbol = text.slice(range.clone()).to_string();
            if symbol.trim().is_empty() {
                return Task::ready(Ok(Vec::new()));
            }
            let origin_pos = text.offset_to_position(range.start);
            let origin_end = text.offset_to_position(range.end);
            (
                Some(LspRange {
                    start: origin_pos,
                    end: origin_end,
                }),
                origin_pos.line + 1,
                origin_pos.character + 1,
            )
        };

        let rope_clone = text.clone();
        let nav_registry = self.nav_registry.clone();
        let app_weak = self.app.clone();
        let has_index_ready = base_opt.is_some() || overlay_opt.is_some();

        cx.spawn(async move |cx| {
            let ready_client = if !is_virtual {
                cur_file
                    .as_deref()
                    .and_then(|cf| lsp.ready_client_for_file(cf, &all_roots))
            } else {
                None
            };

            if let (Some(cf), Some(client)) = (cur_file.as_ref(), ready_client) {
                let lsp_res = cx
                    .background_executor()
                    .spawn({
                        let cf = cf.clone();
                        let line_text = line_text.clone();
                        async move { client.definition(&cf, line_1, col_1, Some(&line_text)).await }
                    })
                    .await;
                if let Ok(hits) = lsp_res {
                    let filtered = filter_non_self_lsp_hits(hits, cf, line_1);
                    if !filtered.is_empty() {
                        let mut links = hits_to_location_links(&filtered);
                        for l in &mut links {
                            l.origin_selection_range = origin_selection_range;
                        }
                        if !links.is_empty() {
                            return Ok(links);
                        }
                    }
                }
            }

            if is_virtual {
                return Ok(Vec::new());
            }
            let Some(cf) = cur_file else {
                return Ok(Vec::new());
            };

            if !has_index_ready && !is_pom {
                if pid_opt.is_some() && wid_opt.is_some() {
                    let _ = app_weak.update(cx, |app, cx| {
                        app.ensure_active_index_loaded(cx);
                    });
                }
                let mut links = Vec::new();
                if let Some(link) = make_pending_nav_link(
                    &nav_registry,
                    PendingNavShowDoc::Notice {
                        is_err: false,
                        msg: "正在后台构建代码索引，请稍候...".to_string(),
                    },
                    origin_selection_range,
                ) {
                    links.push(link);
                }
                return Ok(links);
            }

            let links = cx
                .background_executor()
                .spawn(async move {
                    let content = if within_2mb {
                        rope_clone.to_string()
                    } else {
                        String::new()
                    };
                    let empty_base;
                    let base_idx = match base_opt.as_ref() {
                        Some(b) => b.as_ref(),
                        None => {
                            empty_base = ProjectBaseIndex::default();
                            &empty_base
                        }
                    };
                    let view = WorkspaceIndexView {
                        base: base_idx,
                        overlay: overlay_opt.as_deref(),
                    };
                    let file_defs = view.defs_in_file(&cf);
                    let nav_ctx =
                        analyze_cursor_context(&cf, &content, line_1, col_1, &file_defs);
                    let res = view.resolve_definition_at(
                        &cf,
                        Some(&content),
                        line_1,
                        col_1,
                        &nav_ctx,
                        &extra_roots,
                    );

                    let mut links = Vec::new();
                    match res {
                        NavResolution::Jump(cand) => {
                            let uri_str = path_to_uri_string(&cand.def.file);
                            if let Ok(target_uri) = Uri::from_str(&uri_str) {
                                let ln0 = cand.def.line.saturating_sub(1);
                                let col0 = cand.def.col.saturating_sub(1);
                                let target_range = LspRange {
                                    start: Position::new(ln0, col0),
                                    end: Position::new(
                                        cand.def.end_line.saturating_sub(1).max(ln0),
                                        col0 + cand.def.name.len() as u32,
                                    ),
                                };
                                links.push(LocationLink {
                                    origin_selection_range,
                                    target_uri,
                                    target_range,
                                    target_selection_range: target_range,
                                });
                            }
                        }
                        NavResolution::Choose(candidates) => {
                            if let Some(link) = make_pending_nav_link(
                                &nav_registry,
                                PendingNavShowDoc::Chooser {
                                    title: "选择跳转目标".to_string(),
                                    action: NavAction::Definition,
                                    origin_file: cf,
                                    origin_line: line_1,
                                    origin_col: col_1,
                                    candidates,
                                },
                                origin_selection_range,
                            ) {
                                links.push(link);
                            }
                        }
                        NavResolution::TriggerUsages { symbol, line, col } => {
                            if let Some(link) = make_pending_nav_link(
                                &nav_registry,
                                PendingNavShowDoc::Usages {
                                    symbol,
                                    file: cf,
                                    line_0: line.saturating_sub(1),
                                    col_0: col.saturating_sub(1),
                                },
                                origin_selection_range,
                            ) {
                                links.push(link);
                            }
                        }
                        NavResolution::NotFound { reason } => {
                            if let Some(link) = make_pending_nav_link(
                                &nav_registry,
                                PendingNavShowDoc::Notice {
                                    is_err: false,
                                    msg: reason,
                                },
                                origin_selection_range,
                            ) {
                                links.push(link);
                            }
                        }
                    }
                    links
                })
                .await;

            if has_index_ready {
                let _ = app_weak.update(cx, |app, _| {
                    app.touch_light_index();
                });
            }
            Ok(links)
        })
    }
}

pub(crate) struct ArbiterHoverProvider {
    pub(crate) app: WeakEntity<ArbiterApp>,
    pub(crate) hover_gen: Arc<AtomicU64>,
}

impl HoverProvider for ArbiterHoverProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<Hover>>> {
        if text.len() > MAX_LSP_SYNC_TEXT_BYTES {
            return Task::ready(Ok(None));
        }
        let Some(app_entity) = self.app.upgrade() else {
            return Task::ready(Ok(None));
        };

        let (
            cur_file,
            is_virtual,
            pid_opt,
            wid_opt,
            base_opt,
            overlay_opt,
            lsp,
            all_roots,
            extra_roots,
        ) = app_entity.read_with(cx, |app, _| {
            let pid = app.active_project_id;
            let wid = app.active_workspace_id;
            (
                app.current_file.clone(),
                app.current_virtual_uri.is_some(),
                pid,
                wid,
                pid.and_then(|p| app.base_indexes.get(&p).cloned()),
                wid.and_then(|w| app.overlay_indexes.get(&w).cloned()),
                app.lsp.clone(),
                app.all_workspace_roots_for_lsp(),
                app.writable_workspace_roots()
                    .into_iter()
                    .map(|(_, p)| p)
                    .collect::<Vec<_>>(),
            )
        });

        let clamped_offset = offset.min(text.len());
        let is_pom = !is_virtual && cur_file.as_deref().is_some_and(is_maven_pom);
        let cur_pos = text.offset_to_position(clamped_offset);
        let (line_start, line_text) = extract_line_text(text, cur_pos.line as usize);

        let (hover_range, line_1, col_1) = if is_pom {
            let sel = pom_token_lsp_range_on_line(text, line_start, &line_text, clamped_offset);
            (Some(sel), cur_pos.line + 1, cur_pos.character + 1)
        } else {
            let Some(range) = text.word_range(clamped_offset) else {
                return Task::ready(Ok(None));
            };
            let symbol = text.slice(range.clone()).to_string();
            if symbol.trim().is_empty() {
                return Task::ready(Ok(None));
            }
            let origin_pos = text.offset_to_position(range.start);
            let origin_end = text.offset_to_position(range.end);
            (
                Some(LspRange {
                    start: origin_pos,
                    end: origin_end,
                }),
                origin_pos.line + 1,
                origin_pos.character + 1,
            )
        };

        let my_gen = self.hover_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let hover_gen = self.hover_gen.clone();
        let rope_clone = text.clone();
        let app_weak = self.app.clone();
        let has_index_ready = base_opt.is_some() || overlay_opt.is_some();

        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(HOVER_DEBOUNCE_MS))
                .await;
            if hover_gen.load(Ordering::SeqCst) != my_gen {
                return Ok(None);
            }

            let ready_client = if !is_virtual {
                cur_file
                    .as_deref()
                    .and_then(|cf| lsp.ready_client_for_file(cf, &all_roots))
            } else {
                None
            };

            if let (Some(cf), Some(client)) = (cur_file.as_ref(), ready_client) {
                let lsp_res = cx
                    .background_executor()
                    .spawn({
                        let cf = cf.clone();
                        let line_text = line_text.clone();
                        async move { client.hover(&cf, line_1, col_1, Some(&line_text)).await }
                    })
                    .await;
                if hover_gen.load(Ordering::SeqCst) != my_gen {
                    return Ok(None);
                }
                if let Ok(Some(lsp_md)) = lsp_res {
                    let trimmed = lsp_md.trim();
                    if !trimmed.is_empty() {
                        return Ok(Some(Hover {
                            contents: HoverContents::Markup(MarkupContent {
                                kind: MarkupKind::Markdown,
                                value: trimmed.to_string(),
                            }),
                            range: hover_range,
                        }));
                    }
                }
            }

            if !is_pom
                && !is_virtual
                && cur_file.is_some()
                && pid_opt.is_some()
                && wid_opt.is_some()
                && !has_index_ready
            {
                let _ = app_weak.update(cx, |app, cx| {
                    app.ensure_active_index_loaded(cx);
                });
                return Ok(None);
            }

            let (md_opt, used_light_index) = cx
                .background_executor()
                .spawn(async move {
                    if is_virtual {
                        return (None, false);
                    }
                    let Some(cf) = cur_file.as_ref() else {
                        return (None, false);
                    };
                    let content = rope_clone.to_string();
                    let mut md_parts: Vec<String> = Vec::new();
                    let mut used_idx = false;

                    if is_pom {
                        let mut roots = extra_roots.clone();
                        if let Some(base_idx) = base_opt.as_ref() {
                            used_idx = true;
                            let view = WorkspaceIndexView {
                                base: base_idx,
                                overlay: overlay_opt.as_deref(),
                            };
                            for r in view.workspace_roots() {
                                if !roots.contains(&r) {
                                    roots.push(r);
                                }
                            }
                        }
                        if let Some(pom_md) = hover_maven_pom(cf, &content, line_1, col_1, &roots)
                        {
                            md_parts.push(pom_md);
                        }
                    }

                    if md_parts.is_empty() && has_index_ready {
                        used_idx = true;
                        let empty_base;
                        let base_idx = match base_opt.as_ref() {
                            Some(b) => b.as_ref(),
                            None => {
                                empty_base = ProjectBaseIndex::default();
                                &empty_base
                            }
                        };
                        let view = WorkspaceIndexView {
                            base: base_idx,
                            overlay: overlay_opt.as_deref(),
                        };
                        let file_defs = view.defs_in_file(cf);
                        let nav_ctx =
                            analyze_cursor_context(cf, &content, line_1, col_1, &file_defs);
                        let cand_def = match view.resolve_definition_at(
                            cf,
                            Some(&content),
                            line_1,
                            col_1,
                            &nav_ctx,
                            &extra_roots,
                        ) {
                            NavResolution::Jump(c) => Some((c.def, Some(c.reason))),
                            NavResolution::Choose(mut cs) if !cs.is_empty() => {
                                let c = cs.remove(0);
                                Some((c.def, Some(c.reason)))
                            }
                            _ => nav_ctx
                                .at_declaration_def
                                .clone()
                                .map(|d| (d, Some("当前声明".to_string()))),
                        };
                        if let Some((def, reason)) = cand_def {
                            md_parts.push(format_hover_def_markdown(&def, reason));
                        }
                    }

                    if md_parts.is_empty() {
                        (None, used_idx)
                    } else {
                        (Some(md_parts.join("\n\n---\n\n")), used_idx)
                    }
                })
                .await;

            if hover_gen.load(Ordering::SeqCst) != my_gen {
                return Ok(None);
            }

            if used_light_index && md_opt.is_some() {
                let _ = app_weak.update(cx, |app, _| {
                    app.touch_light_index();
                });
            }

            Ok(md_opt.map(|value| Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value,
                }),
                range: hover_range,
            }))
        })
    }
}

/// 注册 Editor Cmd+Click 定义查询、Hover 防抖与 `arbiter://` / `jdt://` / `jar://` / `file://` 跳转回调。
pub(crate) fn install_editor_providers(
    app: &ArbiterApp,
    _window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) {
    let app_weak = cx.weak_entity();
    let app_weak_show = cx.weak_entity();
    let nav_registry = Arc::new(PendingNavRegistry::new());
    let hover_gen = Arc::new(AtomicU64::new(0));

    let provider = Rc::new(ArbiterDefinitionProvider {
        app: app_weak.clone(),
        nav_registry: nav_registry.clone(),
    });
    let hover_provider = Rc::new(ArbiterHoverProvider {
        app: app_weak,
        hover_gen,
    });

    app.code_editor.update(cx, |editor, _| {
        editor.lsp_mut().definition_provider = Some(provider);
        editor.lsp_mut().hover_provider = Some(hover_provider);
        editor.lsp_mut().show_document = Some(Rc::new(move |params, window, cx| {
            let scheme = params.uri.scheme().map(|s| s.as_str()).unwrap_or("");
            if scheme == "arbiter" {
                let pending = parse_arbiter_nav_gen(params.uri.as_str())
                    .and_then(|gen_id| nav_registry.get(gen_id));
                let app_weak_defer = app_weak_show.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(app_entity) = app_weak_defer.upgrade()
                        && let Some(item) = pending
                    {
                        app_entity.update(cx, |app, cx| match item {
                            PendingNavShowDoc::Usages {
                                symbol,
                                file,
                                line_0,
                                col_0,
                            } => {
                                app.code_editor.update(cx, |editor, cx| {
                                    let pos = Position::new(line_0, col_0);
                                    editor.unfold_at(pos, cx);
                                    editor.set_cursor_position(pos, window, cx);
                                    editor.refresh(cx);
                                });
                                app.show_usages_for_symbol(
                                    &symbol,
                                    Some((file.as_path(), line_0 as usize + 1)),
                                    cx,
                                );
                            }
                            PendingNavShowDoc::Chooser {
                                title,
                                action,
                                origin_file,
                                origin_line: _,
                                origin_col: _,
                                candidates,
                            } => {
                                app.jump_chooser = Some(JumpChooserState {
                                    title,
                                    action,
                                    origin_file,
                                    candidates,
                                    selected_idx: 0,
                                });
                                cx.notify();
                            }
                            PendingNavShowDoc::Notice { is_err, msg } => {
                                app.set_notice(is_err, msg, cx);
                            }
                        });
                    }
                });
                return true;
            }

            if scheme == "jdt" || scheme == "jar" {
                let Some(target) = parse_lsp_uri(params.uri.as_str()) else {
                    return false;
                };
                let (line_0, col_0) = params
                    .selection
                    .map(|r| (r.start.line, r.start.character))
                    .unwrap_or((0, 0));
                let app_weak_defer = app_weak_show.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(app_entity) = app_weak_defer.upgrade() {
                        app_entity.update(cx, |app, cx| {
                            app.jump_chooser = None;
                            app.record_live_nav_entry(cx);
                            app.open_virtual_uri_at(target, line_0, col_0, true, window, cx);
                        });
                    }
                });
                return true;
            }

            if scheme != "file" {
                return false;
            }
            let Some(target_path) = uri_string_to_path(params.uri.as_str()) else {
                return false;
            };
            let (line, col) = params
                .selection
                .map(|r| (r.start.line, r.start.character))
                .unwrap_or((0, 0));
            let app_weak_defer = app_weak_show.clone();
            window.defer(cx, move |window, cx| {
                if let Some(app_entity) = app_weak_defer.upgrade() {
                    app_entity.update(cx, |app, cx| {
                        app.jump_chooser = None;
                        app.record_live_nav_entry(cx);
                        let readonly = app.is_path_readonly_in_active_ws(&target_path);
                        app.open_file_at(&target_path, line, col, readonly, true, window, cx);
                    });
                }
            });
            true
        }));
    });
}

async fn query_lsp_navigation(
    client: Arc<AsyncLspClient>,
    action: NavAction,
    cur_file: &Path,
    line_1: u32,
    col_1: u32,
    line_text: &str,
) -> Vec<LspLocationHit> {
    let raw_hits = match action {
        NavAction::Definition => client
            .definition(cur_file, line_1, col_1, Some(line_text))
            .await
            .unwrap_or_default(),
        NavAction::Implementation => client
            .implementation(cur_file, line_1, col_1, Some(line_text))
            .await
            .unwrap_or_default(),
        NavAction::TypeDefinition => client
            .type_definition(cur_file, line_1, col_1, Some(line_text))
            .await
            .unwrap_or_default(),
        NavAction::Usages => {
            let hits = client
                .references(cur_file, line_1, col_1, Some(line_text), false)
                .await
                .unwrap_or_default();
            return hits
                .into_iter()
                .filter(|h| {
                    !(h.target.file_path() == Some(cur_file) && h.line == line_1 && h.col == col_1)
                })
                .collect();
        }
        NavAction::Super => {
            let type_hits = client
                .type_definition(cur_file, line_1, col_1, Some(line_text))
                .await
                .unwrap_or_default();
            let filtered_type = filter_non_self_lsp_hits(type_hits, cur_file, line_1);
            if !filtered_type.is_empty() {
                return filtered_type;
            }
            let impl_hits = client
                .implementation(cur_file, line_1, col_1, Some(line_text))
                .await
                .unwrap_or_default();
            return filter_non_self_lsp_hits(impl_hits, cur_file, line_1);
        }
    };
    filter_non_self_lsp_hits(raw_hits, cur_file, line_1)
}

impl ArbiterApp {
    /// 统一查找符号引用与实现（Ready LSP 优先查 `textDocument/references`，否则零等待降级本地轻索引）
    pub fn show_usages_for_symbol(
        &mut self,
        symbol: &str,
        origin: Option<(&Path, usize)>,
        cx: &mut Context<Self>,
    ) {
        let sym = symbol.trim().to_string();
        if sym.is_empty() {
            return;
        }
        let (Some(pid), Some(wid)) = (self.active_project_id, self.active_workspace_id) else {
            return;
        };

        let origin_file = origin
            .map(|(p, _)| p.to_path_buf())
            .or_else(|| self.current_file.clone());
        let origin_line_1 = origin.map(|(_, l)| l.max(1) as u32);
        let roots = self.all_workspace_roots_for_lsp();
        let ready_client = if let Some((origin_path, _)) = origin {
            if self.current_virtual_uri.is_some()
                && self.current_file.as_deref() == Some(origin_path)
            {
                None
            } else {
                self.lsp.ready_client_for_file(origin_path, &roots)
            }
        } else {
            None
        };

        let has_index_ready = self.has_any_index_ready(pid, wid);
        if ready_client.is_none() && !has_index_ready {
            self.ensure_active_index_loaded(cx);
            self.set_notice(false, "正在后台构建代码索引，请稍候重试...", cx);
            return;
        }

        let is_local_text =
            self.current_file_kind == OpenFileKind::Text && self.current_virtual_uri.is_none();
        let (active_rope_override, cursor_col_on_origin_line, origin_line_text) = if is_local_text
        {
            let editor = self.code_editor.read(cx);
            let rope = editor.text();
            let override_rope = self
                .current_file
                .clone()
                .filter(|_| rope.len() <= MAX_LSP_SYNC_TEXT_BYTES)
                .map(|p| (p, rope.clone()));
            let cp = editor.cursor_position();
            let is_same_origin = matches!(
                (self.current_file.as_deref(), origin_file.as_deref(), origin_line_1),
                (Some(cf), Some(of), Some(l1)) if cf == of && cp.line + 1 == l1
            );
            let col_on_line = is_same_origin.then_some(cp.character);
            let line_text = match (
                self.current_file.as_deref(),
                origin_file.as_deref(),
                origin_line_1,
            ) {
                (Some(cf), Some(of), Some(l1)) if cf == of => {
                    let line_0 = l1.saturating_sub(1) as usize;
                    let (_, txt) = extract_line_text(rope, line_0);
                    Some(txt)
                }
                _ => None,
            };
            (override_rope, col_on_line, line_text)
        } else {
            (None, None, None)
        };

        let base_idx = self.base_indexes.get(&pid).cloned();
        let overlay_idx = self.overlay_indexes.get(&wid).cloned();

        self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
        let seq = self.nav_request_seq;
        self.usages_loading = true;
        cx.notify();

        enum UsagesOutcome {
            Result {
                res: ReferenceQueryResult,
                used_light_index: bool,
            },
            NeedIndexLoad,
        }

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let active_override: Option<(PathBuf, String)> = active_rope_override
                        .map(|(p, rope)| (p, rope.to_string()));

                    let target_def: Option<SymbolDef> = if has_index_ready {
                        let empty_base;
                        let base_ref = match base_idx.as_ref() {
                            Some(b) => b.as_ref(),
                            None => {
                                empty_base = ProjectBaseIndex::default();
                                &empty_base
                            }
                        };
                        let view = WorkspaceIndexView {
                            base: base_ref,
                            overlay: overlay_idx.as_deref(),
                        };
                        if let (Some(cf), Some(line_1)) = (origin_file.as_ref(), origin_line_1) {
                            view.defs_in_file(cf)
                                .into_iter()
                                .find(|d| d.name == sym && d.line.abs_diff(line_1) <= 1)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    if let (Some(client), Some(of), Some(line_1)) =
                        (ready_client, origin_file.as_ref(), origin_line_1)
                    {
                        let line_text = origin_line_text
                            .or_else(|| read_single_line_from_file(of, line_1));
                        let col_1 = line_text
                            .as_deref()
                            .map(|lt| resolve_col_1_for_line(lt, &sym, cursor_col_on_origin_line))
                            .unwrap_or_else(|| cursor_col_on_origin_line.map_or(1, |c| c + 1));

                        if let Ok(hits) = client
                            .references(of, line_1, col_1, line_text.as_deref(), false)
                            .await
                            && !hits.is_empty()
                        {
                            let res = build_lsp_reference_result(
                                &sym,
                                target_def,
                                hits,
                                active_override.as_ref(),
                            );
                            return UsagesOutcome::Result {
                                res,
                                used_light_index: false,
                            };
                        }
                    }

                    if !has_index_ready {
                        return UsagesOutcome::NeedIndexLoad;
                    }

                    let empty_base;
                    let base_ref = match base_idx.as_ref() {
                        Some(b) => b.as_ref(),
                        None => {
                            empty_base = ProjectBaseIndex::default();
                            &empty_base
                        }
                    };
                    let view = WorkspaceIndexView {
                        base: base_ref,
                        overlay: overlay_idx.as_deref(),
                    };
                    let active_ref = active_override
                        .as_ref()
                        .map(|(p, txt)| (p.as_path(), txt.as_str()));
                    let res =
                        view.find_references_with_target(&sym, target_def.as_ref(), active_ref);
                    UsagesOutcome::Result {
                        res,
                        used_light_index: true,
                    }
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.nav_request_seq != seq {
                    return;
                }
                app.usages_loading = false;
                match outcome {
                    UsagesOutcome::NeedIndexLoad => {
                        app.ensure_active_index_loaded(cx);
                        app.set_notice(false, "正在后台构建代码索引，请稍候重试...", cx);
                    }
                    UsagesOutcome::Result {
                        res,
                        used_light_index,
                    } => {
                        if used_light_index {
                            app.touch_light_index();
                        }
                        if res.definitions.is_empty() && res.references.is_empty() {
                            app.close_inline_peek(cx);
                            if app.indexing_projects.contains(&pid) {
                                app.set_notice(
                                    false,
                                    format!("未找到 `{}` 的其他引用（索引扫描中...）", res.symbol),
                                    cx,
                                );
                            } else {
                                app.set_notice(
                                    false,
                                    format!("未找到 `{}` 的其他引用或实现", res.symbol),
                                    cx,
                                );
                            }
                        } else {
                            app.open_inline_peek_from_ref_result(res, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    pub fn trigger_code_navigation(
        &mut self,
        action: NavAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current_file_kind != OpenFileKind::Text || self.current_virtual_uri.is_some() {
            return;
        }
        let Some(cur_file) = self.current_file.clone() else {
            return;
        };
        let (Some(pid), Some(wid)) = (self.active_project_id, self.active_workspace_id) else {
            return;
        };

        let (pos, rope_clone, text_len, line_text) = self.code_editor.read_with(cx, |editor, _| {
            let pos = editor.cursor_position();
            let rope = editor.text();
            let line_0 = pos.line as usize;
            let (_, line_text) = extract_line_text(rope, line_0);
            (pos, rope.clone(), rope.len(), line_text)
        });
        let line_1 = pos.line + 1;
        let col_1 = pos.character + 1;
        let is_pom = is_maven_pom(&cur_file);
        let within_2mb = text_len <= MAX_LSP_SYNC_TEXT_BYTES;

        let roots = self.all_workspace_roots_for_lsp();
        let ready_client = self.lsp.ready_client_for_file(&cur_file, &roots);
        let has_index_ready = self.has_any_index_ready(pid, wid);

        if ready_client.is_none()
            && !has_index_ready
            && !(is_pom && matches!(action, NavAction::Definition | NavAction::Super))
        {
            self.ensure_active_index_loaded(cx);
            self.set_notice(false, "正在后台构建代码索引，请稍候...", cx);
            return;
        }

        let extra_roots: Vec<PathBuf> = self
            .writable_workspace_roots()
            .into_iter()
            .map(|(_, p)| p)
            .collect();
        let base_idx = self.base_indexes.get(&pid).cloned();
        let overlay_idx = self.overlay_indexes.get(&wid).cloned();
        self.nav_request_seq = self.nav_request_seq.wrapping_add(1);
        let seq = self.nav_request_seq;
        let window_handle = window.window_handle();
        let nav_symbol_hint = extract_symbol_hint(&line_text, col_1)
            .unwrap_or_else(|| nav_action_title(action).to_string());

        cx.spawn(async move |this, cx| {
            enum NavOutcome {
                LspJump(Vec<LspLocationHit>),
                Ast(NavResolution),
                NeedIndexLoad,
            }

            let outcome = cx
                .background_executor()
                .spawn(async move {
                    if let Some(client) = ready_client {
                        let hits = query_lsp_navigation(
                            client,
                            action,
                            &cur_file,
                            line_1,
                            col_1,
                            &line_text,
                        )
                        .await;
                        if !hits.is_empty() {
                            return NavOutcome::LspJump(hits);
                        }
                    }

                    if !has_index_ready
                        && !(is_pom && matches!(action, NavAction::Definition | NavAction::Super))
                    {
                        return NavOutcome::NeedIndexLoad;
                    }

                    let content = if within_2mb {
                        rope_clone.to_string()
                    } else {
                        String::new()
                    };
                    let empty_base;
                    let base_ref = match base_idx.as_ref() {
                        Some(b) => b.as_ref(),
                        None => {
                            empty_base = ProjectBaseIndex::default();
                            &empty_base
                        }
                    };
                    let view = WorkspaceIndexView {
                        base: base_ref,
                        overlay: overlay_idx.as_deref(),
                    };
                    let file_defs = view.defs_in_file(&cur_file);
                    let nav_ctx =
                        analyze_cursor_context(&cur_file, &content, line_1, col_1, &file_defs);
                    let res = match action {
                        NavAction::Definition => view.resolve_definition_at(
                            &cur_file,
                            Some(&content),
                            line_1,
                            col_1,
                            &nav_ctx,
                            &extra_roots,
                        ),
                        NavAction::Implementation => {
                            view.resolve_implementations(&cur_file, &nav_ctx)
                        }
                        NavAction::Super => view.resolve_super_definitions_at(
                            &cur_file,
                            Some(&content),
                            &nav_ctx,
                            &extra_roots,
                        ),
                        NavAction::TypeDefinition => {
                            view.resolve_type_definition(&cur_file, &nav_ctx)
                        }
                        NavAction::Usages => {
                            if nav_ctx.token.trim().is_empty() {
                                NavResolution::NotFound {
                                    reason: "当前位置未选中有效符号".to_string(),
                                }
                            } else {
                                NavResolution::TriggerUsages {
                                    symbol: nav_ctx.token,
                                    line: line_1,
                                    col: col_1,
                                }
                            }
                        }
                    };
                    NavOutcome::Ast(res)
                })
                .await;

            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |app, cx| {
                    if app.nav_request_seq != seq {
                        return;
                    }
                    match outcome {
                        NavOutcome::LspJump(hits) => {
                            if hits.len() == 1 {
                                let h = &hits[0];
                                app.record_live_nav_entry(cx);
                                app.jump_chooser = None;
                                if h.target.is_virtual() {
                                    app.open_virtual_uri_at(
                                        h.target.clone(),
                                        h.line.saturating_sub(1),
                                        h.col.saturating_sub(1),
                                        true,
                                        window,
                                        cx,
                                    );
                                } else {
                                    app.jump_to_file_location(
                                        &h.path,
                                        h.line.saturating_sub(1),
                                        h.col.saturating_sub(1),
                                        window,
                                        cx,
                                    );
                                }
                            } else if let Some(mode) = match action {
                                NavAction::Definition => Some(InlinePeekMode::Definition),
                                NavAction::Implementation => Some(InlinePeekMode::Implementation),
                                NavAction::Usages => Some(InlinePeekMode::Usages),
                                _ => None,
                            } {
                                app.jump_chooser = None;
                                app.open_inline_peek_from_lsp_hits(
                                    mode,
                                    nav_symbol_hint.clone(),
                                    hits,
                                    cx,
                                );
                            } else {
                                let candidates: Vec<NavCandidate> =
                                    hits.into_iter().map(lsp_hit_to_nav_candidate).collect();
                                app.jump_chooser = Some(JumpChooserState {
                                    title: nav_action_title(action).to_string(),
                                    action,
                                    origin_file: app.current_file.clone().unwrap_or_default(),
                                    candidates,
                                    selected_idx: 0,
                                });
                                cx.notify();
                            }
                        }
                        NavOutcome::NeedIndexLoad => {
                            app.ensure_active_index_loaded(cx);
                            app.set_notice(false, "正在后台构建代码索引，请稍候...", cx);
                        }
                        NavOutcome::Ast(res) => {
                            if has_index_ready {
                                app.touch_light_index();
                            }
                            app.apply_nav_resolution(action, res, window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }
}
