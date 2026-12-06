use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use arbiter_index::{
    LspLangId, LspLocationHit, LspTargetUri, MatchConfidence, NavCandidate, RefKind,
    ReferenceQueryResult, parse_lsp_uri, path_to_uri_string, read_jar_entry,
};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{ArbiterApp, CodeSubMode, PeekCategoryFilter};
use crate::ui_tokens::{self, SemanticTone};
use crate::updater::format_bytes_human;

const MAX_INLINE_PEEK_PREVIEW_BYTES: u64 = 2 * 1024 * 1024;
const INLINE_PEEK_CONTEXT_RADIUS: u32 = 15;
const MAX_INLINE_PEEK_DEFS: usize = 100;
const MAX_INLINE_PEEK_REFS: usize = 250;

/// 底部内联 Peek 面板查询模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlinePeekMode {
    Definition,
    Implementation,
    Usages,
}

impl InlinePeekMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Definition => "定义",
            Self::Implementation => "实现",
            Self::Usages => "引用",
        }
    }
}

/// 底部内联 Peek 面板中的单条命中项。
#[derive(Debug, Clone)]
pub struct InlinePeekItem {
    pub path: Option<PathBuf>,
    pub target_uri: String,
    pub display_path: String,
    pub file_name: String,
    pub line: u32,
    pub col: u32,
    pub preview_snippet: String,
    pub category: String,
    pub confidence: MatchConfidence,
    pub is_candidate: bool,
}

/// 右侧代码上下文预览内容（目标行前后各 15 行）。
#[derive(Debug, Clone)]
pub struct InlinePeekPreview {
    pub target_uri: String,
    pub title: String,
    pub start_line: u32,
    pub focus_line: u32,
    pub lines: Vec<String>,
    pub is_readonly_virtual: bool,
    pub error: Option<String>,
}

/// 底部内联 Peek 预览面板状态。
#[derive(Debug, Clone)]
pub struct InlinePeekState {
    pub mode: InlinePeekMode,
    pub symbol: String,
    pub from_lsp: bool,
    pub collapsed: bool,
    pub items: Vec<InlinePeekItem>,
    pub selected_idx: usize,
    pub preview: Option<InlinePeekPreview>,
    pub preview_loading: bool,
    pub preview_gen: u64,
    pub needs_focus: bool,
    pub precise_def_count: usize,
    pub precise_ref_count: usize,
    pub candidate_count: usize,
}

fn is_definition_category(category: &str) -> bool {
    matches!(category, "定义" | "同族定义" | "实现")
}

fn format_virtual_display_path(target: &LspTargetUri) -> String {
    match target {
        LspTargetUri::File(p) => p.display().to_string(),
        LspTargetUri::Jdt { display_name, .. } => format!("[jdt] {display_name}"),
        LspTargetUri::Jar {
            jar_path,
            inner_path,
            ..
        } => {
            let jar_name = jar_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "jar".to_string());
            format!("[{jar_name}] {inner_path}")
        }
    }
}

fn file_name_from_path(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

fn build_preview_window(content: &str, focus_line_1: u32) -> (u32, u32, Vec<String>) {
    let focus = focus_line_1.max(1);
    let all_lines: Vec<String> = content
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    if all_lines.is_empty() {
        return (1, focus, Vec::new());
    }
    let total = all_lines.len() as u32;
    let clamped_focus = focus.min(total).max(1);
    let start_1 = clamped_focus
        .saturating_sub(INLINE_PEEK_CONTEXT_RADIUS)
        .max(1);
    let end_1 = clamped_focus
        .saturating_add(INLINE_PEEK_CONTEXT_RADIUS)
        .min(total);
    let slice = all_lines[(start_1 - 1) as usize..end_1 as usize].to_vec();
    (start_1, focus, slice)
}

fn read_local_preview_content(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("无法读取预览文件 {}: {e}", path.display()))?;
    if meta.len() > MAX_INLINE_PEEK_PREVIEW_BYTES {
        return Err(format!(
            "文件大小 {} 超过 2MB 内联预览限制，请点击「在新标签打开」查看",
            format_bytes_human(meta.len())
        ));
    }
    let bytes =
        fs::read(path).map_err(|e| format!("读取文件失败 {}: {e}", path.display()))?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return Err("目标文件为二进制内容，暂不支持代码预览".to_string());
    }
    String::from_utf8(bytes)
        .map_err(|_| "目标文件非 UTF-8 编码，暂不支持内联代码预览".to_string())
}

impl ArbiterApp {
    fn format_local_display_path(&self, path: &Path) -> String {
        let (repo_id, rel) = self.workspace_relative_path(path);
        if repo_id.is_empty() || repo_id == "workspace" {
            rel
        } else {
            format!("[{repo_id}] {rel}")
        }
    }

    fn open_tab_line_snippet(&self, path: &Path, line_1: u32) -> Option<String> {
        let target_idx = line_1.checked_sub(1)? as usize;
        let tab = self
            .open_files
            .iter()
            .find(|t| t.virtual_uri.is_none() && t.path == path)?;
        let text = tab.draft_content.as_deref().unwrap_or(&tab.disk_content);
        text.lines()
            .nth(target_idx)
            .map(|l| l.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn count_peek_categories(items: &[InlinePeekItem]) -> (usize, usize, usize) {
        let mut precise_def_count = 0usize;
        let mut precise_ref_count = 0usize;
        let mut candidate_count = 0usize;
        for item in items {
            if item.is_candidate {
                candidate_count += 1;
            } else if is_definition_category(&item.category) {
                precise_def_count += 1;
            } else {
                precise_ref_count += 1;
            }
        }
        (precise_def_count, precise_ref_count, candidate_count)
    }

    fn activate_inline_peek_state(
        &mut self,
        mode: InlinePeekMode,
        symbol: String,
        from_lsp: bool,
        items: Vec<InlinePeekItem>,
        cx: &mut Context<Self>,
    ) {
        let (precise_def_count, precise_ref_count, candidate_count) =
            Self::count_peek_categories(&items);
        self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
        let init_gen = self.inline_peek_gen;
        self.peek_category_filter = PeekCategoryFilter::All;
        self.peek_include_candidates = precise_def_count == 0 && precise_ref_count == 0;
        self.inline_peek = Some(InlinePeekState {
            mode,
            symbol,
            from_lsp,
            collapsed: false,
            items,
            selected_idx: 0,
            preview: None,
            preview_loading: false,
            preview_gen: init_gen,
            needs_focus: true,
            precise_def_count,
            precise_ref_count,
            candidate_count,
        });
        let first_idx = self.inline_peek_filtered_indices().first().copied();
        if let Some(idx) = first_idx {
            if let Some(peek) = self.inline_peek.as_mut() {
                peek.selected_idx = idx;
            }
            self.inline_peek_load_selected_preview(cx);
        }
        cx.notify();
    }

    fn ensure_inline_peek_selection_visible(&mut self, cx: &mut Context<Self>) {
        let filtered = self.inline_peek_filtered_indices();
        let Some(current_idx) = self.inline_peek.as_ref().map(|p| p.selected_idx) else {
            return;
        };
        if filtered.contains(&current_idx) {
            return;
        }
        if let Some(&first_idx) = filtered.first() {
            if let Some(peek) = self.inline_peek.as_mut() {
                peek.selected_idx = first_idx;
            }
            self.inline_peek_load_selected_preview(cx);
        } else if self.inline_peek.is_some() {
            self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
            let next_gen = self.inline_peek_gen;
            if let Some(peek) = self.inline_peek.as_mut() {
                peek.preview_gen = next_gen;
                peek.preview_loading = false;
                peek.preview = None;
            }
        }
    }

    pub fn open_inline_peek_from_lsp_hits(
        &mut self,
        mode: InlinePeekMode,
        symbol: String,
        hits: Vec<LspLocationHit>,
        cx: &mut Context<Self>,
    ) {
        let category = mode.label().to_string();
        let items: Vec<InlinePeekItem> = hits
            .into_iter()
            .map(|hit| {
                let is_virtual = hit.target.is_virtual();
                let target_uri = if hit.raw_uri.is_empty() {
                    hit.target.raw_uri()
                } else {
                    hit.raw_uri.clone()
                };
                let file_name = hit.target.display_name();
                let (path, display_path, preview_snippet) = if is_virtual {
                    let dp = format_virtual_display_path(&hit.target);
                    let snippet = format!("{dp}:{}:{}", hit.line, hit.col);
                    (None, dp, snippet)
                } else {
                    let dp = self.format_local_display_path(&hit.path);
                    let snippet = self
                        .open_tab_line_snippet(&hit.path, hit.line)
                        .unwrap_or_else(|| format!("{file_name}:{}:{}", hit.line, hit.col));
                    (Some(hit.path), dp, snippet)
                };
                InlinePeekItem {
                    path,
                    target_uri,
                    display_path,
                    file_name,
                    line: hit.line.max(1),
                    col: hit.col.max(1),
                    preview_snippet,
                    category: category.clone(),
                    confidence: MatchConfidence::Exact,
                    is_candidate: false,
                }
            })
            .collect();
        self.activate_inline_peek_state(mode, symbol, true, items, cx);
    }

    pub fn open_inline_peek_from_ref_result(
        &mut self,
        res: ReferenceQueryResult,
        cx: &mut Context<Self>,
    ) {
        let mut items = Vec::with_capacity(
            res.definitions.len().min(MAX_INLINE_PEEK_DEFS)
                + res.references.len().min(MAX_INLINE_PEEK_REFS),
        );
        for (idx, d) in res.definitions.iter().take(MAX_INLINE_PEEK_DEFS).enumerate() {
            let is_scoped =
                res.scoped_definitions_count == 0 || idx < res.scoped_definitions_count;
            let category = if res.scoped_definitions_count > 0 && idx > 0 && is_scoped {
                "同族定义"
            } else {
                "定义"
            };
            items.push(InlinePeekItem {
                path: Some(d.file.clone()),
                target_uri: path_to_uri_string(&d.file),
                display_path: self.format_local_display_path(&d.file),
                file_name: file_name_from_path(&d.file),
                line: d.line.max(1),
                col: d.col.max(1),
                preview_snippet: d
                    .signature
                    .clone()
                    .unwrap_or_else(|| d.qualified_name.clone()),
                category: category.to_string(),
                confidence: if is_scoped {
                    MatchConfidence::Exact
                } else {
                    MatchConfidence::Low
                },
                is_candidate: !is_scoped,
            });
        }

        for r in res.references.iter().take(MAX_INLINE_PEEK_REFS) {
            let category = match r.ref_kind {
                RefKind::Implementation | RefKind::Definition => "实现",
                RefKind::Usage => "引用",
                RefKind::Inheritance => "继承",
                RefKind::Call => "调用",
                RefKind::TypeRef => "类型",
                RefKind::Import => "导入",
            };
            items.push(InlinePeekItem {
                path: Some(r.file.clone()),
                target_uri: path_to_uri_string(&r.file),
                display_path: self.format_local_display_path(&r.file),
                file_name: file_name_from_path(&r.file),
                line: r.line.max(1),
                col: r.col.max(1),
                preview_snippet: r.line_preview.clone(),
                category: category.to_string(),
                confidence: r.confidence,
                is_candidate: r.confidence == MatchConfidence::Low,
            });
        }

        let symbol = res
            .target_qualified_name
            .filter(|s| !s.is_empty())
            .unwrap_or(res.symbol);
        self.activate_inline_peek_state(InlinePeekMode::Usages, symbol, false, items, cx);
    }

    pub fn open_inline_peek_from_candidates(
        &mut self,
        mode: InlinePeekMode,
        symbol: String,
        candidates: Vec<NavCandidate>,
        cx: &mut Context<Self>,
    ) {
        let from_lsp = !candidates.is_empty() && candidates.iter().all(|c| c.reason == "LSP");
        let items: Vec<InlinePeekItem> = candidates
            .into_iter()
            .map(|cand| {
                let virtual_target = cand
                    .def
                    .file
                    .to_str()
                    .and_then(parse_lsp_uri)
                    .filter(|t| t.is_virtual())
                    .or_else(|| {
                        cand.def
                            .signature
                            .as_deref()
                            .and_then(parse_lsp_uri)
                            .filter(|t| t.is_virtual())
                    });
                let is_candidate = cand.confidence == MatchConfidence::Low;
                let category = if is_candidate && mode == InlinePeekMode::Usages {
                    "候选".to_string()
                } else {
                    mode.label().to_string()
                };
                let line = cand.def.line.max(1);
                let col = cand.def.col.max(1);
                let (path, target_uri, display_path, file_name) =
                    if let Some(vt) = virtual_target {
                        let uri = vt.raw_uri();
                        let dp = format_virtual_display_path(&vt);
                        let fname = vt.display_name();
                        (None, uri, dp, fname)
                    } else {
                        let p = cand.def.file.clone();
                        let uri = path_to_uri_string(&p);
                        let dp = self.format_local_display_path(&p);
                        let fname = file_name_from_path(&p);
                        (Some(p), uri, dp, fname)
                    };
                let preview_snippet = cand
                    .def
                    .signature
                    .filter(|s| !s.starts_with("jdt://") && !s.starts_with("jar:"))
                    .unwrap_or_else(|| {
                        if cand.reason.is_empty() {
                            cand.def.qualified_name.clone()
                        } else {
                            format!("{} · {}", cand.def.qualified_name, cand.reason)
                        }
                    });
                InlinePeekItem {
                    path,
                    target_uri,
                    display_path,
                    file_name,
                    line,
                    col,
                    preview_snippet,
                    category,
                    confidence: cand.confidence,
                    is_candidate,
                }
            })
            .collect();
        self.activate_inline_peek_state(mode, symbol, from_lsp, items, cx);
    }

    pub fn inline_peek_filtered_indices(&self) -> Vec<usize> {
        let Some(peek) = self.inline_peek.as_ref() else {
            return Vec::new();
        };
        peek.items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                if !self.peek_include_candidates && item.is_candidate {
                    return None;
                }
                let cat_ok = match self.peek_category_filter {
                    PeekCategoryFilter::All => true,
                    PeekCategoryFilter::Definitions => is_definition_category(&item.category),
                    PeekCategoryFilter::References => !is_definition_category(&item.category),
                };
                cat_ok.then_some(idx)
            })
            .collect()
    }

    pub fn inline_peek_move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let filtered = self.inline_peek_filtered_indices();
        if filtered.is_empty() {
            return;
        }
        let current_raw = self
            .inline_peek
            .as_ref()
            .map(|p| p.selected_idx)
            .unwrap_or(0);
        let next_pos = match filtered.iter().position(|&idx| idx == current_raw) {
            Some(pos) => {
                (pos as isize + delta).rem_euclid(filtered.len() as isize) as usize
            }
            None => {
                if delta >= 0 {
                    0
                } else {
                    filtered.len() - 1
                }
            }
        };
        let next_raw = filtered[next_pos];
        if let Some(peek) = self.inline_peek.as_mut() {
            peek.selected_idx = next_raw;
        }
        self.inline_peek_load_selected_preview(cx);
        cx.notify();
    }

    pub fn inline_peek_select_index(&mut self, raw_idx: usize, cx: &mut Context<Self>) {
        let Some(peek) = self.inline_peek.as_mut() else {
            return;
        };
        if raw_idx >= peek.items.len() {
            return;
        }
        if peek.selected_idx == raw_idx && (peek.preview.is_some() || peek.preview_loading) {
            cx.notify();
            return;
        }
        peek.selected_idx = raw_idx;
        self.inline_peek_load_selected_preview(cx);
        cx.notify();
    }

    pub fn inline_peek_load_selected_preview(&mut self, cx: &mut Context<Self>) {
        self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
        let next_gen = self.inline_peek_gen;
        let (item, gen_id) = {
            let Some(peek) = self.inline_peek.as_mut() else {
                return;
            };
            let Some(item) = peek.items.get(peek.selected_idx).cloned() else {
                peek.preview_gen = next_gen;
                peek.preview = None;
                peek.preview_loading = false;
                return;
            };
            peek.preview_gen = next_gen;
            peek.preview_loading = true;
            peek.preview = None;
            (item, next_gen)
        };

        let target_uri = item.target_uri.clone();
        let title = item.display_path.clone();
        let focus_line = item.line.max(1);
        let parsed_uri = parse_lsp_uri(&target_uri);

        match parsed_uri {
            Some(LspTargetUri::Jdt { uri, .. }) => {
                let java_client = self.lsp.any_ready_java_client().or_else(|| {
                    let roots = self.all_workspace_roots_for_lsp();
                    self.current_file
                        .as_ref()
                        .filter(|_| self.current_virtual_uri.is_none())
                        .and_then(|cf| self.lsp.active_client_for_file(cf, &roots))
                        .filter(|c| c.key().lang_id == LspLangId::Java)
                        .or_else(|| {
                            self.open_files
                                .iter()
                                .filter(|t| t.virtual_uri.is_none())
                                .find_map(|t| {
                                    self.lsp
                                        .active_client_for_file(&t.path, &roots)
                                        .filter(|c| c.key().lang_id == LspLangId::Java)
                                })
                        })
                });
                let Some(client) = java_client else {
                    if self.inline_peek_gen == gen_id
                        && let Some(peek) = self.inline_peek.as_mut()
                        && peek.preview_gen == gen_id
                    {
                        peek.preview_loading = false;
                        peek.preview = Some(InlinePeekPreview {
                            target_uri,
                            title,
                            start_line: 1,
                            focus_line,
                            lines: Vec::new(),
                            is_readonly_virtual: true,
                            error: Some(
                                "未找到可用的 Java LSP 实例，无法加载 jdt:// 预览".to_string(),
                            ),
                        });
                    }
                    cx.notify();
                    return;
                };
                cx.spawn(async move |this, cx| {
                    let res = client.class_file_contents(&uri).await;
                    let _ = this.update(cx, |app, cx| {
                        if app.inline_peek_gen != gen_id {
                            return;
                        }
                        let Some(peek) = app.inline_peek.as_mut() else {
                            return;
                        };
                        if peek.preview_gen != gen_id {
                            return;
                        }
                        peek.preview_loading = false;
                        peek.preview = Some(match res {
                            Ok(content) => {
                                let (start_line, focus, lines) =
                                    build_preview_window(&content, focus_line);
                                InlinePeekPreview {
                                    target_uri,
                                    title,
                                    start_line,
                                    focus_line: focus,
                                    lines,
                                    is_readonly_virtual: true,
                                    error: None,
                                }
                            }
                            Err(err) => InlinePeekPreview {
                                target_uri,
                                title,
                                start_line: 1,
                                focus_line,
                                lines: Vec::new(),
                                is_readonly_virtual: true,
                                error: Some(format!("读取 jdt:// 预览失败: {err:#}")),
                            },
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
            Some(LspTargetUri::Jar {
                jar_path,
                inner_path,
                ..
            }) => {
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { read_jar_entry(&jar_path, &inner_path) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app.inline_peek_gen != gen_id {
                            return;
                        }
                        let Some(peek) = app.inline_peek.as_mut() else {
                            return;
                        };
                        if peek.preview_gen != gen_id {
                            return;
                        }
                        peek.preview_loading = false;
                        peek.preview = Some(match res {
                            Ok(content) => {
                                let (start_line, focus, lines) =
                                    build_preview_window(&content, focus_line);
                                InlinePeekPreview {
                                    target_uri,
                                    title,
                                    start_line,
                                    focus_line: focus,
                                    lines,
                                    is_readonly_virtual: true,
                                    error: None,
                                }
                            }
                            Err(err) => InlinePeekPreview {
                                target_uri,
                                title,
                                start_line: 1,
                                focus_line,
                                lines: Vec::new(),
                                is_readonly_virtual: true,
                                error: Some(format!("读取 jar:// 预览失败: {err:#}")),
                            },
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
            other => {
                let local_path = item
                    .path
                    .clone()
                    .or_else(|| other.and_then(|t| t.file_path().map(Path::to_path_buf)));
                let Some(path) = local_path else {
                    if self.inline_peek_gen == gen_id
                        && let Some(peek) = self.inline_peek.as_mut()
                        && peek.preview_gen == gen_id
                    {
                        peek.preview_loading = false;
                        peek.preview = Some(InlinePeekPreview {
                            target_uri,
                            title,
                            start_line: 1,
                            focus_line,
                            lines: Vec::new(),
                            is_readonly_virtual: false,
                            error: Some("无效的目标文件路径或 URI".to_string()),
                        });
                    }
                    cx.notify();
                    return;
                };
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { read_local_preview_content(&path) })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        if app.inline_peek_gen != gen_id {
                            return;
                        }
                        let Some(peek) = app.inline_peek.as_mut() else {
                            return;
                        };
                        if peek.preview_gen != gen_id {
                            return;
                        }
                        peek.preview_loading = false;
                        peek.preview = Some(match res {
                            Ok(content) => {
                                let (start_line, focus, lines) =
                                    build_preview_window(&content, focus_line);
                                InlinePeekPreview {
                                    target_uri,
                                    title,
                                    start_line,
                                    focus_line: focus,
                                    lines,
                                    is_readonly_virtual: false,
                                    error: None,
                                }
                            }
                            Err(err_msg) => InlinePeekPreview {
                                target_uri,
                                title,
                                start_line: 1,
                                focus_line,
                                lines: Vec::new(),
                                is_readonly_virtual: false,
                                error: Some(err_msg),
                            },
                        });
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn inline_peek_confirm_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .inline_peek
            .as_ref()
            .and_then(|p| p.items.get(p.selected_idx).cloned())
        else {
            return;
        };
        let virtual_target = parse_lsp_uri(&item.target_uri).filter(|t| t.is_virtual());
        let line_0 = item.line.saturating_sub(1);
        let col_0 = item.col.saturating_sub(1);

        self.record_live_nav_entry(cx);
        self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
        self.inline_peek = None;

        if let Some(target) = virtual_target {
            self.code_sub_mode = CodeSubMode::Files;
            self.open_virtual_uri_at(target, line_0, col_0, true, window, cx);
        } else if let Some(path) = item
            .path
            .or_else(|| parse_lsp_uri(&item.target_uri).and_then(|t| t.file_path().map(Path::to_path_buf)))
        {
            self.jump_to_file_location(&path, line_0, col_0, window, cx);
        }
        cx.notify();
    }

    pub fn inline_peek_toggle_collapse(&mut self, cx: &mut Context<Self>) {
        if let Some(peek) = self.inline_peek.as_mut() {
            peek.collapsed = !peek.collapsed;
            cx.notify();
        }
    }

    pub fn close_inline_peek(&mut self, cx: &mut Context<Self>) {
        if self.inline_peek.take().is_some() {
            self.inline_peek_gen = self.inline_peek_gen.wrapping_add(1);
            cx.notify();
        }
    }
}

fn category_color(category: &str, tokens: &ui_tokens::UiTokens, theme: &Theme) -> Hsla {
    match category {
        "定义" | "同族定义" => tokens.success.fg,
        "实现" => tokens.purple.fg,
        "继承" => tokens.warning.fg,
        "引用" | "调用" | "类型" => tokens.info.fg,
        _ => theme.muted_foreground,
    }
}

fn mode_tone(mode: InlinePeekMode, tokens: &ui_tokens::UiTokens) -> &SemanticTone {
    match mode {
        InlinePeekMode::Definition => &tokens.success,
        InlinePeekMode::Implementation => &tokens.purple,
        InlinePeekMode::Usages => &tokens.info,
    }
}

/// 渲染底部内联 Peek 预览面板（左侧分组命中列表 + 右侧 ±15 行上下文代码预览）。
pub fn render_inline_peek_panel(
    app: &ArbiterApp,
    peek: &InlinePeekState,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let tokens = ui_tokens::UiTokens::from_theme(theme);
    let dark = theme.is_dark();
    let is_indexing = app
        .active_project_id
        .is_some_and(|pid| app.indexing_projects.contains(&pid));

    let include_all = app.peek_include_candidates;
    let visible_pool: Vec<(usize, &InlinePeekItem)> = peek
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| include_all || !item.is_candidate)
        .collect();
    let defs_cnt = visible_pool
        .iter()
        .filter(|(_, item)| is_definition_category(&item.category))
        .count();
    let refs_cnt = visible_pool.len().saturating_sub(defs_cnt);
    let precise_total = peek.precise_def_count + peek.precise_ref_count;
    let all_total = peek.items.len();

    let source_pill = if peek.from_lsp {
        ui_tokens::status_pill("LSP 精准", &tokens.info)
    } else {
        ui_tokens::status_pill("轻索引/候选", &tokens.warning)
    };

    let mut stats_text = if peek.candidate_count > 0 {
        format!("精准 {precise_total} · 候选 {}", peek.candidate_count)
    } else {
        format!("共 {all_total} 处")
    };
    if app.usages_loading {
        stats_text.push_str(" · 扫描中...");
    } else if is_indexing {
        stats_text.push_str(" · 索引中");
    }

    let scope_bar = ui_tokens::segmented_bar(theme)
        .child(
            ui_tokens::segmented_item(
                "inline-peek-scope-precise",
                format!("精准 ({precise_total})"),
                !include_all,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.peek_include_candidates = false;
                this.ensure_inline_peek_selection_visible(cx);
                cx.notify();
            })),
        )
        .child(
            ui_tokens::segmented_item(
                "inline-peek-scope-all",
                format!("全部同名 ({all_total})"),
                include_all,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.peek_include_candidates = true;
                this.ensure_inline_peek_selection_visible(cx);
                cx.notify();
            })),
        );

    let cat_bar = ui_tokens::segmented_bar(theme)
        .child(
            ui_tokens::segmented_item(
                "inline-peek-cat-all",
                format!("全部 ({})", defs_cnt + refs_cnt),
                app.peek_category_filter == PeekCategoryFilter::All,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.peek_category_filter = PeekCategoryFilter::All;
                this.ensure_inline_peek_selection_visible(cx);
                cx.notify();
            })),
        )
        .child(
            ui_tokens::segmented_item(
                "inline-peek-cat-defs",
                format!("定义实现 ({defs_cnt})"),
                app.peek_category_filter == PeekCategoryFilter::Definitions,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.peek_category_filter = PeekCategoryFilter::Definitions;
                this.ensure_inline_peek_selection_visible(cx);
                cx.notify();
            })),
        )
        .child(
            ui_tokens::segmented_item(
                "inline-peek-cat-refs",
                format!("调用引用 ({refs_cnt})"),
                app.peek_category_filter == PeekCategoryFilter::References,
                theme,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.peek_category_filter = PeekCategoryFilter::References;
                this.ensure_inline_peek_selection_visible(cx);
                cx.notify();
            })),
        );

    let header_bar = h_flex()
        .w_full()
        .h(px(28.))
        .px_2()
        .justify_between()
        .items_center()
        .gap_2()
        .overflow_hidden()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_2()
                .items_center()
                .overflow_hidden()
                .child(ui_tokens::status_pill(
                    peek.mode.label(),
                    mode_tone(peek.mode, &tokens),
                ))
                .child(
                    div()
                        .min_w(px(0.))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .truncate()
                        .whitespace_nowrap()
                        .child(peek.symbol.clone()),
                )
                .child(source_pill)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .whitespace_nowrap()
                        .text_color(theme.muted_foreground)
                        .child(stats_text),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .when(!peek.collapsed && peek.candidate_count > 0, |el| {
                    el.child(scope_bar)
                })
                .when(!peek.collapsed, |el| el.child(cat_bar))
                .child(
                    Button::new("inline-peek-collapse")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(if peek.collapsed {
                            LucideIcon::ChevronRight
                        } else {
                            LucideIcon::ChevronDown
                        })
                        .tooltip(if peek.collapsed {
                            "展开预览面板"
                        } else {
                            "折叠预览面板"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inline_peek_toggle_collapse(cx);
                        })),
                )
                .child(
                    Button::new("inline-peek-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .tooltip("关闭面板 (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_inline_peek(cx);
                        })),
                ),
        );

    if peek.collapsed {
        return div()
            .w_full()
            .h(px(28.))
            .overflow_hidden()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(header_bar)
            .into_any_element();
    }

    let filtered_indices = app.inline_peek_filtered_indices();
    let mut group_order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for raw_idx in &filtered_indices {
        let Some(item) = peek.items.get(*raw_idx) else {
            continue;
        };
        if !groups.contains_key(&item.display_path) {
            group_order.push(item.display_path.clone());
        }
        groups
            .entry(item.display_path.clone())
            .or_default()
            .push(*raw_idx);
    }

    let mut list_pane = v_flex()
        .id("inline-peek-list-scroll")
        .size_full()
        .overflow_y_scroll()
        .p_1p5()
        .gap_1()
        .rounded_sm()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    if group_order.is_empty() {
        list_pane = list_pane.child(
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("当前筛选下暂无命中（可切换「全部同名」或调整类别筛选）"),
        );
    } else {
        for (g_idx, group_path) in group_order.into_iter().enumerate() {
            let Some(group_indices) = groups.remove(&group_path) else {
                continue;
            };
            let first_item = &peek.items[group_indices[0]];
            let is_virtual = first_item.path.is_none();
            let mut group_box = v_flex().gap_0p5().child(
                h_flex()
                    .px_1p5()
                    .py_0p5()
                    .gap_1p5()
                    .items_center()
                    .rounded_sm()
                    .bg(theme.muted.opacity(0.45))
                    .child(
                        Icon::new(if is_virtual {
                            LucideIcon::Lock
                        } else {
                            LucideIcon::FileCode
                        })
                        .size(px(12.))
                        .text_color(if is_virtual {
                            tokens.purple.fg
                        } else {
                            theme.primary
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(first_item.file_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(group_path),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(4.))
                            .bg(theme.background)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{}", group_indices.len())),
                    ),
            );

            for (h_idx, raw_idx) in group_indices.into_iter().enumerate() {
                let item = &peek.items[raw_idx];
                let is_selected = raw_idx == peek.selected_idx;
                let cat_fg = category_color(&item.category, &tokens, theme);
                let conf_fg = match item.confidence {
                    MatchConfidence::Exact => theme.primary,
                    MatchConfidence::High => tokens.info.fg,
                    MatchConfidence::Medium => theme.muted_foreground,
                    MatchConfidence::Low => tokens.warning.fg,
                };
                let row_tip = format!(
                    "{}:{}:{} · {}",
                    item.display_path, item.line, item.col, item.preview_snippet
                );

                group_box = group_box.child(
                    h_flex()
                        .id(("inline-peek-hit", g_idx * 10000 + h_idx))
                        .pl_3()
                        .pr_2()
                        .py_0p5()
                        .gap_1p5()
                        .items_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .border_l_2()
                        .border_color(if is_selected {
                            theme.primary
                        } else {
                            theme.transparent
                        })
                        .bg(if is_selected {
                            tokens.row_active
                        } else {
                            theme.transparent
                        })
                        .hover(|s| {
                            s.bg(if is_selected {
                                tokens.row_active
                            } else {
                                tokens.row_hover
                            })
                        })
                        .tooltip(move |window, cx| Tooltip::new(row_tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            if ev.click_count() >= 2 {
                                this.inline_peek_select_index(raw_idx, cx);
                                this.inline_peek_confirm_selection(window, cx);
                            } else {
                                this.inline_peek_select_index(raw_idx, cx);
                            }
                        }))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(54.))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if is_selected {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .child(format!("L{}:{}", item.line, item.col)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(cat_fg.opacity(0.14))
                                .text_xs()
                                .whitespace_nowrap()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(cat_fg)
                                .child(item.category.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .whitespace_nowrap()
                                .text_color(conf_fg)
                                .child(item.confidence.label()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if is_selected {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground
                                })
                                .truncate()
                                .whitespace_nowrap()
                                .child(item.preview_snippet.clone()),
                        ),
                );
            }
            list_pane = list_pane.child(group_box);
        }
    }

    let selected_item = peek.items.get(peek.selected_idx);
    let preview_title = peek
        .preview
        .as_ref()
        .map(|p| p.title.clone())
        .or_else(|| selected_item.map(|it| it.display_path.clone()))
        .unwrap_or_else(|| "代码上下文预览".to_string());
    let preview_uri = peek
        .preview
        .as_ref()
        .map(|p| p.target_uri.clone())
        .or_else(|| selected_item.map(|it| it.target_uri.clone()))
        .unwrap_or_default();
    let is_virtual_preview = peek
        .preview
        .as_ref()
        .map(|p| p.is_readonly_virtual)
        .unwrap_or_else(|| selected_item.is_some_and(|it| it.path.is_none()));
    let focus_line_opt = peek
        .preview
        .as_ref()
        .map(|p| p.focus_line)
        .or_else(|| selected_item.map(|it| it.line));

    let preview_header = h_flex()
        .w_full()
        .px_2()
        .py_1()
        .justify_between()
        .items_center()
        .gap_2()
        .border_b_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.3))
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_1p5()
                .items_center()
                .overflow_hidden()
                .child(
                    Icon::new(if is_virtual_preview {
                        LucideIcon::Lock
                    } else {
                        LucideIcon::FileCode
                    })
                    .size(px(12.))
                    .text_color(if is_virtual_preview {
                        tokens.purple.fg
                    } else {
                        theme.primary
                    }),
                )
                .child(
                    div()
                        .id("inline-peek-preview-title")
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .truncate()
                        .whitespace_nowrap()
                        .when(!preview_uri.is_empty(), |el| {
                            let tip = preview_uri.clone();
                            el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        })
                        .child(preview_title),
                )
                .when(is_virtual_preview, |el| {
                    el.child(ui_tokens::status_pill("只读虚拟源码", &tokens.purple))
                })
                .when_some(focus_line_opt, |el, fl| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px_1p5()
                            .rounded(px(4.))
                            .bg(theme.primary.opacity(0.14))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.primary)
                            .child(format!("L{fl}")),
                    )
                }),
        )
        .when(selected_item.is_some(), |el| {
            el.child(
                Button::new("inline-peek-open-tab")
                    .secondary()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::ExternalLink)
                    .label("在新标签打开")
                    .tooltip("跳转并在主编辑器新标签打开 (Enter / 双击)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.inline_peek_confirm_selection(window, cx);
                    })),
            )
        });

    let preview_body: AnyElement = if peek.preview_loading {
        div()
            .flex_1()
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("正在加载代码上下文预览...")
            .into_any_element()
    } else if let Some(preview) = peek.preview.as_ref() {
        if let Some(err) = preview.error.as_ref() {
            div()
                .flex_1()
                .p_3()
                .child(
                    h_flex()
                        .p_2p5()
                        .gap_2()
                        .items_center()
                        .rounded_sm()
                        .bg(tokens.warning.bg)
                        .border_1()
                        .border_color(tokens.warning.border)
                        .child(
                            Icon::new(LucideIcon::TriangleAlert)
                                .size(px(14.))
                                .text_color(tokens.warning.fg),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(err.clone()),
                        ),
                )
                .into_any_element()
        } else if preview.lines.is_empty() {
            div()
                .flex_1()
                .p_4()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("目标文件暂无内容可预览")
                .into_any_element()
        } else {
            let focus_bg = theme.primary.opacity(if dark { 0.22 } else { 0.14 });
            let mut code_scroll = v_flex()
                .id("inline-peek-preview-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_scroll()
                .py_1()
                .font_family("Menlo")
                .text_xs();

            for (offset, raw_line) in preview.lines.iter().enumerate() {
                let line_no = preview.start_line + offset as u32;
                let is_focus = line_no == preview.focus_line;
                let display_line = if raw_line.is_empty() {
                    " ".to_string()
                } else {
                    raw_line.replace('\t', "    ")
                };
                code_scroll = code_scroll.child(
                    h_flex()
                        .w_full()
                        .px_2()
                        .py(px(1.5))
                        .gap_2()
                        .items_start()
                        .border_l_2()
                        .border_color(if is_focus {
                            theme.primary
                        } else {
                            theme.transparent
                        })
                        .when(is_focus, |el| el.bg(focus_bg))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(44.))
                                .text_right()
                                .text_color(if is_focus {
                                    theme.primary
                                } else {
                                    theme.muted_foreground
                                })
                                .when(is_focus, |el| el.font_weight(FontWeight::BOLD))
                                .child(format!("{line_no}")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_nowrap()
                                .text_color(if is_focus {
                                    theme.foreground
                                } else {
                                    theme.foreground.opacity(0.88)
                                })
                                .when(is_focus, |el| el.font_weight(FontWeight::MEDIUM))
                                .child(display_line),
                        ),
                );
            }
            code_scroll.into_any_element()
        }
    } else {
        div()
            .flex_1()
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("选择左侧命中项查看 ±15 行代码上下文（Enter 或双击在新标签打开）")
            .into_any_element()
    };

    let preview_pane = v_flex()
        .size_full()
        .overflow_hidden()
        .rounded_sm()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(preview_header)
        .child(preview_body);

    let split_body = h_resizable("inline-peek-split")
        .child(
            resizable_panel()
                .size(px(360.))
                .size_range(px(200.)..px(720.))
                .child(div().size_full().overflow_hidden().child(list_pane)),
        )
        .child(
            resizable_panel()
                .size_range(px(240.)..Pixels::MAX)
                .child(div().size_full().overflow_hidden().child(preview_pane)),
        );

    v_flex()
        .id("inline-peek-root")
        .track_focus(&app.inline_peek_focus)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.inline_peek_focus.focus(window, cx);
            }),
        )
        .size_full()
        .overflow_hidden()
        .border_t_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .p_1p5()
        .gap_1p5()
        .child(header_bar)
        .child(div().flex_1().min_h(px(0.)).overflow_hidden().child(split_body))
        .into_any_element()
}
