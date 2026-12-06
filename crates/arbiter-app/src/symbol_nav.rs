use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use arbiter_index::{
    DocumentSymbolNode, FileOutlineItem, LspTargetUri, NO_STR, ProjectBaseIndex, SymbolKind,
    SymbolStore, WorkspaceSymbolHit, WorktreeOverlayIndex, extract_file_outline, parse_lsp_uri,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, Rope};
use gpui_kit::component::{Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{ArbiterApp, CodeSubMode, MainTab, OpenFileKind};
use crate::ui_tokens;

const SYMBOL_SEARCH_DEBOUNCE_MS: u64 = 120;
const BREADCRUMBS_DEBOUNCE_MS: u64 = 100;
const MAX_SYMBOL_SEARCH_RESULTS: usize = 80;
const MAX_FUZZY_QUERY_CHARS: usize = 48;
const MAX_FUZZY_CAND_CHARS: usize = 200;

/// 全局符号搜索模式（`⌘O` 类/类型 vs `⌘⌥O` 全局符号）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolSearchMode {
    ClassesAndTypes,
    AllSymbols,
}

/// 全局符号搜索结果项。
#[derive(Debug, Clone)]
pub struct SymbolSearchItem {
    pub name: String,
    pub container_name: Option<String>,
    pub kind: SymbolKind,
    pub target_uri: String,
    pub local_path: Option<PathBuf>,
    pub display_path: String,
    pub line: u32,
    pub col: u32,
    pub score: i32,
    pub from_lsp: bool,
}

/// 全局符号搜索浮层状态。
#[derive(Debug, Clone)]
pub struct SymbolSearchState {
    pub mode: SymbolSearchMode,
    pub query: String,
    pub items: Vec<SymbolSearchItem>,
    pub selected_idx: usize,
    pub loading: bool,
    pub search_gen: u64,
    pub waiting_for_index: bool,
    pub status_hint: String,
}

/// 面包屑单层同级符号条目。
#[derive(Debug, Clone)]
pub struct BreadcrumbSibling {
    pub name: String,
    pub kind: SymbolKind,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
}

/// 面包屑路径单段。
#[derive(Debug, Clone)]
pub struct BreadcrumbSegment {
    pub name: String,
    pub kind: SymbolKind,
    pub line: u32,
    pub siblings: Vec<BreadcrumbSibling>,
}

/// 顶部 24px 符号面包屑状态。
#[derive(Debug, Clone, Default)]
pub struct BreadcrumbsState {
    pub file_path: Option<PathBuf>,
    pub cursor_line: u32,
    pub segments: Vec<BreadcrumbSegment>,
    pub open_dropdown_idx: Option<usize>,
    pub crumb_gen: u64,
}

/// 驼峰首字母缩写 + 大小写不敏感子串模糊匹配；返回分数，不匹配返回 `None`。
pub fn fuzzy_match_symbol(query: &str, candidate: &str) -> Option<i32> {
    let q = query.trim();
    if q.is_empty() || candidate.is_empty() {
        return None;
    }

    let q_chars: Vec<char> = q.chars().collect();
    let c_chars: Vec<char> = candidate.chars().collect();
    if q_chars.len() > c_chars.len() {
        return None;
    }

    let q_low: Vec<char> = q_chars.iter().flat_map(|c| c.to_lowercase()).collect();
    let c_low: Vec<char> = c_chars.iter().flat_map(|c| c.to_lowercase()).collect();
    if q_low.len() != q_chars.len() || c_low.len() != c_chars.len() {
        return simple_substring_fallback(q, candidate);
    }

    if !is_subsequence(&q_low, &c_low) {
        return None;
    }

    if candidate == q {
        return Some(1000);
    }
    if c_low == q_low {
        return Some(920);
    }

    let len_diff = (c_chars.len() - q_chars.len()) as i32;
    let mut best_score: Option<i32> = None;

    let has_upper = q_chars.iter().any(|c| c.is_uppercase());
    if c_chars.starts_with(&q_chars) {
        best_score = Some(840 - len_diff.min(60));
    } else if !has_upper
        && c_low.starts_with(&q_low)
        && (q_chars.len() >= 3 || c_chars[0].is_lowercase())
    {
        best_score = Some(760 - len_diff.min(60));
    }

    let boundaries = compute_word_boundaries(&c_chars);

    if let Some(sub_score) = best_substring_score(&q_chars, &q_low, &c_chars, &c_low, &boundaries)
    {
        best_score = Some(best_score.map_or(sub_score, |cur| cur.max(sub_score)));
    }

    if q_chars.len() <= MAX_FUZZY_QUERY_CHARS && c_chars.len() <= MAX_FUZZY_CAND_CHARS {
        if let Some(camel_score) =
            best_camel_boundary_score(&q_chars, &q_low, &c_chars, &c_low, &boundaries)
        {
            best_score = Some(best_score.map_or(camel_score, |cur| cur.max(camel_score)));
        }
    }

    best_score
}

fn simple_substring_fallback(query: &str, candidate: &str) -> Option<i32> {
    if candidate == query {
        return Some(1000);
    }
    let q_low = query.to_lowercase();
    let c_low = candidate.to_lowercase();
    if c_low == q_low {
        return Some(920);
    }
    if c_low.starts_with(&q_low) {
        return Some(720);
    }
    c_low.find(&q_low).map(|pos| 480 - (pos as i32).min(40))
}

fn is_subsequence(needle: &[char], haystack: &[char]) -> bool {
    let mut ni = 0usize;
    for &hc in haystack {
        if ni < needle.len() && hc == needle[ni] {
            ni += 1;
            if ni == needle.len() {
                return true;
            }
        }
    }
    ni == needle.len()
}

fn is_sep_char(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | '/' | ':' | ' ')
}

fn compute_word_boundaries(chars: &[char]) -> Vec<bool> {
    let mut out = vec![false; chars.len()];
    for i in 0..chars.len() {
        let cur = chars[i];
        if is_sep_char(cur) {
            continue;
        }
        if i == 0 {
            out[i] = true;
            continue;
        }
        let prev = chars[i - 1];
        if is_sep_char(prev) {
            out[i] = true;
        } else if prev.is_lowercase() && cur.is_uppercase() {
            out[i] = true;
        } else if prev.is_uppercase()
            && cur.is_uppercase()
            && chars.get(i + 1).is_some_and(|n| n.is_lowercase())
        {
            out[i] = true;
        } else if prev.is_ascii_digit() != cur.is_ascii_digit() {
            out[i] = true;
        }
    }
    out
}

fn best_substring_score(
    q_chars: &[char],
    q_low: &[char],
    c_chars: &[char],
    c_low: &[char],
    boundaries: &[bool],
) -> Option<i32> {
    let q_len = q_low.len();
    let c_len = c_low.len();
    if q_len == 0 || q_len > c_len {
        return None;
    }
    let len_penalty = ((c_len - q_len) as i32 / 2).min(40);
    let mut best: Option<i32> = None;
    for start in 0..=c_len - q_len {
        if c_low[start..start + q_len] != *q_low {
            continue;
        }
        let boundary_bonus = if boundaries[start] { 130 } else { 0 };
        let exact_bonus = if c_chars[start..start + q_len] == *q_chars {
            45
        } else {
            0
        };
        let pos_penalty = (start as i32).min(40);
        let score = 500 + boundary_bonus + exact_bonus - pos_penalty - len_penalty;
        best = Some(best.map_or(score, |cur| cur.max(score)));
    }
    best
}

fn best_camel_boundary_score(
    q_chars: &[char],
    q_low: &[char],
    c_chars: &[char],
    c_low: &[char],
    boundaries: &[bool],
) -> Option<i32> {
    let q_len = q_low.len();
    let c_len = c_low.len();
    if q_len == 0 || c_len == 0 {
        return None;
    }

    let mut prev_row: Vec<Option<(i32, u16)>> = vec![None; c_len];
    for ci in 0..c_len {
        if c_low[ci] == q_low[0] && boundaries[ci] {
            let start_bonus = if ci == 0 { 25 } else { 0 };
            let exact_bonus = if c_chars[ci] == q_chars[0] { 12 } else { 0 };
            let pos_penalty = (ci as i32).min(20);
            prev_row[ci] = Some((40 + start_bonus + exact_bonus - pos_penalty, 1));
        }
    }

    for qi in 1..q_len {
        let mut cur_row: Vec<Option<(i32, u16)>> = vec![None; c_len];
        let mut best_prior: Option<(i32, u16)> = None;

        for ci in 0..c_len {
            if c_low[ci] == q_low[qi] {
                let exact_bonus = if c_chars[ci] == q_chars[qi] { 10 } else { 0 };
                let mut cand: Option<(i32, u16)> = None;

                if ci > 0
                    && let Some((ps, pb)) = prev_row[ci - 1]
                {
                    let b_hit = u16::from(boundaries[ci]);
                    let b_bonus = if boundaries[ci] { 12 } else { 0 };
                    cand = Some((ps + 34 + b_bonus + exact_bonus, pb + b_hit));
                }

                if boundaries[ci]
                    && let Some((ps, pb)) = best_prior
                {
                    let jump_cand = (ps + 28 + exact_bonus, pb + 1);
                    cand = Some(match cand {
                        Some(existing) if existing.0 >= jump_cand.0 => existing,
                        _ => jump_cand,
                    });
                }

                cur_row[ci] = cand;
            }

            if let Some(p) = prev_row[ci] {
                best_prior = Some(match best_prior {
                    Some(existing) if existing.0 >= p.0 => existing,
                    _ => p,
                });
            }
        }
        prev_row = cur_row;
    }

    let len_penalty = ((c_len - q_len) as i32 / 2).min(40);
    let mut best: Option<i32> = None;
    for item in prev_row.into_iter().flatten() {
        let (raw, b_hits) = item;
        let base = if b_hits as usize == q_len { 520 } else { 440 };
        let total = base + raw - len_penalty;
        best = Some(best.map_or(total, |cur| cur.max(total)));
    }
    best
}

fn symbol_matches_mode(kind: SymbolKind, mode: SymbolSearchMode) -> bool {
    match mode {
        SymbolSearchMode::ClassesAndTypes => kind.is_type_container(),
        SymbolSearchMode::AllSymbols => true,
    }
}

fn score_symbol_candidate(
    query: &str,
    name: &str,
    container_name: Option<&str>,
) -> Option<i32> {
    if let Some(s) = fuzzy_match_symbol(query, name) {
        return Some(s);
    }
    if (query.contains('.') || query.contains("::"))
        && let Some(container) = container_name
        && !container.is_empty()
    {
        let sep = if query.contains("::") { "::" } else { "." };
        let qualified = format!("{container}{sep}{name}");
        return fuzzy_match_symbol(query, &qualified).map(|s| s - 80);
    }
    None
}

fn format_local_display_path(app: &ArbiterApp, path: &Path) -> String {
    let (repo, rel) = app.workspace_relative_path(path);
    if repo == "workspace" {
        path.display().to_string()
    } else if rel.is_empty() {
        repo
    } else {
        format!("{repo}/{rel}")
    }
}

fn search_symbol_store(
    store: &SymbolStore,
    overlay: Option<&WorktreeOverlayIndex>,
    check_shadow: bool,
    query: &str,
    mode: SymbolSearchMode,
    out: &mut Vec<SymbolSearchItem>,
) {
    for compact in &store.defs {
        if compact.name == NO_STR || !symbol_matches_mode(compact.kind, mode) {
            continue;
        }
        let name = store.pool.get(compact.name);
        if name.is_empty() {
            continue;
        }
        let container_opt = store
            .pool
            .get_opt(compact.parent_name)
            .or_else(|| store.pool.get_opt(compact.package_ns));
        let Some(score) = score_symbol_candidate(query, name, container_opt.as_deref()) else {
            continue;
        };
        let Some(def) = store.materialize_def(compact) else {
            continue;
        };
        let rel = store
            .files
            .get(compact.file_id as usize)
            .map(|f| store.pool.get(f.rel_path))
            .unwrap_or("");
        if check_shadow
            && let Some(ov) = overlay
            && ov.is_shadowed(&def.file, &def.repo_id, rel)
        {
            continue;
        }
        let display_path = if !def.repo_id.is_empty() && !rel.is_empty() {
            format!("{}/{}", def.repo_id, rel)
        } else if !rel.is_empty() {
            rel.to_string()
        } else {
            def.file.display().to_string()
        };
        let target_uri = arbiter_index::path_to_uri_string(&def.file);
        out.push(SymbolSearchItem {
            name: def.name,
            container_name: def.parent_name.or(def.package_ns),
            kind: def.kind,
            target_uri,
            local_path: Some(def.file),
            display_path,
            line: def.line,
            col: def.col,
            score,
            from_lsp: false,
        });
    }
}

fn search_light_index_symbols(
    base: &ProjectBaseIndex,
    overlay: Option<&WorktreeOverlayIndex>,
    query: &str,
    mode: SymbolSearchMode,
) -> Vec<SymbolSearchItem> {
    let mut out = Vec::new();
    if let Some(ov) = overlay {
        search_symbol_store(&ov.overlay, None, false, query, mode, &mut out);
    }
    search_symbol_store(base, overlay, true, query, mode, &mut out);
    out
}

fn merge_and_rank_symbol_items(items: Vec<SymbolSearchItem>, limit: usize) -> Vec<SymbolSearchItem> {
    let mut dedup: HashMap<(String, u32, String), SymbolSearchItem> = HashMap::new();
    for item in items {
        let loc_key = item
            .local_path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| item.target_uri.clone());
        let key = (loc_key, item.line, item.name.clone());
        match dedup.get_mut(&key) {
            Some(existing) => {
                let replace = (item.from_lsp && !existing.from_lsp)
                    || (item.from_lsp == existing.from_lsp && item.score > existing.score);
                if replace {
                    *existing = item;
                }
            }
            None => {
                dedup.insert(key, item);
            }
        }
    }

    let mut ranked: Vec<SymbolSearchItem> = dedup.into_values().collect();
    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.from_lsp.cmp(&a.from_lsp))
            .then_with(|| a.name.len().cmp(&b.name.len()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.display_path.cmp(&b.display_path))
            .then_with(|| a.line.cmp(&b.line))
    });
    ranked.truncate(limit);
    ranked
}

/// 从文档符号树按 1-based 光标行号计算最深嵌套面包屑路径与每层同级符号。
pub fn build_breadcrumbs_from_doc_symbols(
    nodes: &[DocumentSymbolNode],
    cursor_line: u32,
) -> Vec<BreadcrumbSegment> {
    let mut segments = Vec::new();
    let mut cur_nodes = nodes;
    let line_1 = cursor_line.max(1);

    while !cur_nodes.is_empty() {
        let mut best_idx: Option<(usize, u32, u32)> = None;
        for (idx, n) in cur_nodes.iter().enumerate() {
            let eff_end = n.end_line.max(n.line);
            if n.line <= line_1 && line_1 <= eff_end {
                let span = eff_end.saturating_sub(n.line);
                let replace = match best_idx {
                    None => true,
                    Some((_, best_span, best_line)) => {
                        span < best_span || (span == best_span && n.line >= best_line)
                    }
                };
                if replace {
                    best_idx = Some((idx, span, n.line));
                }
            }
        }
        let Some((idx, _, _)) = best_idx else {
            break;
        };

        let siblings = cur_nodes
            .iter()
            .map(|n| BreadcrumbSibling {
                name: n.name.clone(),
                kind: n.kind,
                line: n.line,
                col: n.col,
                end_line: n.end_line.max(n.line),
            })
            .collect();

        let matched = &cur_nodes[idx];
        segments.push(BreadcrumbSegment {
            name: matched.name.clone(),
            kind: matched.kind,
            line: matched.line,
            siblings,
        });
        cur_nodes = &matched.children;
    }

    segments
}

/// 将 Tree-sitter `FileOutlineItem` 扁平大纲转换为嵌套 `DocumentSymbolNode` 树。
pub fn outline_items_to_doc_symbols(items: &[FileOutlineItem]) -> Vec<DocumentSymbolNode> {
    let mut sorted: Vec<FileOutlineItem> = items.to_vec();
    sorted.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then_with(|| b.end_line.max(b.line).cmp(&a.end_line.max(a.line)))
            .then_with(|| a.depth.cmp(&b.depth))
            .then_with(|| a.col.cmp(&b.col))
    });

    let mut roots: Vec<DocumentSymbolNode> = Vec::new();
    let mut stack: Vec<DocumentSymbolNode> = Vec::new();

    for item in sorted {
        let item_end = item.end_line.max(item.line);
        while let Some(top) = stack.last() {
            let top_end = top.end_line.max(top.line);
            let inside_range = top.line <= item.line && item_end <= top_end;
            if inside_range {
                break;
            }
            if let Some(done) = stack.pop() {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(done);
                } else {
                    roots.push(done);
                }
            }
        }

        stack.push(DocumentSymbolNode {
            name: item.name,
            detail: item.signature,
            kind: item.kind,
            line: item.line,
            col: item.col,
            end_line: item_end,
            children: Vec::new(),
        });
    }

    while let Some(done) = stack.pop() {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(done);
        } else {
            roots.push(done);
        }
    }

    roots
}

fn default_symbol_search_hint(app: &ArbiterApp) -> String {
    if !app.lsp.ready_clients().is_empty() {
        "输入符号名或驼峰缩写（如 US），优先检索就绪 LSP".to_string()
    } else {
        "输入符号名或驼峰缩写（如 US），将使用轻索引兜底".to_string()
    }
}

impl ArbiterApp {
    /// 打开全局类/符号搜索弹窗（`⌘O` / `⌘⌥O`）。
    pub fn open_symbol_search(
        &mut self,
        mode: SymbolSearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_modals();
        self.show_global_search = false;
        self.file_outline_open = false;
        self.jump_chooser = None;
        self.breadcrumbs.open_dropdown_idx = None;

        let already_open = self.symbol_search.is_some();
        self.symbol_search_gen = self.symbol_search_gen.wrapping_add(1);
        let next_gen = self.symbol_search_gen;

        let query = if already_open {
            self.symbol_search_input.read(cx).value().to_string()
        } else {
            self.symbol_search_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            String::new()
        };

        self.symbol_search = Some(SymbolSearchState {
            mode,
            query: query.clone(),
            items: Vec::new(),
            selected_idx: 0,
            loading: false,
            search_gen: next_gen,
            waiting_for_index: false,
            status_hint: default_symbol_search_hint(self),
        });

        self.symbol_search_input
            .update(cx, |input, cx| input.focus(window, cx));

        if !query.trim().is_empty() {
            self.run_symbol_search_with_delay(query, 0, cx);
        } else {
            cx.notify();
        }
    }

    /// 关闭全局类/符号搜索弹窗。
    pub fn close_symbol_search(&mut self, cx: &mut Context<Self>) {
        if self.symbol_search.take().is_some() {
            self.symbol_search_gen = self.symbol_search_gen.wrapping_add(1);
            cx.notify();
        }
    }

    /// 在全局符号搜索弹窗内切换「类/类型」与「全局符号」模式并立即重搜。
    pub fn switch_symbol_search_mode(
        &mut self,
        mode: SymbolSearchMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.symbol_search.as_mut() else {
            return;
        };
        if state.mode == mode {
            self.symbol_search_input
                .update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        state.mode = mode;
        state.selected_idx = 0;
        let query = self.symbol_search_input.read(cx).value().to_string();
        self.symbol_search_input
            .update(cx, |input, cx| input.focus(window, cx));
        if query.trim().is_empty() {
            let hint = default_symbol_search_hint(self);
            if let Some(st) = self.symbol_search.as_mut() {
                st.items.clear();
                st.loading = false;
                st.waiting_for_index = false;
                st.status_hint = hint;
            }
            cx.notify();
        } else {
            self.run_symbol_search_with_delay(query, 0, cx);
        }
    }

    /// 输入框变化时读取文本并触发 120ms 防抖查询。
    pub fn on_symbol_search_input_changed(&mut self, cx: &mut Context<Self>) {
        if self.symbol_search.is_none() {
            return;
        }
        let query = self.symbol_search_input.read(cx).value().to_string();
        self.schedule_symbol_search_debounced(query, cx);
    }

    /// 120ms 防抖执行全局符号搜索（并发查询就绪 LSP，不足时按需懒加载轻索引兜底）。
    pub fn schedule_symbol_search_debounced(&mut self, query: String, cx: &mut Context<Self>) {
        self.run_symbol_search_with_delay(query, SYMBOL_SEARCH_DEBOUNCE_MS, cx);
    }

    /// 轻索引后台加载完成后，若弹窗仍在等待索引则自动重搜刷新结果。
    pub fn refresh_symbol_search_if_waiting(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.symbol_search.as_ref() else {
            return;
        };
        if state.waiting_for_index && !state.query.trim().is_empty() {
            let query = state.query.clone();
            self.run_symbol_search_with_delay(query, 0, cx);
        }
    }

    fn run_symbol_search_with_delay(
        &mut self,
        query: String,
        debounce_ms: u64,
        cx: &mut Context<Self>,
    ) {
        self.symbol_search_gen = self.symbol_search_gen.wrapping_add(1);
        let my_gen = self.symbol_search_gen;
        let Some(state) = self.symbol_search.as_mut() else {
            return;
        };
        state.search_gen = my_gen;
        let mode = state.mode;
        state.query = query.clone();
        state.selected_idx = 0;

        let trimmed = query.trim().to_string();
        if trimmed.is_empty() {
            let hint = default_symbol_search_hint(self);
            if let Some(st) = self.symbol_search.as_mut() {
                st.items.clear();
                st.loading = false;
                st.waiting_for_index = false;
                st.status_hint = hint;
            }
            cx.notify();
            return;
        }

        let Some(state) = self.symbol_search.as_mut() else {
            return;
        };
        state.loading = true;
        state.waiting_for_index = false;
        state.status_hint = "正在检索符号...".to_string();
        cx.notify();

        cx.spawn(async move |this, cx| {
            if debounce_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(debounce_ms))
                    .await;
            }

            enum InitialPlan {
                Abort,
                Proceed {
                    ws_clients: Vec<Arc<arbiter_index::AsyncLspClient>>,
                },
            }

            let plan = this.update(cx, |app, _| {
                let Some(st) = app.symbol_search.as_ref() else {
                    return InitialPlan::Abort;
                };
                if st.search_gen != my_gen || st.mode != mode {
                    return InitialPlan::Abort;
                }
                let ws_clients = app
                    .lsp
                    .ready_clients()
                    .into_iter()
                    .filter(|c| c.capabilities().workspace_symbol)
                    .collect();
                InitialPlan::Proceed { ws_clients }
            });

            let Ok(InitialPlan::Proceed { ws_clients }) = plan else {
                return;
            };

            let mut lsp_raw_hits: Vec<WorkspaceSymbolHit> = Vec::new();
            if !ws_clients.is_empty() {
                let tasks: Vec<_> = ws_clients
                    .into_iter()
                    .map(|client| {
                        let q = trimmed.clone();
                        cx.background_executor()
                            .spawn(async move { client.workspace_symbol(&q).await })
                    })
                    .collect();
                for task in tasks {
                    if let Ok(hits) = task.await {
                        lsp_raw_hits.extend(hits);
                    }
                }
            }

            enum FallbackPlan {
                Abort,
                Done {
                    lsp_items: Vec<SymbolSearchItem>,
                    base: Option<Arc<ProjectBaseIndex>>,
                    overlay: Option<Arc<WorktreeOverlayIndex>>,
                    waiting_for_index: bool,
                },
            }

            let fb_plan = this.update(cx, |app, cx| {
                let Some(st) = app.symbol_search.as_ref() else {
                    return FallbackPlan::Abort;
                };
                if st.search_gen != my_gen || st.mode != mode {
                    return FallbackPlan::Abort;
                }

                let mut lsp_items = Vec::new();
                for hit in lsp_raw_hits {
                    if !symbol_matches_mode(hit.kind, mode) {
                        continue;
                    }
                    let Some(score) =
                        score_symbol_candidate(&trimmed, &hit.name, hit.container_name.as_deref())
                    else {
                        continue;
                    };
                    let (local_path, display_path) = match &hit.location.target {
                        LspTargetUri::File(p) => {
                            (Some(p.clone()), format_local_display_path(app, p))
                        }
                        LspTargetUri::Jdt { .. } | LspTargetUri::Jar { .. } => {
                            (None, hit.location.target.display_name())
                        }
                    };
                    lsp_items.push(SymbolSearchItem {
                        name: hit.name,
                        container_name: hit.container_name,
                        kind: hit.kind,
                        target_uri: hit.location.raw_uri,
                        local_path,
                        display_path,
                        line: hit.location.line,
                        col: hit.location.col,
                        score,
                        from_lsp: hit.from_lsp,
                    });
                }

                let need_fallback = lsp_items.is_empty();
                let mut base_opt = None;
                let mut overlay_opt = None;
                let mut waiting_for_index = false;

                if let (Some(pid), Some(wid)) = (app.active_project_id, app.active_workspace_id) {
                    if need_fallback {
                        app.ensure_active_index_loaded_if_needed(cx);
                        if !app.has_any_index_ready(pid, wid) {
                            app.ensure_active_index_loaded(cx);
                        }
                    }
                    if app.has_any_index_ready(pid, wid) {
                        if need_fallback || lsp_items.len() < MAX_SYMBOL_SEARCH_RESULTS {
                            base_opt = app.base_indexes.get(&pid).cloned();
                            overlay_opt = app.overlay_indexes.get(&wid).cloned();
                        }
                    } else if need_fallback {
                        waiting_for_index = true;
                    }
                }

                FallbackPlan::Done {
                    lsp_items,
                    base: base_opt,
                    overlay: overlay_opt,
                    waiting_for_index,
                }
            });

            let Ok(FallbackPlan::Done {
                lsp_items,
                base,
                overlay,
                waiting_for_index,
            }) = fb_plan
            else {
                return;
            };

            let used_light_index = base.is_some() || overlay.is_some();
            let lsp_count = lsp_items.len();
            let q_bg = trimmed.clone();
            let merged = cx
                .background_executor()
                .spawn(async move {
                    let mut combined = lsp_items;
                    let mut idx_count = 0usize;
                    if used_light_index {
                        let empty_base;
                        let base_ref = match base.as_ref() {
                            Some(b) => b.as_ref(),
                            None => {
                                empty_base = ProjectBaseIndex::default();
                                &empty_base
                            }
                        };
                        let idx_items = search_light_index_symbols(
                            base_ref,
                            overlay.as_deref(),
                            &q_bg,
                            mode,
                        );
                        idx_count = idx_items.len();
                        combined.extend(idx_items);
                    }
                    (
                        merge_and_rank_symbol_items(combined, MAX_SYMBOL_SEARCH_RESULTS),
                        idx_count,
                    )
                })
                .await;

            let (final_items, idx_count) = merged;

            let _ = this.update(cx, |app, cx| {
                let Some(st) = app.symbol_search.as_ref() else {
                    return;
                };
                if app.symbol_search_gen != my_gen || st.search_gen != my_gen || st.mode != mode {
                    return;
                }
                if used_light_index {
                    app.touch_light_index();
                }
                let Some(st) = app.symbol_search.as_mut() else {
                    return;
                };
                st.loading = false;
                st.waiting_for_index = waiting_for_index;
                st.selected_idx = 0;
                let total = final_items.len();
                st.items = final_items;
                st.status_hint = if waiting_for_index && total == 0 {
                    "正在后台加载索引...".to_string()
                } else if total == 0 {
                    "无匹配符号".to_string()
                } else if lsp_count > 0 && idx_count > 0 {
                    format!("LSP + 轻索引 · {total} 项")
                } else if lsp_count > 0 {
                    format!("LSP · {total} 项")
                } else {
                    format!("轻索引 · {total} 项")
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// 移动全局符号搜索选中行。
    pub fn symbol_search_move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(state) = self.symbol_search.as_mut() else {
            return;
        };
        let total = state.items.len();
        if total == 0 {
            state.selected_idx = 0;
            return;
        }
        let cur = (state.selected_idx % total) as isize;
        state.selected_idx = (cur + delta).rem_euclid(total as isize) as usize;
        cx.notify();
    }

    /// 确认当前选中的符号并跳转打开对应本地或虚拟 URI 文件。
    pub fn confirm_symbol_search_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.symbol_search.as_ref() else {
            return;
        };
        if state.items.is_empty() {
            return;
        }
        let idx = state.selected_idx.min(state.items.len() - 1);
        let item = state.items[idx].clone();

        self.symbol_search = None;
        self.record_live_nav_entry(cx);

        let line_0 = item.line.saturating_sub(1);
        let col_0 = item.col.saturating_sub(1);

        if let Some(path) = item.local_path {
            self.jump_to_file_location(&path, line_0, col_0, window, cx);
        } else if let Some(target) = parse_lsp_uri(&item.target_uri) {
            self.code_sub_mode = CodeSubMode::Files;
            self.switch_main_tab(MainTab::Code, false, cx);
            self.open_virtual_uri_at(target, line_0, col_0, true, window, cx);
        }
        cx.notify();
    }

    /// 100ms 防抖刷新当前文件的顶部 24px 符号面包屑。
    pub fn schedule_breadcrumbs_refresh(&mut self, cx: &mut Context<Self>) {
        self.breadcrumbs.crumb_gen = self.breadcrumbs.crumb_gen.wrapping_add(1);
        let my_gen = self.breadcrumbs.crumb_gen;

        if self.current_file.is_none() || self.current_file_kind != OpenFileKind::Text {
            self.breadcrumbs.file_path = None;
            self.breadcrumbs.cursor_line = 0;
            self.breadcrumbs.segments.clear();
            self.breadcrumbs.open_dropdown_idx = None;
            cx.notify();
            return;
        }

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(BREADCRUMBS_DEBOUNCE_MS))
                .await;

            enum CrumbSource {
                Abort,
                Cached(PathBuf, u32, Vec<DocumentSymbolNode>),
                QueryLsp {
                    path: PathBuf,
                    cursor_line: u32,
                    doc_version: i32,
                    client: Arc<arbiter_index::AsyncLspClient>,
                    fallback_rope: Rope,
                    fallback_parse_path: PathBuf,
                },
                TreeSitter {
                    path: PathBuf,
                    cursor_line: u32,
                    parse_path: PathBuf,
                    rope: Rope,
                },
            }

            let source = this.update(cx, |app, cx| {
                if app.breadcrumbs.crumb_gen != my_gen {
                    return CrumbSource::Abort;
                }
                let Some(cur_file) = app.current_file.clone() else {
                    return CrumbSource::Abort;
                };
                if app.current_file_kind != OpenFileKind::Text {
                    return CrumbSource::Abort;
                }
                let cursor_line = app.code_editor.read(cx).cursor_position().line + 1;
                let is_virtual = app.current_virtual_uri.is_some();

                let parse_path = if is_virtual
                    && cur_file
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("class"))
                {
                    cur_file.with_extension("java")
                } else {
                    cur_file.clone()
                };

                if !is_virtual {
                    let doc_version = app.lsp_doc_versions.get(&cur_file).copied().unwrap_or(1);
                    let is_lsp_synced =
                        app.lsp_synced_doc_versions.get(&cur_file).copied() == Some(doc_version);
                    if is_lsp_synced
                        && let Some((cached_ver, cached_nodes)) = app.doc_symbol_cache.get(&cur_file)
                        && *cached_ver == doc_version
                    {
                        return CrumbSource::Cached(cur_file, cursor_line, cached_nodes.clone());
                    }

                    let roots = app.all_workspace_roots_for_lsp();
                    if is_lsp_synced
                        && let Some(client) = app.lsp.ready_client_for_file(&cur_file, &roots)
                        && client.capabilities().document_symbol
                    {
                        let fallback_rope = app.code_editor.read(cx).text().clone();
                        return CrumbSource::QueryLsp {
                            path: cur_file,
                            cursor_line,
                            doc_version,
                            client,
                            fallback_rope,
                            fallback_parse_path: parse_path,
                        };
                    }
                }

                let rope = app.code_editor.read(cx).text().clone();
                if rope.len() > 4 * 1024 * 1024 {
                    return CrumbSource::Abort;
                }
                CrumbSource::TreeSitter {
                    path: cur_file,
                    cursor_line,
                    parse_path,
                    rope,
                }
            });

            let Ok(source) = source else {
                return;
            };

            match source {
                CrumbSource::Abort => {}
                CrumbSource::Cached(path, cursor_line, nodes) => {
                    let segments = build_breadcrumbs_from_doc_symbols(&nodes, cursor_line);
                    let _ = this.update(cx, |app, cx| {
                        if app.breadcrumbs.crumb_gen != my_gen
                            || app.current_file.as_ref() != Some(&path)
                        {
                            return;
                        }
                        app.breadcrumbs.file_path = Some(path);
                        app.breadcrumbs.cursor_line = cursor_line;
                        app.breadcrumbs.segments = segments;
                        if let Some(idx) = app.breadcrumbs.open_dropdown_idx
                            && idx >= app.breadcrumbs.segments.len()
                        {
                            app.breadcrumbs.open_dropdown_idx = None;
                        }
                        cx.notify();
                    });
                }
                CrumbSource::QueryLsp {
                    path,
                    cursor_line,
                    doc_version,
                    client,
                    fallback_rope,
                    fallback_parse_path,
                } => {
                    let lsp_res = cx
                        .background_executor()
                        .spawn({
                            let p = path.clone();
                            async move { client.document_symbol(&p).await }
                        })
                        .await;

                    let (nodes, cache_from_lsp) = match lsp_res {
                        Ok(nodes) if !nodes.is_empty() => (nodes, true),
                        _ => {
                            let ts_nodes = cx
                                .background_executor()
                                .spawn(async move {
                                    if fallback_rope.len() > 4 * 1024 * 1024 {
                                        return Vec::new();
                                    }
                                    let fallback_text = fallback_rope.to_string();
                                    let outline =
                                        extract_file_outline(&fallback_parse_path, &fallback_text);
                                    outline_items_to_doc_symbols(&outline)
                                })
                                .await;
                            (ts_nodes, false)
                        }
                    };
                    let segments = build_breadcrumbs_from_doc_symbols(&nodes, cursor_line);

                    let _ = this.update(cx, |app, cx| {
                        if app.breadcrumbs.crumb_gen != my_gen
                            || app.current_file.as_ref() != Some(&path)
                        {
                            return;
                        }
                        if cache_from_lsp {
                            let cur_ver = app.lsp_doc_versions.get(&path).copied().unwrap_or(1);
                            let synced_ver = app.lsp_synced_doc_versions.get(&path).copied();
                            if cur_ver == doc_version && synced_ver == Some(doc_version) {
                                app.doc_symbol_cache.insert(path.clone(), (doc_version, nodes));
                            }
                        }
                        app.breadcrumbs.file_path = Some(path);
                        app.breadcrumbs.cursor_line = cursor_line;
                        app.breadcrumbs.segments = segments;
                        if let Some(idx) = app.breadcrumbs.open_dropdown_idx
                            && idx >= app.breadcrumbs.segments.len()
                        {
                            app.breadcrumbs.open_dropdown_idx = None;
                        }
                        cx.notify();
                    });
                }
                CrumbSource::TreeSitter {
                    path,
                    cursor_line,
                    parse_path,
                    rope,
                } => {
                    let segments = cx
                        .background_executor()
                        .spawn(async move {
                            let text = rope.to_string();
                            let outline = extract_file_outline(&parse_path, &text);
                            let nodes = outline_items_to_doc_symbols(&outline);
                            build_breadcrumbs_from_doc_symbols(&nodes, cursor_line)
                        })
                        .await;

                    let _ = this.update(cx, |app, cx| {
                        if app.breadcrumbs.crumb_gen != my_gen
                            || app.current_file.as_ref() != Some(&path)
                        {
                            return;
                        }
                        app.breadcrumbs.file_path = Some(path);
                        app.breadcrumbs.cursor_line = cursor_line;
                        app.breadcrumbs.segments = segments;
                        if let Some(idx) = app.breadcrumbs.open_dropdown_idx
                            && idx >= app.breadcrumbs.segments.len()
                        {
                            app.breadcrumbs.open_dropdown_idx = None;
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// 切换面包屑某一段的同级符号下拉菜单。
    pub fn toggle_breadcrumb_dropdown(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.breadcrumbs.segments.len() {
            self.breadcrumbs.open_dropdown_idx = None;
        } else if self.breadcrumbs.open_dropdown_idx == Some(idx) {
            self.breadcrumbs.open_dropdown_idx = None;
        } else {
            self.breadcrumbs.open_dropdown_idx = Some(idx);
        }
        cx.notify();
    }

    /// 关闭面包屑同级符号下拉菜单。
    pub fn close_breadcrumb_dropdown(&mut self, cx: &mut Context<Self>) {
        if self.breadcrumbs.open_dropdown_idx.take().is_some() {
            cx.notify();
        }
    }

    /// 从面包屑下拉菜单跳转到同级符号所在行列。
    pub fn jump_to_breadcrumb_sibling(
        &mut self,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.breadcrumbs.open_dropdown_idx = None;
        self.record_live_nav_entry(cx);
        let line_0 = line.saturating_sub(1);
        let col_0 = col.saturating_sub(1);
        self.reveal_editor_target(line_0, col_0, true, window, cx);
        self.schedule_breadcrumbs_refresh(cx);
    }
}

fn symbol_kind_tone(kind: SymbolKind, tokens: &ui_tokens::UiTokens) -> ui_tokens::SemanticTone {
    match kind {
        SymbolKind::Interface | SymbolKind::Trait => tokens.purple,
        SymbolKind::Function | SymbolKind::Method => tokens.success,
        SymbolKind::Field | SymbolKind::Property | SymbolKind::Constant | SymbolKind::EnumVariant => {
            tokens.warning
        }
        SymbolKind::Class
        | SymbolKind::Struct
        | SymbolKind::Enum
        | SymbolKind::TypeAlias
        | SymbolKind::Module
        | SymbolKind::Macro => tokens.info,
    }
}

fn symbol_kind_short_char(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Class => "C",
        SymbolKind::Struct => "S",
        SymbolKind::Interface => "I",
        SymbolKind::Trait => "T",
        SymbolKind::Enum => "E",
        SymbolKind::EnumVariant => "v",
        SymbolKind::Function => "f",
        SymbolKind::Method => "m",
        SymbolKind::Field => "F",
        SymbolKind::Constant => "K",
        SymbolKind::Module => "M",
        SymbolKind::TypeAlias => "A",
        SymbolKind::Property => "p",
        SymbolKind::Macro => "#",
    }
}

/// 渲染 `⌘O` / `⌘⌥O` 全局类/符号搜索居中浮层弹窗。
pub fn render_symbol_search_modal(
    app: &ArbiterApp,
    state: &SymbolSearchState,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let is_classes = state.mode == SymbolSearchMode::ClassesAndTypes;

    let tabs_bar = ui_tokens::segmented_bar(theme)
        .child(
            ui_tokens::segmented_item_with_icon(
                "sym-search-tab-classes",
                LucideIcon::Layers,
                "⌘O 类/类型",
                is_classes,
                theme,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.switch_symbol_search_mode(SymbolSearchMode::ClassesAndTypes, window, cx);
            })),
        )
        .child(
            ui_tokens::segmented_item_with_icon(
                "sym-search-tab-all",
                LucideIcon::CodeXml,
                "⌘⌥O 全局符号",
                !is_classes,
                theme,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.switch_symbol_search_mode(SymbolSearchMode::AllSymbols, window, cx);
            })),
        );

    let mut list_col = v_flex()
        .id("symbol-search-results-scroll")
        .flex_1()
        .min_h(px(140.))
        .overflow_y_scroll()
        .gap_0p5();

    if state.loading && state.items.is_empty() {
        list_col = list_col.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(tokens.text_muted)
                .child("正在搜索符号..."),
        );
    } else if state.waiting_for_index && state.items.is_empty() {
        list_col = list_col.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(tokens.warning.fg)
                .child("正在后台加载索引..."),
        );
    } else if state.items.is_empty() {
        let empty_msg = if state.query.trim().is_empty() {
            if is_classes {
                "输入类名、接口、结构体或驼峰缩写（如 US 匹配 UserService）"
            } else {
                "输入函数、方法、字段、类型或驼峰缩写进行全局检索"
            }
        } else {
            "未找到匹配的符号"
        };
        list_col = list_col.child(
            div()
                .px_3()
                .py_6()
                .text_xs()
                .text_color(tokens.text_muted)
                .child(empty_msg),
        );
    } else {
        let sel_idx = state.selected_idx.min(state.items.len() - 1);
        for (idx, item) in state.items.iter().enumerate() {
            let is_sel = idx == sel_idx;
            let tone = symbol_kind_tone(item.kind, &tokens);
            let source_label = if item.from_lsp { "LSP" } else { "索引" };
            let loc_text = format!("{}:{}", item.display_path, item.line);

            list_col = list_col.child(
                h_flex()
                    .id(SharedString::from(format!("sym-search-row-{idx}")))
                    .h(px(34.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .rounded(px(ui_tokens::RADIUS_MD))
                    .cursor_pointer()
                    .bg(if is_sel {
                        tokens.row_active
                    } else {
                        theme.transparent
                    })
                    .hover(|s| if is_sel { s } else { s.bg(tokens.row_hover) })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(st) = this.symbol_search.as_mut() {
                            st.selected_idx = idx;
                        }
                        this.confirm_symbol_search_selection(window, cx);
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_2()
                            .child(ui_tokens::status_pill(item.kind.badge_label(), &tone))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tokens.text_primary)
                                    .truncate()
                                    .child(item.name.clone()),
                            )
                            .when_some(item.container_name.clone(), |el, container| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(tokens.text_muted)
                                        .truncate()
                                        .child(format!("· {container}")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .max_w(px(240.))
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .truncate()
                                    .child(loc_text),
                            )
                            .child(
                                div()
                                    .px_1()
                                    .rounded(px(ui_tokens::RADIUS_SM))
                                    .text_xs()
                                    .text_color(if item.from_lsp {
                                        tokens.info.fg
                                    } else {
                                        tokens.text_muted
                                    })
                                    .child(source_label),
                            ),
                    ),
            );
        }
    }

    let card = v_flex()
        .id("symbol-search-card")
        .relative()
        .occlude()
        .w(px(680.))
        .max_w(px(760.))
        .h(px(460.))
        .p_3()
        .gap_2p5()
        .rounded(px(ui_tokens::RADIUS_XL))
        .bg(tokens.surface_overlay)
        .border_1()
        .border_color(tokens.border_default)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .flex_shrink_0()
                .justify_between()
                .items_center()
                .pb_2()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .child(tabs_bar)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(if state.waiting_for_index {
                                    tokens.warning.fg
                                } else {
                                    tokens.text_muted
                                })
                                .child(state.status_hint.clone()),
                        )
                        .child(
                            Button::new("symbol-search-close")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_symbol_search(cx);
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .items_center()
                .child(
                    Icon::new(LucideIcon::Search)
                        .size(px(14.))
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.symbol_search_input).small()),
                ),
        )
        .child(list_col)
        .child(
            h_flex()
                .h(px(28.))
                .flex_shrink_0()
                .pt_1p5()
                .border_t_1()
                .border_color(tokens.border_subtle)
                .items_center()
                .justify_between()
                .text_xs()
                .text_color(tokens.text_muted)
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(ui_tokens::kbd_badge("↑↓", theme))
                                .child("选择"),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(ui_tokens::kbd_badge("Enter", theme))
                                .child("跳转"),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .items_center()
                                .child(ui_tokens::kbd_badge("Tab", theme))
                                .child("切模式"),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(ui_tokens::kbd_badge("Esc", theme))
                        .child("关闭"),
                ),
        );

    deferred(
        div()
            .id("symbol-search-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .pt(px(52.))
            .bg(tokens.modal_backdrop)
            .flex()
            .justify_center()
            .items_start()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_symbol_search(cx);
                }),
            )
            .child(card),
    )
    .with_priority(10)
    .into_any_element()
}

/// 渲染编辑器顶部固定 24px 符号面包屑条（文件名 > 类/结构体 > 方法）。
pub fn render_symbol_breadcrumbs_bar(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    if app.current_file_kind != OpenFileKind::Text {
        return None;
    }
    let cur_file = app.current_file.as_ref()?;
    let tokens = ui_tokens::UiTokens::from_theme(theme);

    let file_name = cur_file
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cur_file.display().to_string());
    let file_icon_color = tokens.file_icon_color(&file_name);

    let mut bar = h_flex()
        .id("symbol-breadcrumbs-bar")
        .h(px(24.))
        .flex_shrink_0()
        .px_2p5()
        .gap_1()
        .items_center()
        .overflow_hidden()
        .border_b_1()
        .border_color(tokens.border_subtle)
        .bg(theme.background)
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(
                    Icon::new(LucideIcon::FileCode)
                        .size(px(12.))
                        .text_color(file_icon_color),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_secondary)
                        .truncate()
                        .child(file_name),
                ),
        );

    let segments = if app.breadcrumbs.file_path.as_ref() == Some(cur_file) {
        &app.breadcrumbs.segments[..]
    } else {
        &[]
    };

    for (idx, seg) in segments.iter().enumerate() {
        let is_open = app.breadcrumbs.open_dropdown_idx == Some(idx);
        let tone = symbol_kind_tone(seg.kind, &tokens);
        let badge_ch = symbol_kind_short_char(seg.kind);

        bar = bar
            .child(
                Icon::new(LucideIcon::ChevronRight)
                    .size(px(11.))
                    .text_color(tokens.text_muted),
            )
            .child(
                h_flex()
                    .id(SharedString::from(format!("breadcrumb-seg-{idx}")))
                    .h(px(18.))
                    .px_1p5()
                    .gap_1()
                    .items_center()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .cursor_pointer()
                    .bg(if is_open {
                        tokens.row_active
                    } else {
                        theme.transparent
                    })
                    .hover(|s| {
                        if is_open {
                            s
                        } else {
                            s.bg(tokens.row_hover)
                        }
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_breadcrumb_dropdown(idx, cx);
                    }))
                    .child(
                        div()
                            .w(px(16.))
                            .h(px(16.))
                            .rounded(px(3.))
                            .bg(tone.bg)
                            .border_1()
                            .border_color(tone.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tone.fg)
                            .child(badge_ch),
                    )
                    .child(
                        div()
                            .max_w(px(220.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tokens.text_primary)
                            .truncate()
                            .child(seg.name.clone()),
                    )
                    .when(!seg.siblings.is_empty(), |el| {
                        el.child(
                            Icon::new(LucideIcon::ChevronDown)
                                .size(px(10.))
                                .text_color(tokens.text_muted),
                        )
                    }),
            );
    }

    Some(bar.into_any_element())
}

/// 渲染面包屑点击展开的同级符号下拉列表浮层。
pub fn render_breadcrumb_dropdown_overlay(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    if app.current_file_kind != OpenFileKind::Text {
        return None;
    }
    let cur_file = app.current_file.as_ref()?;
    if app.breadcrumbs.file_path.as_ref() != Some(cur_file) {
        return None;
    }
    let idx = app.breadcrumbs.open_dropdown_idx?;
    let seg = app.breadcrumbs.segments.get(idx)?;
    if seg.siblings.is_empty() {
        return None;
    }

    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let mut rows = v_flex()
        .id("breadcrumb-siblings-scroll")
        .max_h(px(280.))
        .overflow_y_scroll()
        .p_1()
        .gap_0p5();

    for (s_idx, sib) in seg.siblings.iter().enumerate() {
        let is_current = sib.name == seg.name && sib.line == seg.line;
        let tone = symbol_kind_tone(sib.kind, &tokens);
        let sib_line = sib.line;
        let sib_col = sib.col;

        rows = rows.child(
            h_flex()
                .id(SharedString::from(format!("crumb-sib-{idx}-{s_idx}")))
                .h(px(26.))
                .flex_shrink_0()
                .px_2()
                .gap_1p5()
                .items_center()
                .justify_between()
                .rounded(px(ui_tokens::RADIUS_SM))
                .cursor_pointer()
                .bg(if is_current {
                    tokens.row_active
                } else {
                    theme.transparent
                })
                .hover(|s| {
                    if is_current {
                        s
                    } else {
                        s.bg(tokens.row_hover)
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.jump_to_breadcrumb_sibling(sib_line, sib_col, window, cx);
                }))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .items_center()
                        .gap_1p5()
                        .child(ui_tokens::status_pill(sib.kind.badge_label(), &tone))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if is_current {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(tokens.text_primary)
                                .truncate()
                                .child(sib.name.clone()),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .when(is_current, |el| {
                            el.child(
                                Icon::new(LucideIcon::Check)
                                    .size(px(11.))
                                    .text_color(theme.primary),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child(if sib.end_line > sib.line {
                                    format!("L{}-{}", sib.line, sib.end_line)
                                } else {
                                    format!("L{}", sib.line)
                                }),
                        ),
                ),
        );
    }

    let left_offset = px(16.0 + (idx.min(4) as f32) * 88.0);
    let dropdown_card = v_flex()
        .id("breadcrumb-dropdown-card")
        .occlude()
        .absolute()
        .top(px(56.))
        .left(left_offset)
        .w(px(300.))
        .rounded(px(ui_tokens::RADIUS_LG))
        .bg(tokens.surface_overlay)
        .border_1()
        .border_color(tokens.border_default)
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .px_2p5()
                .py_1p5()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tokens.text_secondary)
                        .child(format!("同级符号 ({})", seg.siblings.len())),
                )
                .child(
                    Button::new("breadcrumb-dropdown-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_breadcrumb_dropdown(cx);
                        })),
                ),
        )
        .child(rows);

    Some(
        deferred(
            div()
                .id("breadcrumb-dropdown-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_breadcrumb_dropdown(cx);
                    }),
                )
                .child(dropdown_card),
        )
        .with_priority(8)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn fuzzy_match_camel_case_and_snake_case() {
        let camel = fuzzy_match_symbol("US", "UserService").expect("US should match UserService");
        let camel_lower =
            fuzzy_match_symbol("us", "UserService").expect("us should match UserService");
        let snake =
            fuzzy_match_symbol("us", "user_service").expect("us should match user_service");
        let mixed =
            fuzzy_match_symbol("UServ", "UserService").expect("UServ should match UserService");

        assert!(camel > camel_lower);
        assert!(snake > 500);
        assert!(mixed > 400);
    }

    #[::core::prelude::v1::test]
    fn fuzzy_match_prefix_and_substring_ranking() {
        let exact = fuzzy_match_symbol("UserService", "UserService").expect("exact");
        let prefix = fuzzy_match_symbol("User", "UserService").expect("prefix");
        let boundary_sub = fuzzy_match_symbol("Serv", "UserService").expect("boundary substr");
        let camel = fuzzy_match_symbol("US", "UserService").expect("camel");
        let mid_sub = fuzzy_match_symbol("rvi", "UserService").expect("mid substr");

        assert!(exact > prefix);
        assert!(prefix > boundary_sub);
        assert!(boundary_sub > camel);
        assert!(camel > mid_sub);
    }

    #[::core::prelude::v1::test]
    fn fuzzy_match_rejects_non_matching_and_scattered_noise() {
        assert!(fuzzy_match_symbol("", "UserService").is_none());
        assert!(fuzzy_match_symbol("   ", "UserService").is_none());
        assert!(fuzzy_match_symbol("xyz", "UserService").is_none());
        assert!(fuzzy_match_symbol("UserServiceExtra", "UserService").is_none());
        assert!(fuzzy_match_symbol("us", "xuyzst").is_none());
    }

    #[::core::prelude::v1::test]
    fn breadcrumbs_from_nested_doc_symbols_and_outline() {
        let outline = vec![
            FileOutlineItem {
                name: "OrderController".to_string(),
                kind: SymbolKind::Class,
                line: 5,
                col: 14,
                end_line: 40,
                parent_name: None,
                signature: None,
                depth: 0,
            },
            FileOutlineItem {
                name: "createOrder".to_string(),
                kind: SymbolKind::Method,
                line: 10,
                col: 10,
                end_line: 22,
                parent_name: Some("OrderController".to_string()),
                signature: None,
                depth: 1,
            },
            FileOutlineItem {
                name: "cancelOrder".to_string(),
                kind: SymbolKind::Method,
                line: 24,
                col: 10,
                end_line: 38,
                parent_name: Some("OrderController".to_string()),
                signature: None,
                depth: 1,
            },
            FileOutlineItem {
                name: "OrderHelper".to_string(),
                kind: SymbolKind::Class,
                line: 42,
                col: 7,
                end_line: 55,
                parent_name: None,
                signature: None,
                depth: 0,
            },
        ];

        let tree = outline_items_to_doc_symbols(&outline);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].children.len(), 2);

        let segs = build_breadcrumbs_from_doc_symbols(&tree, 15);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].name, "OrderController");
        assert_eq!(segs[0].siblings.len(), 2);
        assert_eq!(segs[1].name, "createOrder");
        assert_eq!(segs[1].siblings.len(), 2);

        let top_gap = build_breadcrumbs_from_doc_symbols(&tree, 1);
        assert!(top_gap.is_empty());
    }
}
