use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use regex::{NoExpand, Regex, RegexBuilder};

use crate::state::{ArbiterApp, is_image_preview_file};
use crate::ui_tokens;

const MAX_SCAN_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_SEARCH_MATCHES: usize = 2000;
pub const MAX_QUICK_OPEN_FILES: usize = 50_000;

#[derive(Debug, Clone)]
pub struct QuickOpenFile {
    pub repo_name: String,
    pub rel_path: String,
    pub abs_path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceSearchOptions {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub file_filter: String,
}

#[derive(Debug, Clone)]
pub struct SearchMatchLine {
    pub line_idx: usize,
    pub col_char: usize,
    pub match_start_byte: usize,
    pub match_end_byte: usize,
    pub line_preview: String,
}

#[derive(Debug, Clone)]
pub struct SearchFileGroup {
    pub repo_name: String,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub matches: Vec<SearchMatchLine>,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceSearchSummary {
    pub groups: Vec<SearchFileGroup>,
    pub total_files: usize,
    pub total_matches: usize,
    pub truncated: bool,
}

pub fn build_search_regex(opts: &WorkspaceSearchOptions) -> Result<Regex> {
    if opts.query.is_empty() {
        bail!("请输入搜索关键词");
    }
    let base = if opts.use_regex {
        opts.query.clone()
    } else {
        regex::escape(&opts.query)
    };
    let pat = if opts.whole_word {
        let need_prefix = opts.use_regex
            || opts
                .query
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let need_suffix = opts.use_regex
            || opts
                .query
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        format!(
            "{}(?:{base}){}",
            if need_prefix { r"\b" } else { "" },
            if need_suffix { r"\b" } else { "" }
        )
    } else {
        base
    };
    RegexBuilder::new(&pat)
        .case_insensitive(!opts.case_sensitive)
        .build()
        .with_context(|| format!("正则表达式无效: {}", opts.query))
}

fn parse_file_filters(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(|part| part.trim().trim_start_matches('*').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn matches_file_filter(repo_name: &str, rel_path: &str, filters: &[String]) -> bool {
    if filters.is_empty() {
        return true;
    }
    let rel_low = rel_path.to_ascii_lowercase();
    let full_low = format!("{}/{}", repo_name.to_ascii_lowercase(), rel_low);
    filters
        .iter()
        .any(|f| rel_low.contains(f) || full_low.contains(f))
}

fn is_ignored_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".worktrees"
            | "target"
            | "node_modules"
            | "dist"
            | "build"
            | ".next"
            | ".turbo"
            | ".idea"
            | ".vscode"
    )
}

pub fn collect_browsable_files(
    roots: &[(String, PathBuf)],
    max_files: usize,
) -> Vec<QuickOpenFile> {
    let mut files = Vec::new();
    if max_files == 0 {
        return files;
    }
    for (repo_name, root) in roots {
        if arbiter_workspace::is_home_root(root) {
            continue;
        }
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let name = entry.file_name();
                let path = entry.path();
                if file_type.is_dir() {
                    if !is_ignored_dir_name(&name.to_string_lossy()) {
                        dirs.push(path);
                    }
                } else if file_type.is_file()
                    && name != ".DS_Store"
                    && let Ok(relative) = path.strip_prefix(root)
                {
                    files.push(QuickOpenFile {
                        repo_name: repo_name.clone(),
                        rel_path: relative.to_string_lossy().replace('\\', "/"),
                        abs_path: path,
                    });
                    if files.len() == max_files {
                        return files;
                    }
                }
            }
        }
    }
    files
}

fn collect_scannable_files(
    dir: &Path,
    repo_root: &Path,
    repo_name: &str,
    filters: &[String],
    seen_canonical: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, String, PathBuf)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let in_home_root = arbiter_workspace::is_home_root(dir);
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !is_ignored_dir_name(&name)
                && (!in_home_root || !arbiter_workspace::is_protected_home_subdir(&p))
            {
                dirs.push(p);
            }
        } else if p.is_file() && name != ".DS_Store" && !is_image_preview_file(&p) {
            files.push(p);
        }
    }
    dirs.sort();
    files.sort();

    for p in files {
        let Ok(rel) = p.strip_prefix(repo_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if !matches_file_filter(repo_name, &rel_str, filters) {
            continue;
        }
        let Ok(meta) = fs::metadata(&p) else {
            continue;
        };
        if meta.len() == 0 || meta.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let canonical = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen_canonical.insert(canonical) {
            out.push((repo_name.to_string(), rel_str, p));
        }
    }
    for sub in dirs {
        collect_scannable_files(&sub, repo_root, repo_name, filters, seen_canonical, out);
    }
}

pub fn scan_workspace_text(
    roots: &[(String, PathBuf)],
    opts: &WorkspaceSearchOptions,
    max_matches: usize,
) -> Result<WorkspaceSearchSummary> {
    let re = build_search_regex(opts)?;
    let filters = parse_file_filters(&opts.file_filter);
    let mut seen_files = HashSet::new();
    let mut candidate_files = Vec::new();

    if !roots.is_empty()
        && roots
            .iter()
            .all(|(_, root_path)| arbiter_workspace::is_home_root(root_path))
    {
        bail!("当前目录为用户主目录，已禁止全盘文本扫描，请打开具体项目目录");
    }

    for (repo_name, root_path) in roots {
        if arbiter_workspace::is_home_root(root_path) {
            continue;
        }
        if root_path.is_dir() {
            collect_scannable_files(
                root_path,
                root_path,
                repo_name,
                &filters,
                &mut seen_files,
                &mut candidate_files,
            );
        }
    }

    let mut groups = Vec::new();
    let mut total_matches = 0usize;
    let mut truncated = false;

    for (repo_name, rel_path, abs_path) in candidate_files {
        if total_matches >= max_matches {
            truncated = true;
            break;
        }
        let Ok(bytes) = fs::read(&abs_path) else {
            continue;
        };
        if bytes.iter().take(8192).any(|&b| b == 0) {
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };

        let mut file_matches = Vec::new();
        let mut byte_offset = 0usize;
        for (line_idx, raw_line) in content.split_inclusive('\n').enumerate() {
            let trimmed_line = raw_line.trim_end_matches(['\r', '\n']);
            for m in re.find_iter(trimmed_line) {
                let col_char = trimmed_line[..m.start()].chars().count();
                let preview: String = trimmed_line.trim().chars().take(160).collect();
                file_matches.push(SearchMatchLine {
                    line_idx,
                    col_char,
                    match_start_byte: byte_offset + m.start(),
                    match_end_byte: byte_offset + m.end(),
                    line_preview: preview,
                });
                total_matches += 1;
                if total_matches >= max_matches {
                    truncated = true;
                    break;
                }
            }
            if truncated {
                break;
            }
            byte_offset += raw_line.len();
        }

        if !file_matches.is_empty() {
            groups.push(SearchFileGroup {
                repo_name,
                rel_path,
                abs_path,
                matches: file_matches,
            });
        }
    }

    let total_files = groups.len();
    Ok(WorkspaceSearchSummary {
        groups,
        total_files,
        total_matches,
        truncated,
    })
}

/// 在单个文件内执行精准单处替换或全文替换，并写回磁盘
pub fn replace_in_file(
    path: &Path,
    re: &Regex,
    replacement: &str,
    use_regex: bool,
    single_match_range: Option<(usize, usize)>,
) -> Result<(usize, String)> {
    let original =
        fs::read_to_string(path).with_context(|| format!("读取文件失败: {}", path.display()))?;

    if let Some((start, end)) = single_match_range {
        if start > end
            || end > original.len()
            || !original.is_char_boundary(start)
            || !original.is_char_boundary(end)
        {
            bail!("文件内容已变化，匹配位置失效，请重新搜索");
        }
        let slice = &original[start..end];
        if re
            .find(slice)
            .is_none_or(|m| m.start() != 0 || m.end() != slice.len())
        {
            bail!("目标内容已修改，请重新搜索后再替换");
        }
        let replaced_fragment = if use_regex {
            re.replace(slice, replacement).into_owned()
        } else {
            replacement.to_string()
        };
        let mut next = String::with_capacity(original.len() + replaced_fragment.len());
        next.push_str(&original[..start]);
        next.push_str(&replaced_fragment);
        next.push_str(&original[end..]);
        fs::write(path, &next).with_context(|| format!("写入文件失败: {}", path.display()))?;
        return Ok((1, next));
    }

    let count = re.find_iter(&original).count();
    if count == 0 {
        return Ok((0, original));
    }
    let next = if use_regex {
        re.replace_all(&original, replacement).into_owned()
    } else {
        re.replace_all(&original, NoExpand(replacement))
            .into_owned()
    };
    fs::write(path, &next).with_context(|| format!("写入文件失败: {}", path.display()))?;
    Ok((count, next))
}

fn option_toggle_btn(
    id: &'static str,
    label: &'static str,
    tip: &'static str,
    active: bool,
    theme: &gpui_kit::component::Theme,
    on_click: impl Fn(&mut ArbiterApp, &ClickEvent, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(24.))
        .px_1p5()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .border_1()
        .border_color(if active { theme.primary } else { theme.border })
        .bg(if active {
            theme.primary.opacity(0.14)
        } else {
            theme.background
        })
        .text_xs()
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            theme.primary
        } else {
            theme.muted_foreground
        })
        .hover(|s| s.bg(theme.accent))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .child(label)
        .on_click(cx.listener(on_click))
}

/// 渲染 Spotlight 弹窗内的「全文搜索与替换」面板
pub fn render_workspace_search_modal_pane(
    app: &mut ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let has_matches = app
        .ws_search_summary
        .as_ref()
        .is_some_and(|s| s.total_matches > 0);
    let total_files = app
        .ws_search_summary
        .as_ref()
        .map(|s| s.total_files)
        .unwrap_or(0);
    let total_matches = app
        .ws_search_summary
        .as_ref()
        .map(|s| s.total_matches)
        .unwrap_or(0);

    let mut left_pane = v_flex()
        .size_full()
        .overflow_hidden()
        .gap_2()
        .when_some(app.ws_search_summary.as_ref(), |el, sum| {
            let stat = if sum.truncated {
                format!("共命中 {} 处+（分布在 {} 个文件）", sum.total_matches, sum.total_files)
            } else {
                format!("共命中 {} 处（分布在 {} 个文件）", sum.total_matches, sum.total_files)
            };
            el.child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(stat),
            )
        })
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.ws_search_query_input).small()),
                )
                .child(option_toggle_btn(
                    "ws-sr-case",
                    "Aa",
                    "区分大小写",
                    app.ws_search_case_sensitive,
                    &theme,
                    |this, _, _, cx| {
                        this.ws_search_case_sensitive = !this.ws_search_case_sensitive;
                        if !this.ws_search_query_input.read(cx).value().is_empty() {
                            this.run_workspace_text_search(cx);
                        } else {
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .child(option_toggle_btn(
                    "ws-sr-word",
                    "ab",
                    "全词匹配",
                    app.ws_search_whole_word,
                    &theme,
                    |this, _, _, cx| {
                        this.ws_search_whole_word = !this.ws_search_whole_word;
                        if !this.ws_search_query_input.read(cx).value().is_empty() {
                            this.run_workspace_text_search(cx);
                        } else {
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .child(option_toggle_btn(
                    "ws-sr-regex",
                    ".*",
                    "正则表达式",
                    app.ws_search_use_regex,
                    &theme,
                    |this, _, _, cx| {
                        this.ws_search_use_regex = !this.ws_search_use_regex;
                        if !this.ws_search_query_input.read(cx).value().is_empty() {
                            this.run_workspace_text_search(cx);
                        } else {
                            cx.notify();
                        }
                    },
                    cx,
                )),
        )
        .child(
            h_flex().gap_1().items_center().child(
                div()
                    .flex_1()
                    .child(Input::new(&app.ws_search_replace_input).small()),
            ),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .child(Input::new(&app.ws_search_filter_input).small()),
                )
                .child(
                    Button::new("ws-sr-search-btn")
                        .primary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Search)
                        .label(if app.ws_search_loading {
                            "搜索中"
                        } else {
                            "搜索"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.run_workspace_text_search(cx);
                        })),
                )
                .when(has_matches, |el| {
                    el.child(
                        Button::new("ws-sr-replace-all-btn")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::ReplaceAll)
                            .label("全部替换")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.ws_replace_confirm_pending = true;
                                cx.notify();
                            })),
                    )
                }),
        );

    if app.ws_replace_confirm_pending && has_matches {
        let rep_text = app.ws_search_replace_input.read(cx).value().to_string();
        let rep_preview = if rep_text.is_empty() {
            "<空字符串>".to_string()
        } else {
            rep_text
        };
        let warn = ui_tokens::semantic_warning(&theme);
        left_pane = left_pane.child(
            v_flex()
                .p_2()
                .gap_1p5()
                .rounded_md()
                .bg(ui_tokens::banner_warning_bg(&theme))
                .border_1()
                .border_color(warn.opacity(0.35))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format!(
                            "确认在 {total_files} 个文件中将 {total_matches} 处匹配替换为「{rep_preview}」？"
                        )),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .justify_end()
                        .child(
                            Button::new("ws-sr-cancel-replace-all")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("取消")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ws_replace_confirm_pending = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ws-sr-confirm-replace-all")
                                .primary()
                                .with_size(Size::XSmall)
                                .label("确认全部替换")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_replace_all_in_workspace(window, cx);
                                })),
                        ),
                ),
        );
    }

    let mut results_scroll = v_flex()
        .id("ws-search-results-scroll")
        .flex_1()
        .min_h(px(120.))
        .overflow_y_scroll()
        .gap_1p5()
        .p_1p5()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border);

    if app.ws_search_loading {
        results_scroll = results_scroll.child(
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("正在扫描工作区文本文件..."),
        );
    } else if let Some(summary) = app.ws_search_summary.clone() {
        if summary.groups.is_empty() {
            results_scroll = results_scroll.child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("未找到匹配的内容"),
            );
        } else {
            for (g_idx, grp) in summary.groups.iter().enumerate() {
                let collapse_key = format!("ws-sr:{}", grp.abs_path.display());
                let is_collapsed = app.collapsed_groups.contains(&collapse_key);
                let key_toggle = collapse_key.clone();
                let abs_replace_file = grp.abs_path.clone();
                let full_label = format!("[{}] {}", grp.repo_name, grp.rel_path);
                let file_tip = grp.abs_path.display().to_string();

                let mut grp_card = v_flex().flex_shrink_0().gap_0p5().child(
                    h_flex()
                        .id(SharedString::from(format!("ws-sr-file-{g_idx}")))
                        .h(px(26.))
                        .px_1p5()
                        .gap_1()
                        .items_center()
                        .justify_between()
                        .rounded_sm()
                        .cursor_pointer()
                        .bg(ui_tokens::card_surface_bg(&theme))
                        .hover(|s| s.bg(theme.accent.opacity(0.65)))
                        .tooltip(move |window, cx| Tooltip::new(file_tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.collapsed_groups.remove(&key_toggle) {
                                this.collapsed_groups.insert(key_toggle.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1()
                                .items_center()
                                .child(
                                    Icon::new(if is_collapsed {
                                        LucideIcon::ChevronRight
                                    } else {
                                        LucideIcon::ChevronDown
                                    })
                                    .size(px(12.))
                                    .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(full_label),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1()
                                        .rounded(px(4.))
                                        .bg(theme.primary.opacity(0.12))
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .child(format!("{}", grp.matches.len())),
                                ),
                        )
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ws-sr-rep-file-{g_idx}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ReplaceAll)
                                    .tooltip("替换此文件内全部匹配")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.replace_file_matches_action(
                                            abs_replace_file.clone(),
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        ),
                );

                if !is_collapsed {
                    for (m_idx, item) in grp.matches.iter().enumerate() {
                        let abs_jump = grp.abs_path.clone();
                        let abs_rep = grp.abs_path.clone();
                        let line_u32 = item.line_idx as u32;
                        let col_u32 = item.col_char as u32;
                        let start_b = item.match_start_byte;
                        let end_b = item.match_end_byte;
                        grp_card = grp_card.child(
                            h_flex()
                                .id(SharedString::from(format!("ws-sr-hit-{g_idx}-{m_idx}")))
                                .pl_4()
                                .pr_1()
                                .py_0p5()
                                .gap_1p5()
                                .items_center()
                                .justify_between()
                                .rounded_sm()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.accent.opacity(0.55)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.jump_to_file_location(
                                        &abs_jump, line_u32, col_u32, window, cx,
                                    );
                                }))
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .gap_1p5()
                                        .items_center()
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("L{}", item.line_idx + 1)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .font_family("Menlo")
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .truncate()
                                                .child(item.line_preview.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "ws-sr-rep-one-{g_idx}-{m_idx}"
                                            )))
                                            .ghost()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::Replace)
                                            .tooltip("替换此处匹配")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.replace_single_match_action(
                                                    abs_rep.clone(),
                                                    start_b,
                                                    end_b,
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        ),
                                ),
                        );
                    }
                }

                results_scroll = results_scroll.child(grp_card);
            }
        }
    } else {
        results_scroll = results_scroll.child(
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("输入关键词并按回车搜索当前工作区可编辑文本文件；点击结果跳转定位，或直接单处/全局替换。"),
        );
    }

    left_pane.child(results_scroll).into_any_element()
}
