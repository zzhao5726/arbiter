use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use arbiter_index::{
    GlobalLspConfig, JavaBackendKind, LanguageProbeStatus, LspInstallAction, LspInstallSource,
    LspKey, LspLangId, LspPhase, LspStatusSnapshot, MultiLspConfig, detect_install_source_for_path,
    detect_lsp_language_id, probe_all_lsp_languages, resolve_effective_java_runtimes,
    resolve_jdtls_uninstall_cmd, save_multi_lsp_config,
};
use arbiter_workspace::arbiter_home;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::modals::{render_box_resize_grip, render_modern_checkbox};
use crate::state::{ArbiterApp, OpenFileKind};
use crate::ui_tokens;

const MAX_STDERR_DIAG_LINES: usize = 200;

fn expanded_lsp_langs() -> &'static Mutex<HashSet<LspLangId>> {
    static EXPANDED: OnceLock<Mutex<HashSet<LspLangId>>> = OnceLock::new();
    EXPANDED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn is_lang_advanced_expanded(lang: LspLangId) -> bool {
    expanded_lsp_langs()
        .lock()
        .map(|g| g.contains(&lang))
        .unwrap_or(false)
}

fn toggle_lang_advanced_expanded(lang: LspLangId) {
    if let Ok(mut guard) = expanded_lsp_langs().lock()
        && !guard.remove(&lang)
    {
        guard.insert(lang);
    }
}

fn install_source_color(source: LspInstallSource, theme: &Theme) -> Hsla {
    match source {
        LspInstallSource::ArbiterManaged => theme.primary,
        LspInstallSource::Homebrew | LspInstallSource::Rustup => ui_tokens::semantic_info(theme),
        LspInstallSource::SystemExternal => ui_tokens::semantic_warning(theme),
        LspInstallSource::NotInstalled => theme.muted_foreground,
    }
}

fn parse_root_markers(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let trimmed = part.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn phase_display(phase: &LspPhase, attaching: bool, theme: &Theme) -> (String, Hsla) {
    match phase {
        LspPhase::Error { .. } => ("异常".to_string(), ui_tokens::semantic_danger(theme)),
        LspPhase::Indexing { percent, .. } => {
            let text = match percent {
                Some(p) => format!("索引 {p}%"),
                None => "索引中".to_string(),
            };
            (text, ui_tokens::semantic_warning(theme))
        }
        LspPhase::Starting => ("启动中".to_string(), ui_tokens::semantic_warning(theme)),
        LspPhase::Ready => ("就绪".to_string(), ui_tokens::semantic_success(theme)),
        LspPhase::Idle if attaching => ("启动中".to_string(), ui_tokens::semantic_warning(theme)),
        LspPhase::Idle => ("休眠".to_string(), theme.muted_foreground),
    }
}

fn phase_priority(phase: &LspPhase) -> u8 {
    match phase {
        LspPhase::Error { .. } => 4,
        LspPhase::Indexing { .. } => 3,
        LspPhase::Starting => 2,
        LspPhase::Ready => 1,
        LspPhase::Idle => 0,
    }
}

fn phase_detail_text(phase: &LspPhase) -> String {
    match phase {
        LspPhase::Idle => "未启动（闲置休眠）".to_string(),
        LspPhase::Starting => "正在初始化语言服务器...".to_string(),
        LspPhase::Indexing { title, percent } => match (title.trim().is_empty(), percent) {
            (false, Some(p)) => format!("{title} ({p}%)"),
            (false, None) => title.clone(),
            (true, Some(p)) => format!("正在索引 ({p}%)"),
            (true, None) => "正在建立语义索引...".to_string(),
        },
        LspPhase::Ready => "语义引擎已就绪".to_string(),
        LspPhase::Error { message } => format!("异常: {message}"),
    }
}

fn active_file_lsp_status(app: &ArbiterApp) -> Option<LspStatusSnapshot> {
    if app.current_virtual_uri.is_some() {
        return None;
    }
    let cf = app.current_file.as_deref()?;
    let roots = app.all_workspace_roots_for_lsp();
    app.lsp.status_for_file(cf, &roots)
}

fn pick_summary_lsp_status(app: &ArbiterApp) -> Option<LspStatusSnapshot> {
    if let Some(snap) = active_file_lsp_status(app) {
        return Some(snap);
    }
    let all = app.lsp.all_statuses();
    all.into_iter()
        .max_by(|a, b| {
            phase_priority(&a.phase)
                .cmp(&phase_priority(&b.phase))
                .then_with(|| a.last_used_secs.cmp(&b.last_used_secs))
        })
}

fn select_diagnostic_snapshot(app: &ArbiterApp) -> Option<LspStatusSnapshot> {
    if let Some(active) = active_file_lsp_status(app)
        && (matches!(active.phase, LspPhase::Error { .. }) || !active.recent_stderr.is_empty())
    {
        return Some(active);
    }
    let all = app.lsp.all_statuses();
    all.iter()
        .filter(|s| matches!(s.phase, LspPhase::Error { .. }))
        .max_by_key(|s| (s.recent_stderr.len(), s.last_used_secs))
        .cloned()
        .or_else(|| {
            all.iter()
                .filter(|s| !s.recent_stderr.is_empty())
                .max_by_key(|s| s.last_used_secs)
                .cloned()
        })
        .or_else(|| all.into_iter().max_by_key(|s| s.last_used_secs))
}

fn format_diag_log_text(snap: &LspStatusSnapshot) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "[{} · {}] root={} phase={}",
        snap.key.lang_id.display_name(),
        snap.server_label,
        snap.key.repo_root.display(),
        phase_detail_text(&snap.phase)
    ));
    if let LspPhase::Error { message } = &snap.phase {
        lines.push(format!("ERROR: {message}"));
    }
    let total = snap.recent_stderr.len();
    let start = total.saturating_sub(MAX_STDERR_DIAG_LINES);
    for line in &snap.recent_stderr[start..] {
        lines.push(line.clone());
    }
    lines.join("\n")
}

fn install_suggestion_for_lang(lang: LspLangId) -> &'static str {
    match lang {
        LspLangId::Java => "在上方点击「一键安装」jdtls 与 JDK 21，或选择本机已有路径",
        LspLangId::Go => "go install golang.org/x/tools/gopls@latest",
        LspLangId::Cpp => "brew install llvm  # 或 apt install clangd",
        LspLangId::Php => "npm i -g intelephense  # 或 composer global require phpactor/phpactor",
        LspLangId::TypeScript => "npm i -g @vtsls/language-server  # 或 typescript-language-server",
        LspLangId::Vue => "npm i -g @vue/language-server",
        LspLangId::Python => "pip install basedpyright  # 或 npm i -g pyright",
        LspLangId::Rust => "rustup component add rust-analyzer",
    }
}

fn parse_cli_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                if ch == '\\'
                    && let Some(&next) = chars.peek()
                    && (next == '"' || next == '\'' || next == '\\')
                {
                    cur.push(chars.next().unwrap_or(ch));
                } else {
                    cur.push(ch);
                }
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn short_root_label(root: &Path) -> String {
    root.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| root.display().to_string())
}

fn synced_multi_lsp_config(app: &ArbiterApp) -> MultiLspConfig {
    let mut cfg = app.multi_lsp_config.clone();
    cfg.java.java_home = app.java_lsp_config.selected_java_home.clone();
    cfg.java.jdtls_bin = app.java_lsp_config.selected_jdtls_bin.clone();
    cfg
}

/// 顶部工具栏实时 LSP 阶段徽章（点击展开快捷操作菜单）
pub fn render_lsp_toolbar_badge(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let snap = pick_summary_lsp_status(app);
    let active_pool_count = app
        .lsp
        .all_statuses()
        .into_iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle))
        .count();

    let (badge_label, dot_color, tip_text) = if let Some(st) = &snap {
        let attaching_here = app.lsp_attaching && matches!(st.phase, LspPhase::Idle);
        let (phase_text, color) = phase_display(&st.phase, attaching_here, theme);
        let label = format!(
            "{} · {} · {phase_text}",
            st.key.lang_id.display_name(),
            st.server_label
        );
        let detail = phase_detail_text(&st.phase);
        let tip = format!(
            "{} ({}) · {detail} · 活跃实例 {active_pool_count}/{} · 点击打开 LSP 快捷菜单",
            st.key.lang_id.display_name(),
            st.key.repo_root.display(),
            app.multi_lsp_config.global.max_active_servers
        );
        (label, color, tip)
    } else if app.lsp_attaching {
        (
            "LSP · 启动中".to_string(),
            ui_tokens::semantic_warning(theme),
            "正在启动外部语言服务器...".to_string(),
        )
    } else {
        (
            "LSP · 休眠".to_string(),
            theme.muted_foreground,
            "当前默认使用超低内存多语言 AST 轻索引 · 点击打开 LSP 快捷菜单".to_string(),
        )
    };

    let menu_open = app.lsp_toolbar_menu_open;
    let border_col = if menu_open {
        theme.primary
    } else {
        theme.border
    };
    let bg_col = if menu_open {
        theme.primary.opacity(0.12)
    } else {
        theme.background
    };

    h_flex()
        .id("code-lsp-toolbar-badge")
        .h(px(24.))
        .px_2()
        .gap_1p5()
        .items_center()
        .rounded(px(ui_tokens::RADIUS_SM))
        .cursor_pointer()
        .border_1()
        .border_color(border_col)
        .bg(bg_col)
        .hover(|s| s.bg(theme.accent.opacity(0.45)))
        .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
        .on_click(cx.listener(|this, _, _, cx| {
            this.lsp_toolbar_menu_open = !this.lsp_toolbar_menu_open;
            cx.notify();
        }))
        .child(
            div()
                .w(px(7.))
                .h(px(7.))
                .rounded_full()
                .flex_shrink_0()
                .bg(dot_color),
        )
        .child(
            Icon::new(LucideIcon::Cpu)
                .size(px(12.))
                .text_color(dot_color),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .child(badge_label),
        )
        .child(
            Icon::new(LucideIcon::ChevronDown)
                .size(px(11.))
                .text_color(theme.muted_foreground),
        )
        .into_any_element()
}

/// 顶部工具栏 LSP 快捷菜单浮层（供 `main.rs` 顶层或就近 `deferred` 渲染）
pub fn render_lsp_toolbar_popover(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> Option<AnyElement> {
    if !app.lsp_toolbar_menu_open {
        return None;
    }

    let active_snap = active_file_lsp_status(app);
    let active_running = app.current_file.as_deref().is_some_and(|cf| {
        if app.current_virtual_uri.is_some() {
            return false;
        }
        let roots = app.all_workspace_roots_for_lsp();
        app.lsp.active_client_for_file(cf, &roots).is_some()
    });
    let has_resolvable_active = active_snap.is_some();

    let all_statuses = app.lsp.all_statuses();
    let max_active = app.multi_lsp_config.global.max_active_servers;
    let active_count = all_statuses
        .iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle))
        .count();

    let header_subtitle = if let Some(st) = &active_snap {
        let (phase_text, _) = phase_display(&st.phase, app.lsp_attaching, theme);
        format!(
            "{} · {} · {} ({})",
            st.key.lang_id.display_name(),
            st.server_label,
            phase_text,
            short_root_label(&st.key.repo_root)
        )
    } else if app.current_virtual_uri.is_some() {
        "当前为三方库只读虚拟源码".to_string()
    } else {
        "当前文件未关联外部 LSP（轻索引运行中）".to_string()
    };

    let mut backend_row = h_flex().gap_1().flex_wrap();
    for (idx, kind) in JavaBackendKind::all().iter().copied().enumerate() {
        let selected = app.multi_lsp_config.java.backend == kind;
        backend_row = backend_row.child(
            div()
                .id(("lsp-popover-java-backend", idx))
                .px_2()
                .py_1()
                .rounded(px(ui_tokens::RADIUS_SM))
                .cursor_pointer()
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border
                })
                .bg(if selected {
                    theme.primary.opacity(0.14)
                } else {
                    theme.background
                })
                .hover(|s| s.bg(theme.accent.opacity(0.4)))
                .text_xs()
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if selected {
                    theme.primary
                } else {
                    theme.foreground
                })
                .child(kind.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_java_lsp_backend(kind, cx);
                })),
        );
    }

    let mut pool_list = v_flex()
        .id("lsp-popover-pool-scroll")
        .max_h(px(170.))
        .overflow_y_scroll()
        .gap_1();

    if all_statuses.is_empty() {
        pool_list = pool_list.child(
            div()
                .px_2()
                .py_1p5()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(theme.background)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无运行中或报错的 LSP 实例（当前由轻索引驱动）"),
        );
    } else {
        for (idx, st) in all_statuses.iter().enumerate() {
            let (phase_text, phase_color) = phase_display(&st.phase, false, theme);
            let stop_key = st.key.clone();
            let can_stop = !matches!(st.phase, LspPhase::Idle);
            pool_list = pool_list.child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border.opacity(0.7))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(phase_color),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(format!(
                                                "{} · {} ({phase_text})",
                                                st.key.lang_id.display_name(),
                                                st.server_label
                                            )),
                                    )
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(format!(
                                                "{} · {} 文档",
                                                short_root_label(&st.key.repo_root),
                                                st.opened_doc_count
                                            )),
                                    ),
                            ),
                    )
                    .when(can_stop, |el| {
                        el.child(
                            Button::new(SharedString::from(format!(
                                "lsp-popover-stop-item-{idx}"
                            )))
                            .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .tooltip("停止该 LSP 实例以释放内存")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let lsp = this.lsp.clone();
                                    let key_to_stop = stop_key.clone();
                                    let lang_name = key_to_stop.lang_id.display_name();
                                    cx.spawn(async move |this, cx| {
                                        cx.background_executor()
                                            .spawn(async move {
                                                lsp.stop_key(&key_to_stop).await;
                                            })
                                            .await;
                                        let _ = this.update(cx, |app, cx| {
                                            app.set_notice(
                                                false,
                                                format!("已停止 {lang_name} LSP 实例"),
                                                cx,
                                            );
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                })),
                        )
                    }),
            );
        }
    }

    let panel = v_flex()
        .id("lsp-toolbar-popover-card")
        .occlude()
        .w(px(370.))
        .p_3()
        .gap_2p5()
        .rounded_lg()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .justify_between()
                .items_start()
                .gap_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("多语言 LSP 控制台"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(header_subtitle),
                        ),
                )
                .child(
                    Button::new("lsp-popover-close")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::X)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lsp_toolbar_menu_open = false;
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_1p5()
                .child(
                    Button::new("lsp-popover-toggle-active")
                        .with_size(Size::XSmall)
                        .disabled(!has_resolvable_active || app.lsp_attaching)
                        .when(active_running, |b| b.secondary())
                        .when(!active_running, |b| b.primary())
                        .icon(if active_running {
                            LucideIcon::Minus
                        } else {
                            LucideIcon::Play
                        })
                        .label(if active_running {
                            "停止当前 LSP"
                        } else {
                            "启动当前 LSP"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lsp_toolbar_menu_open = false;
                            this.start_or_stop_lsp_for_active_file(cx);
                        })),
                )
                .child(
                    Button::new("lsp-popover-restart-active")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(!has_resolvable_active || app.lsp_attaching)
                        .icon(LucideIcon::RotateCw)
                        .label("重启当前 LSP")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lsp_toolbar_menu_open = false;
                            this.restart_lsp_for_active_file(cx);
                        })),
                ),
        )
        .child(
            v_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child("Java 语言服务器后端"),
                )
                .child(backend_row),
        )
        .child(
            v_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("LSP 会话池状态"),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("活跃 {active_count} / 上限 {max_active}")),
                        ),
                )
                .child(pool_list),
        )
        .child(
            h_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .justify_between()
                .items_center()
                .gap_1p5()
                .child(
                    Button::new("lsp-popover-open-diag")
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Terminal)
                        .label("展开诊断日志")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.lsp_toolbar_menu_open = false;
                            this.lsp_diag_expanded = true;
                            this.open_lsp_settings(window, cx);
                        })),
                )
                .child(
                    Button::new("lsp-popover-open-settings")
                        .secondary()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Settings)
                        .label("多语言 LSP 设置")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.lsp_toolbar_menu_open = false;
                            this.open_lsp_settings(window, cx);
                        })),
                ),
        );

    Some(
        deferred(
            div()
                .id("lsp-toolbar-popover-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.lsp_toolbar_menu_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(82.))
                        .right(px(16.))
                        .child(panel),
                ),
        )
        .with_priority(9)
        .into_any_element(),
    )
}

fn render_toggle_chip(
    id: impl Into<ElementId>,
    checked: bool,
    label: &'static str,
    theme: &Theme,
    on_click: impl Fn(&mut ArbiterApp, &ClickEvent, &mut Window, &mut Context<ArbiterApp>) + 'static,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    h_flex()
        .id(id)
        .px_2()
        .py_1()
        .gap_1p5()
        .items_center()
        .rounded(px(ui_tokens::RADIUS_SM))
        .cursor_pointer()
        .border_1()
        .border_color(if checked {
            theme.primary.opacity(0.55)
        } else {
            theme.border
        })
        .bg(if checked {
            theme.primary.opacity(0.1)
        } else {
            theme.background
        })
        .hover(|s| s.bg(theme.accent.opacity(0.35)))
        .on_click(cx.listener(on_click))
        .child(render_modern_checkbox(checked, theme))
        .child(
            div()
                .text_xs()
                .text_color(theme.foreground)
                .child(label),
        )
        .into_any_element()
}

fn render_java_section(
    app: &ArbiterApp,
    probe: Option<&LanguageProbeStatus>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let status = app.java_lsp_status.clone().unwrap_or_default();
    let cfg = &app.java_lsp_config;
    let multi_java = &app.multi_lsp_config.java;
    let busy = app.lsp_task_busy.is_some();
    let jdtls_eff = status.effective_jdtls.clone();
    let jdtls_installed = jdtls_eff.is_some();
    let jdk_eff = status.effective_jdk.clone();
    let jdk_ready = status.jdk_ready_for_jdtls;
    let adv_expanded = is_lang_advanced_expanded(LspLangId::Java);

    let ok_color = ui_tokens::semantic_success(theme);
    let warn_color = ui_tokens::semantic_warning(theme);
    let jdtls_badge = match &jdtls_eff {
        Some(d) => match &d.version {
            Some(v) => format!("jdtls {v}"),
            None => "jdtls 已就绪".to_string(),
        },
        None => "jdtls 未安装".to_string(),
    };
    let jdk_badge = match &jdk_eff {
        Some(j) if j.jdtls_compatible => format!("JDK {} (兼容)", j.major),
        Some(j) => format!("JDK {} (需 21+)", j.major),
        None => "未检测到 JDK".to_string(),
    };
    let jdtls_can_uninstall = jdtls_eff.as_ref().is_some_and(|eff| {
        let (_, can) = detect_install_source_for_path(
            &arbiter_home(),
            LspLangId::Java,
            Some(&eff.bin_path),
            Some(&status),
        );
        can && resolve_jdtls_uninstall_cmd(&arbiter_home(), &status).is_ok()
    });

    let mut box_view = v_flex()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .id("multi-lsp-toggle-java")
                                .gap_1p5()
                                .items_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_lang_lsp_enabled(LspLangId::Java, cx);
                                }))
                                .child(render_modern_checkbox(multi_java.enabled, theme))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("Java 语义引擎"),
                                ),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(if jdtls_installed {
                                    ok_color.opacity(0.14)
                                } else {
                                    warn_color.opacity(0.14)
                                })
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if jdtls_installed {
                                    ok_color
                                } else {
                                    warn_color
                                })
                                .child(jdtls_badge),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(if jdk_ready {
                                    ok_color.opacity(0.14)
                                } else {
                                    warn_color.opacity(0.14)
                                })
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(if jdk_ready {
                                    ok_color
                                } else {
                                    warn_color
                                })
                                .child(jdk_badge),
                        )
                        .when_some(probe, |el, p| {
                            let src_col = install_source_color(p.install_source, theme);
                            let col = if p.installed { ok_color } else { warn_color };
                            el.child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(src_col.opacity(0.14))
                                    .text_xs()
                                    .text_color(src_col)
                                    .child(p.install_source.label()),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(col.opacity(0.12))
                                    .text_xs()
                                    .text_color(col)
                                    .child(format!("后端: {}", p.backend_label)),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("java-lsp-recheck")
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(app.java_lsp_checking || busy)
                                .icon(LucideIcon::RefreshCw)
                                .label(if app.java_lsp_checking {
                                    "检测中"
                                } else {
                                    "重新检测"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_java_lsp_status(cx);
                                    this.refresh_multi_lsp_probes(cx);
                                })),
                        )
                        .child(
                            Button::new("java-lsp-adv-toggle")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(if adv_expanded {
                                    LucideIcon::ChevronDown
                                } else {
                                    LucideIcon::ChevronRight
                                })
                                .label("高级配置")
                                .on_click(cx.listener(|_, _, _, cx| {
                                    toggle_lang_advanced_expanded(LspLangId::Java);
                                    cx.notify();
                                })),
                        ),
                ),
        );

    // 4 种 Java 后端切换按钮
    let mut backend_btns = h_flex().gap_1().flex_wrap().items_center().child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("后端引擎:"),
    );
    for (idx, kind) in JavaBackendKind::all().iter().copied().enumerate() {
        let active = multi_java.backend == kind;
        backend_btns = backend_btns.child(
            div()
                .id(("java-backend-btn", idx))
                .px_2()
                .py_0p5()
                .rounded(px(5.))
                .cursor_pointer()
                .border_1()
                .border_color(if active { theme.primary } else { theme.border })
                .bg(if active {
                    theme.primary.opacity(0.14)
                } else {
                    ui_tokens::card_surface_bg(theme)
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
                    theme.foreground
                })
                .child(kind.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.switch_java_lsp_backend(kind, cx);
                })),
        );
    }
    box_view = box_view.child(backend_btns);

    // Java 调优开关项
    box_view = box_view.child(
        h_flex()
            .gap_1p5()
            .flex_wrap()
            .child(render_toggle_chip(
                "java-opt-lombok",
                multi_java.lombok_enabled,
                "启用 Lombok (-javaagent)",
                theme,
                |this, _, _, cx| this.toggle_java_lsp_option("lombok_enabled", cx),
                cx,
            ))
            .child(render_toggle_chip(
                "java-opt-shared-index",
                multi_java.shared_index_enabled,
                "全局共享索引",
                theme,
                |this, _, _, cx| this.toggle_java_lsp_option("shared_index_enabled", cx),
                cx,
            ))
            .child(render_toggle_chip(
                "java-opt-autobuild",
                multi_java.autobuild_enabled,
                "自动构建 (autobuild)",
                theme,
                |this, _, _, cx| this.toggle_java_lsp_option("autobuild_enabled", cx),
                cx,
            ))
            .child(render_toggle_chip(
                "java-opt-maven-sources",
                multi_java.maven_download_sources,
                "下载 Maven 源码",
                theme,
                |this, _, _, cx| this.toggle_java_lsp_option("maven_download_sources", cx),
                cx,
            )),
    );

    // Lombok JAR 路径行
    let lombok_hint = probe
        .and_then(|p| p.lombok_jar.as_ref())
        .map(|p| format!("当前探测 Lombok: {}", p.display()))
        .unwrap_or_else(|| {
            "Lombok JAR 路径（留空自动探测 ~/.arbiter/tools/lombok 或 ~/.m2）".to_string()
        });
    box_view = box_view.child(
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .w(px(108.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Lombok JAR"),
                    )
                    .child(div().flex_1().child(Input::new(&app.lsp_lombok_jar_input).small()))
                    .child(
                        Button::new("java-lsp-save-lombok")
                            .secondary()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Save)
                            .label("保存配置")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_multi_lsp_config_from_ui(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .pl(px(114.))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(lombok_hint),
            ),
    );

    // jdtls 安装/升级/统一二次确认卸载/选择行
    box_view = box_view.child(
        h_flex()
            .pt_1p5()
            .border_t_1()
            .border_color(theme.border.opacity(0.6))
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(if let Some(d) = &jdtls_eff {
                                format!("jdtls ({})", d.source)
                            } else {
                                "jdtls (未安装)".to_string()
                            }),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(
                                jdtls_eff
                                    .as_ref()
                                    .map(|d| d.bin_path.display().to_string())
                                    .unwrap_or_else(|| {
                                        "点击右侧一键从 Eclipse 官方安装，或选择本机已安装路径"
                                            .to_string()
                                    }),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .items_center()
                    .when(!jdtls_installed, |el| {
                        el.child(
                            Button::new("java-jdtls-install")
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::Download)
                                .label("一键安装")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_java_lsp_action("install_jdtls", cx);
                                })),
                        )
                    })
                    .when(jdtls_installed, |el| {
                        el.child(
                            Button::new("java-jdtls-upgrade")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::CircleArrowUp)
                                .label("升级")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.run_java_lsp_action("upgrade_jdtls", cx);
                                })),
                        )
                        .when(jdtls_can_uninstall, |row| {
                            row.child(
                                Button::new("java-jdtls-uninstall")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::Trash)
                                    .label("卸载")
                                    .tooltip("卸载 jdtls（需二次确认）")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.request_lsp_uninstall(LspLangId::Java, cx);
                                    })),
                            )
                        })
                        .when(!jdtls_can_uninstall, |row| {
                            row.child(
                                Button::new("java-jdtls-external-readonly")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(true)
                                    .icon(LucideIcon::Trash)
                                    .label("外部已有")
                                    .tooltip("系统外部路径或自定义路径不受 Arbiter 托管，不支持自动卸载"),
                            )
                        })
                    })
                    .child(
                        Button::new("java-jdtls-pick")
                            .secondary()
                            .with_size(Size::XSmall)
                            .disabled(busy)
                            .icon(LucideIcon::FolderOpen)
                            .label("选择本地")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pick_local_jdtls_path(cx);
                            })),
                    )
                    .when(cfg.selected_jdtls_bin.is_some(), |el| {
                        el.child(
                            Button::new("java-jdtls-auto")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("自动")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.select_jdtls_bin_override(None, cx);
                                })),
                        )
                    }),
            ),
    );

    if status.detected_jdtls.len() > 1 {
        let mut jdtls_chips = h_flex().gap_1().flex_wrap();
        for (idx, item) in status.detected_jdtls.iter().enumerate() {
            let active = jdtls_eff
                .as_ref()
                .is_some_and(|e| e.bin_path == item.bin_path);
            let p_pick = item.bin_path.clone();
            let ver_s = item
                .version
                .as_deref()
                .map(|v| format!(" v{v}"))
                .unwrap_or_default();
            jdtls_chips = jdtls_chips.child(
                div()
                    .id(("java-jdtls-chip", idx))
                    .px_2()
                    .py_0p5()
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
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .child(format!(
                        "{}{ver_s} · {}",
                        item.source,
                        item.bin_path.display()
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_jdtls_bin_override(Some(p_pick.clone()), cx);
                    })),
            );
        }
        box_view = box_view.child(jdtls_chips);
    }

    // 块一：服务运行 JDK（需 ≥ 21）
    let danger_color = ui_tokens::semantic_danger(theme);
    let info_color = ui_tokens::semantic_info(theme);
    let compatible_jdks: Vec<_> = status
        .detected_jdks
        .iter()
        .filter(|j| j.jdtls_compatible)
        .collect();

    let mut server_jdk_box = v_flex()
        .pt_1p5()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
        .gap_1p5()
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child("服务运行 JDK（需 ≥ 21）"),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .rounded(px(4.))
                                        .bg(match &jdk_eff {
                                            Some(j) if j.jdtls_compatible => {
                                                ok_color.opacity(0.14)
                                            }
                                            Some(_) => danger_color.opacity(0.14),
                                            None => warn_color.opacity(0.14),
                                        })
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(match &jdk_eff {
                                            Some(j) if j.jdtls_compatible => ok_color,
                                            Some(_) => danger_color,
                                            None => warn_color,
                                        })
                                        .child(if let Some(j) = &jdk_eff {
                                            format!(
                                                "Java {} ({} · {})",
                                                j.major, j.version_str, j.source
                                            )
                                        } else {
                                            "未检测到 JDK 21+".to_string()
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(
                                    jdk_eff
                                        .as_ref()
                                        .map(|j| j.home.display().to_string())
                                        .unwrap_or_else(|| {
                                            "未找到服务端 JDK 21+，可点右侧一键安装 Temurin JDK 21 或浏览本地目录"
                                                .to_string()
                                        }),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .child({
                            let btn = Button::new("java-jdk21-install")
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::Download)
                                .label("一键安装 JDK 21");
                            let btn = if !jdk_ready {
                                btn.primary()
                            } else {
                                btn.secondary()
                            };
                            btn.on_click(cx.listener(|this, _, _, cx| {
                                this.run_java_lsp_action("install_jdk21", cx);
                            }))
                        })
                        .child(
                            Button::new("java-jdk-pick")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::FolderOpen)
                                .label("浏览本地")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pick_local_jdk_dir(cx);
                                })),
                        )
                        .when(cfg.selected_java_home.is_some(), |el| {
                            el.child(
                                Button::new("java-jdk-auto")
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .label("自动")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_java_home_override(None, cx);
                                    })),
                            )
                        }),
                ),
        );

    if let Some(j) = &jdk_eff
        && !j.jdtls_compatible
    {
        server_jdk_box = server_jdk_box.child(
            h_flex()
                .px_2()
                .py_1p5()
                .gap_1p5()
                .items_center()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::banner_danger_bg(theme))
                .border_1()
                .border_color(danger_color.opacity(0.4))
                .child(
                    Icon::new(LucideIcon::TriangleAlert)
                        .size(px(13.))
                        .text_color(danger_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(danger_color)
                        .child(format!(
                            "当前配置的服务运行 JDK {} ({}) 低于 jdtls 最低要求（需 ≥ 21），请切换到下方 JDK 21+、点击「自动」或一键安装 JDK 21。",
                            j.major,
                            j.home.display()
                        )),
                ),
        );
    }

    if !compatible_jdks.is_empty() {
        let mut jdk_chips = h_flex().gap_1().flex_wrap();
        for (idx, jdk) in compatible_jdks.iter().enumerate() {
            let active = jdk_eff.as_ref().is_some_and(|e| e.home == jdk.home);
            let p_pick = jdk.home.clone();
            let leaf = jdk
                .home
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let short_label = format!("Java {} ({} · {})", jdk.major, jdk.version_str, leaf);
            jdk_chips = jdk_chips.child(
                div()
                    .id(("java-jdk-chip", idx))
                    .px_2()
                    .py_0p5()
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
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.foreground
                    })
                    .child(short_label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_java_home_override(Some(p_pick.clone()), cx);
                    })),
            );
        }
        server_jdk_box = server_jdk_box.child(jdk_chips);
    } else {
        server_jdk_box = server_jdk_box.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("未探测到 JDK 21+，可点击右侧一键安装或浏览本地目录（JDK 8/11/17 请在下方项目运行时 JDK 池管理）"),
        );
    }
    box_view = box_view.child(server_jdk_box);

    // 块二：项目运行时 JDK 池 (java.configuration.runtimes)
    let effective_runtimes =
        resolve_effective_java_runtimes(multi_java, &status.detected_jdks, jdk_eff.as_ref());
    let active_manual_indices: HashSet<usize> = effective_runtimes
        .iter()
        .filter_map(|rt| rt.manual_index)
        .collect();
    let invalid_manual_runtimes: Vec<_> = multi_java
        .runtimes
        .iter()
        .enumerate()
        .filter(|(idx, _)| !active_manual_indices.contains(idx))
        .collect();

    let mut runtimes_box = v_flex()
        .pt_1p5()
        .border_t_1()
        .border_color(theme.border.opacity(0.6))
        .gap_1p5()
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("项目运行时 JDK 池 (java.configuration.runtimes)"),
                )
                .child(render_toggle_chip(
                    "java-auto-detect-runtimes",
                    multi_java.auto_detect_runtimes,
                    "自动探测本机 JDK",
                    theme,
                    |this, _, _, cx| this.toggle_java_auto_detect_runtimes(cx),
                    cx,
                )),
        );

    if effective_runtimes.is_empty() {
        runtimes_box = runtimes_box.child(
            div()
                .px_2()
                .py_1p5()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::card_surface_bg(theme))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无生效的项目运行时 JDK，可开启「自动探测本机 JDK」或通过下方输入框添加本地 JDK 目录。"),
        );
    } else {
        let mut rt_list = v_flex().gap_1();
        for rt in &effective_runtimes {
            let source_label = if rt.is_manual { "自定义" } else { "自动探测" };
            let source_color = if rt.is_manual {
                info_color
            } else {
                theme.muted_foreground
            };
            let mut row = h_flex()
                .px_2()
                .py_1()
                .gap_2()
                .justify_between()
                .items_center()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::card_surface_bg(theme))
                .border_1()
                .border_color(theme.border.opacity(0.65))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .flex_wrap()
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(rt.name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("JDK {} ({})", rt.major, rt.version_str)),
                                )
                                .child(
                                    div()
                                        .px_1p5()
                                        .rounded(px(4.))
                                        .bg(source_color.opacity(0.14))
                                        .text_xs()
                                        .text_color(source_color)
                                        .child(source_label),
                                )
                                .when(rt.default, |el| {
                                    el.child(
                                        div()
                                            .px_1p5()
                                            .rounded(px(4.))
                                            .bg(ok_color.opacity(0.14))
                                            .text_xs()
                                            .text_color(ok_color)
                                            .child("默认"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(rt.path.display().to_string()),
                        ),
                );

            if let Some(manual_idx) = rt.manual_index {
                row = row.child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .when(!rt.default, |el| {
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "java-rt-default-{manual_idx}"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("设默认")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_java_project_runtime_default(manual_idx, cx);
                                })),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "java-rt-remove-{manual_idx}"
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::Trash)
                            .label("删除")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_java_project_runtime(manual_idx, cx);
                            })),
                        ),
                );
            }
            rt_list = rt_list.child(row);
        }
        runtimes_box = runtimes_box.child(rt_list);
    }

    if !invalid_manual_runtimes.is_empty() {
        let mut invalid_list = v_flex().gap_1();
        for (idx, entry) in invalid_manual_runtimes {
            let entry_name = if entry.name.trim().is_empty() {
                "未命名 JDK".to_string()
            } else {
                entry.name.clone()
            };
            invalid_list = invalid_list.child(
                h_flex()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(ui_tokens::banner_danger_bg(theme))
                    .border_1()
                    .border_color(danger_color.opacity(0.35))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(entry_name),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .rounded(px(4.))
                                            .bg(danger_color.opacity(0.14))
                                            .text_xs()
                                            .text_color(danger_color)
                                            .child("路径失效"),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(entry.path.display().to_string()),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "java-rt-invalid-remove-{idx}"
                        )))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(LucideIcon::Trash)
                        .label("删除")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove_java_project_runtime(idx, cx);
                        })),
                    ),
            );
        }
        runtimes_box = runtimes_box.child(invalid_list);
    }

    runtimes_box = runtimes_box.child(
        h_flex()
            .gap_1p5()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&app.lsp_java_runtime_path_input).small()),
            )
            .child(
                Button::new("java-rt-add")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(busy)
                    .icon(LucideIcon::Plus)
                    .label("添加 JDK 目录")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_java_project_runtime_from_input(window, cx);
                    })),
            )
            .child(
                Button::new("java-rt-browse")
                    .secondary()
                    .with_size(Size::XSmall)
                    .disabled(busy)
                    .icon(LucideIcon::FolderOpen)
                    .label("浏览")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pick_local_java_runtime_dir(cx);
                    })),
            ),
    );
    box_view = box_view.child(runtimes_box);

    if adv_expanded {
        let markers_input = app.lsp_root_markers_inputs.get(&LspLangId::Java);
        box_view = box_view.child(
            v_flex()
                .pt_2()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .gap_1p5()
                .when_some(probe, |el, p| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("托管目录: {}", p.managed_dir.display())),
                    )
                })
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .w(px(108.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("自定义 Java 命令"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&app.lsp_java_custom_cmd_input).small()),
                        ),
                )
                .when_some(markers_input, |el, input| {
                    el.child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(108.))
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Root Markers"),
                            )
                            .child(div().flex_1().child(Input::new(input).small())),
                    )
                })
                .child(
                    h_flex()
                        .justify_end()
                        .gap_1p5()
                        .child(
                            Button::new("java-lsp-reset-auto")
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RotateCcw)
                                .label("恢复自动探测")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.reset_lsp_lang_to_auto_probe(LspLangId::Java, window, cx);
                                    this.restart_active_java_lsp_async(cx);
                                })),
                        )
                        .child(
                            Button::new("java-lsp-save-inputs")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Save)
                                .label("保存配置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_multi_lsp_config_from_ui(cx);
                                })),
                        ),
                ),
        );
    }

    box_view.into_any_element()
}

fn render_generic_lang_row(
    app: &ArbiterApp,
    lang: LspLangId,
    probe: Option<&LanguageProbeStatus>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let enabled = app.multi_lsp_config.is_lang_enabled(lang);
    let busy = app.lsp_task_busy.is_some();
    let adv_expanded = is_lang_advanced_expanded(lang);
    let ok_color = ui_tokens::semantic_success(theme);
    let warn_color = ui_tokens::semantic_warning(theme);

    let installed = probe.is_some_and(|p| p.installed);
    let can_uninstall = probe.is_some_and(|p| p.installed && p.can_uninstall);
    let source_badge = probe
        .map(|p| (p.install_source.label(), install_source_color(p.install_source, theme)))
        .unwrap_or(("待探测", theme.muted_foreground));
    let version_badge = probe
        .and_then(|p| p.version.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (status_text, status_color, detail_text) = match probe {
        Some(p) if p.installed => {
            let cmd_s = p
                .resolved_command
                .as_ref()
                .map(|c| c.display().to_string())
                .unwrap_or_else(|| p.detail.clone());
            let args_s = if p.effective_args.is_empty() {
                String::new()
            } else {
                format!(" {}", p.effective_args.join(" "))
            };
            (
                "已安装".to_string(),
                ok_color,
                format!("{cmd_s}{args_s}"),
            )
        }
        Some(p) => {
            let hint = if p.install_hint.trim().is_empty() {
                install_suggestion_for_lang(lang).to_string()
            } else {
                p.install_hint.clone()
            };
            (
                "未安装".to_string(),
                warn_color,
                format!("{} · {}", p.detail, hint),
            )
        }
        None => (
            "待探测".to_string(),
            theme.muted_foreground,
            format!("建议安装: {}", install_suggestion_for_lang(lang)),
        ),
    };

    let cmd_input = app.lsp_custom_cmd_inputs.get(&lang);
    let args_input = app.lsp_custom_args_inputs.get(&lang);
    let markers_input = app.lsp_root_markers_inputs.get(&lang);

    v_flex()
        .p_2p5()
        .gap_1p5()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(
                            h_flex()
                                .id(SharedString::from(format!(
                                    "multi-lsp-toggle-{}",
                                    lang.id_str()
                                )))
                                .gap_1p5()
                                .items_center()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_lang_lsp_enabled(lang, cx);
                                }))
                                .child(render_modern_checkbox(enabled, theme))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(lang.display_name()),
                                ),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(status_color.opacity(0.14))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(status_color)
                                .child(status_text),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(source_badge.1.opacity(0.14))
                                .text_xs()
                                .text_color(source_badge.1)
                                .child(source_badge.0),
                        )
                        .when_some(version_badge, |el, ver| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(ver),
                            )
                        })
                        .when(!enabled, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("已禁用"),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .when(!installed, |el| {
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "multi-lsp-install-{}",
                                    lang.id_str()
                                )))
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::Download)
                                .label("安装")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_lsp_install_action(
                                        lang,
                                        LspInstallAction::Install,
                                        cx,
                                    );
                                })),
                            )
                        })
                        .when(installed, |el| {
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "multi-lsp-upgrade-{}",
                                    lang.id_str()
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::CircleArrowUp)
                                .label("升级")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_lsp_install_action(
                                        lang,
                                        LspInstallAction::Upgrade,
                                        cx,
                                    );
                                })),
                            )
                            .when(can_uninstall, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "multi-lsp-uninstall-{}",
                                        lang.id_str()
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(busy)
                                    .icon(LucideIcon::Trash)
                                    .label("卸载")
                                    .tooltip("卸载该语言服务器（需二次确认）")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_lsp_uninstall(lang, cx);
                                    })),
                                )
                            })
                            .when(!can_uninstall, |row| {
                                row.child(
                                    Button::new(SharedString::from(format!(
                                        "multi-lsp-ext-{}",
                                        lang.id_str()
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .disabled(true)
                                    .icon(LucideIcon::Trash)
                                    .label("外部已有")
                                    .tooltip("系统外部路径或自定义路径不受 Arbiter 托管，不支持自动卸载"),
                                )
                            })
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "multi-lsp-adv-{}",
                                lang.id_str()
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(if adv_expanded {
                                LucideIcon::ChevronDown
                            } else {
                                LucideIcon::ChevronRight
                            })
                            .label("高级")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                toggle_lang_advanced_expanded(lang);
                                cx.notify();
                            })),
                        ),
                ),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(detail_text),
        )
        .when(adv_expanded, |el| {
            el.child(
                v_flex()
                    .pt_1p5()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.6))
                    .gap_1p5()
                    .when_some(probe, |col, p| {
                        col.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(format!("托管目录: {}", p.managed_dir.display())),
                        )
                    })
                    .when_some(cmd_input, |col, input| {
                        col.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(92.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("自定义命令"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                    .when_some(args_input, |col, input| {
                        col.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(92.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("启动参数"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                    .when_some(markers_input, |col, input| {
                        col.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(92.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Root Markers"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_1p5()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "multi-lsp-reset-{}",
                                    lang.id_str()
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RotateCcw)
                                .label("恢复自动探测")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.reset_lsp_lang_to_auto_probe(lang, window, cx);
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "multi-lsp-save-{}",
                                    lang.id_str()
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Save)
                                .label("保存")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_multi_lsp_config_from_ui(cx);
                                })),
                            ),
                    ),
            )
        })
        .into_any_element()
}

fn render_global_pool_section(
    app: &ArbiterApp,
    active_count: usize,
    ready_langs: usize,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let global = &app.multi_lsp_config.global;
    let max_active = global.max_active_servers;
    let idle_secs = global.idle_timeout_secs;
    let light_idle_secs = global.light_index_idle_timeout_secs;
    let busy = app.lsp_task_busy.is_some();
    let ok_color = ui_tokens::semantic_success(theme);

    v_flex()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .bg(ui_tokens::card_surface_bg(theme))
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .flex_wrap()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("全局会话池与内存调度"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("活跃 {active_count}/{max_active}")),
                        )
                        .when(!app.lsp_probe_statuses.is_empty(), |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .rounded(px(4.))
                                    .bg(ok_color.opacity(0.14))
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(ok_color)
                                    .child(format!(
                                        "已探测 {ready_langs}/{}",
                                        LspLangId::all().len()
                                    )),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Button::new("lsp-modal-reprobe-all")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(busy)
                                .icon(LucideIcon::RefreshCw)
                                .label("重新探测全部语言")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.refresh_multi_lsp_probes(cx);
                                    this.refresh_java_lsp_status(cx);
                                })),
                        )
                        .child(
                            Button::new("lsp-modal-save-all")
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Save)
                                .label("保存配置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_multi_lsp_config_from_ui(cx);
                                })),
                        ),
                ),
        )
        .child(
            h_flex()
                .gap_3()
                .flex_wrap()
                .items_center()
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("最大活跃数:"),
                        )
                        .child(
                            Button::new("lsp-global-max-dec")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(max_active <= 1)
                                .icon(LucideIcon::Minus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.max_active_servers =
                                                g.max_active_servers.saturating_sub(1).max(1);
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("{max_active}")),
                        )
                        .child(
                            Button::new("lsp-global-max-inc")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(max_active >= 8)
                                .icon(LucideIcon::Plus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.max_active_servers = (g.max_active_servers + 1).min(8);
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("空闲淘汰:"),
                        )
                        .child(
                            Button::new("lsp-global-idle-dec")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(idle_secs <= 60)
                                .icon(LucideIcon::Minus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.idle_timeout_secs =
                                                g.idle_timeout_secs.saturating_sub(60).max(60);
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("{idle_secs}s")),
                        )
                        .child(
                            Button::new("lsp-global-idle-inc")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(idle_secs >= 3600)
                                .icon(LucideIcon::Plus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.idle_timeout_secs =
                                                (g.idle_timeout_secs + 60).min(3600);
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("轻索引闲置释放:"),
                        )
                        .child(
                            Button::new("lsp-global-light-idle-dec")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(light_idle_secs <= 60)
                                .icon(LucideIcon::Minus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.light_index_idle_timeout_secs = g
                                                .light_index_idle_timeout_secs
                                                .saturating_sub(60)
                                                .max(60);
                                        },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .font_family("Menlo")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(format!("{light_idle_secs}s")),
                        )
                        .child(
                            Button::new("lsp-global-light-idle-inc")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(light_idle_secs >= 3600)
                                .icon(LucideIcon::Plus)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.update_global_lsp_config(
                                        |g| {
                                            g.light_index_idle_timeout_secs =
                                                (g.light_index_idle_timeout_secs + 60).min(3600);
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(render_toggle_chip(
                    "lsp-global-unload-light",
                    global.unload_light_index_when_lsp_ready,
                    "LSP 就绪自动释放轻量索引",
                    theme,
                    |this, _, _, cx| {
                        this.update_global_lsp_config(
                            |g| {
                                g.unload_light_index_when_lsp_ready =
                                    !g.unload_light_index_when_lsp_ready;
                            },
                            cx,
                        );
                    },
                    cx,
                )),
        )
        .into_any_element()
}

fn render_active_pool_section(
    app: &ArbiterApp,
    all_statuses: &[LspStatusSnapshot],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let active_snap = active_file_lsp_status(app);
    let active_running = app.current_file.as_deref().is_some_and(|cf| {
        if app.current_virtual_uri.is_some() {
            return false;
        }
        let roots = app.all_workspace_roots_for_lsp();
        app.lsp.active_client_for_file(cf, &roots).is_some()
    });
    let has_resolvable_active = active_snap.is_some();
    let active_count = all_statuses
        .iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle))
        .count();
    let max_active = app.multi_lsp_config.global.max_active_servers;

    let mut list = v_flex().gap_1();
    if all_statuses.is_empty() {
        list = list.child(
            div()
                .px_2()
                .py_1p5()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::card_surface_bg(theme))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无活跃或异常的 LSP 会话实例（当前由本地轻索引驱动）"),
        );
    } else {
        for (idx, st) in all_statuses.iter().enumerate() {
            let (phase_text, phase_color) = phase_display(&st.phase, false, theme);
            let can_stop = !matches!(st.phase, LspPhase::Idle);
            let stop_key = st.key.clone();
            let restart_key = st.key.clone();
            list = list.child(
                h_flex()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .bg(ui_tokens::card_surface_bg(theme))
                    .border_1()
                    .border_color(theme.border.opacity(0.7))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(7.))
                                    .h(px(7.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(phase_color),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(format!(
                                                "{} · {} ({phase_text})",
                                                st.key.lang_id.display_name(),
                                                st.server_label
                                            )),
                                    )
                                    .child(
                                        div()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(format!(
                                                "{} · {} 文档 · {}",
                                                short_root_label(&st.key.repo_root),
                                                st.opened_doc_count,
                                                phase_detail_text(&st.phase)
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "lsp-modal-restart-item-{idx}"
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::RotateCw)
                                .label("重启")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let lsp = this.lsp.clone();
                                    let key_to_restart = restart_key.clone();
                                    let lang_name = key_to_restart.lang_id.display_name();
                                    cx.spawn(async move |this, cx| {
                                        let res = cx
                                            .background_executor()
                                            .spawn(async move {
                                                lsp.restart_key(key_to_restart).await
                                            })
                                            .await;
                                        let _ = this.update(cx, |app, cx| {
                                            match res {
                                                Ok(client) => app.set_notice(
                                                    false,
                                                    format!(
                                                        "已重启 {lang_name} LSP ({})",
                                                        client.server_label()
                                                    ),
                                                    cx,
                                                ),
                                                Err(e) => app.set_notice(
                                                    true,
                                                    format!("{lang_name} LSP 重启失败: {e:#}"),
                                                    cx,
                                                ),
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .detach();
                                })),
                            )
                            .when(can_stop, |el| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "lsp-modal-stop-item-{idx}"
                                    )))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::Minus)
                                    .label("停止")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let lsp = this.lsp.clone();
                                        let key_to_stop = stop_key.clone();
                                        let lang_name = key_to_stop.lang_id.display_name();
                                        cx.spawn(async move |this, cx| {
                                            cx.background_executor()
                                                .spawn(async move {
                                                    lsp.stop_key(&key_to_stop).await;
                                                })
                                                .await;
                                            let _ = this.update(cx, |app, cx| {
                                                app.set_notice(
                                                    false,
                                                    format!("已停止 {lang_name} LSP 实例"),
                                                    cx,
                                                );
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    })),
                                )
                            }),
                    ),
            );
        }
    }

    v_flex()
        .p_2p5()
        .gap_2()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("活跃会话池"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("活跃 {active_count} / 上限 {max_active}")),
                        ),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("lsp-modal-toggle-active")
                                .with_size(Size::XSmall)
                                .disabled(!has_resolvable_active || app.lsp_attaching)
                                .when(active_running, |b| b.secondary())
                                .when(!active_running, |b| b.primary())
                                .icon(if active_running {
                                    LucideIcon::Minus
                                } else {
                                    LucideIcon::Play
                                })
                                .label(if active_running {
                                    "停止当前"
                                } else {
                                    "启动当前"
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_or_stop_lsp_for_active_file(cx);
                                })),
                        )
                        .child(
                            Button::new("lsp-modal-restart-active")
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(!has_resolvable_active || app.lsp_attaching)
                                .icon(LucideIcon::RotateCw)
                                .label("重启当前")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.restart_lsp_for_active_file(cx);
                                })),
                        ),
                ),
        )
        .child(list)
        .into_any_element()
}

fn render_stderr_diag_section(
    app: &ArbiterApp,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let diag_snap = select_diagnostic_snapshot(app);
    let has_logs = diag_snap
        .as_ref()
        .is_some_and(|s| !s.recent_stderr.is_empty() || matches!(s.phase, LspPhase::Error { .. }));
    let line_count = diag_snap
        .as_ref()
        .map(|s| s.recent_stderr.len().min(MAX_STDERR_DIAG_LINES))
        .unwrap_or(0);
    let target_label = diag_snap
        .as_ref()
        .map(|s| format!("{} · {}", s.key.lang_id.display_name(), s.server_label))
        .unwrap_or_else(|| "暂无活跃日志".to_string());

    let mut box_view = v_flex()
        .p_2()
        .gap_1p5()
        .rounded_md()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .id("lsp-diag-toggle")
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lsp_diag_expanded = !this.lsp_diag_expanded;
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if app.lsp_diag_expanded {
                                LucideIcon::ChevronDown
                            } else {
                                LucideIcon::ChevronRight
                            })
                            .size(px(13.))
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("LSP stderr 诊断日志 (最近 200 行)"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(format!("{target_label} · {line_count} 行")),
                        ),
                )
                .child(
                    Button::new("lsp-diag-copy")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(!has_logs)
                        .icon(LucideIcon::Copy)
                        .label("一键复制日志")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_lsp_stderr_logs(cx);
                        })),
                ),
        );

    if app.lsp_diag_expanded {
        let content = match diag_snap {
            Some(snap)
                if !snap.recent_stderr.is_empty()
                    || matches!(snap.phase, LspPhase::Error { .. }) =>
            {
                format_diag_log_text(&snap)
            }
            _ => "当前没有可展示的 LSP stderr 诊断输出。".to_string(),
        };
        box_view = box_view.child(
            div()
                .id("lsp-stderr-diag-scroll")
                .max_h(px(200.))
                .overflow_y_scroll()
                .p_2()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::card_surface_bg(theme))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(content),
        );
    }

    box_view.into_any_element()
}

/// 独立顶级模态框：LSP 语言服务管理中心
pub fn render_lsp_settings_modal(
    app: &ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("lsp-settings", 860.0, 660.0);

    let all_statuses = app.lsp.all_statuses();
    let active_count = all_statuses
        .iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle))
        .count();
    let ready_langs = app
        .lsp_probe_statuses
        .iter()
        .filter(|p| p.installed)
        .count();

    let mut card = v_flex()
        .id("modal-lsp-settings-card")
        .relative()
        .occlude()
        .w(px(w))
        .h(px(h))
        .p_5()
        .gap_2p5()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_start()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("LSP 语言服务管理"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(
                                    "独立管理 8 种编程栈语言服务器、Java/Lombok/JDK 环境、安装升级安全卸载与会话池诊断",
                                ),
                        ),
                )
                .child(
                    div().flex_shrink_0().child(
                        Button::new("modal-lsp-close")
                            .ghost()
                            .with_size(Size::XSmall)
                            .icon(LucideIcon::X)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_lsp_settings = false;
                                this.pending_uninstall_lsp = None;
                                cx.notify();
                            })),
                    ),
                ),
        );

    if let Some((_, busy_msg)) = &app.lsp_task_busy {
        card = card.child(
            h_flex()
                .px_3()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded_md()
                .bg(theme.primary.opacity(0.1))
                .border_1()
                .border_color(theme.primary.opacity(0.25))
                .child(
                    Icon::new(LucideIcon::RefreshCw)
                        .size(px(13.))
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(busy_msg.clone()),
                ),
        );
    }

    if let Some(pending) = app.pending_uninstall_lsp.clone() {
        let danger = ui_tokens::semantic_danger(&theme);
        card = card.child(
            v_flex()
                .px_3()
                .py_2()
                .gap_1p5()
                .rounded_md()
                .bg(ui_tokens::banner_danger_bg(&theme))
                .border_1()
                .border_color(danger.opacity(0.4))
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(danger)
                                .child(format!(
                                    "确认卸载 {}（来源：{}）？将先停止运行中会话并移除：",
                                    pending.display_name, pending.source_label
                                )),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("lsp-uninstall-cancel")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.cancel_lsp_uninstall(cx);
                                        })),
                                )
                                .child(
                                    Button::new("lsp-uninstall-confirm")
                                        .danger()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::Trash)
                                        .label("确认卸载")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_lsp_uninstall(cx);
                                        })),
                                ),
                        ),
                )
                .when(!pending.target_path.trim().is_empty(), |el| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("目标路径: {}", pending.target_path)),
                    )
                })
                .when(!pending.command_preview.trim().is_empty(), |el| {
                    el.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("执行命令: {}", pending.command_preview)),
                    )
                }),
        );
    }

    if let Some((is_err, title, detail)) = &app.lsp_task_log {
        let color = if *is_err {
            ui_tokens::semantic_danger(&theme)
        } else {
            ui_tokens::semantic_success(&theme)
        };
        let failed_cmd_opt = if *is_err {
            app.lsp_last_failed_cmd.clone()
        } else {
            None
        };
        card = card.child(
            v_flex()
                .p_2()
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(color.opacity(0.3))
                .bg(if *is_err {
                    ui_tokens::banner_danger_bg(&theme)
                } else {
                    ui_tokens::card_surface_bg(&theme)
                })
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(color)
                                .truncate()
                                .child(title.clone()),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_shrink_0()
                                .when_some(failed_cmd_opt, |el, (target_t, cmd_f)| {
                                    el.child(
                                        Button::new("modal-lsp-log-run-term")
                                            .secondary()
                                            .with_size(Size::XSmall)
                                            .icon(LucideIcon::Terminal)
                                            .label("在终端运行")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.run_lsp_cmd_in_terminal(
                                                    target_t.clone(),
                                                    cmd_f.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("modal-lsp-log-close")
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .icon(LucideIcon::X)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.lsp_task_log = None;
                                            this.lsp_last_failed_cmd = None;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("modal-lsp-task-log-scroll")
                        .max_h(px(140.))
                        .overflow_y_scroll()
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(detail.clone()),
                ),
        );
    }

    let java_probe = app
        .lsp_probe_statuses
        .iter()
        .find(|p| p.lang_id == LspLangId::Java);
    let mut other_langs = v_flex().gap_1p5();
    for &lang in LspLangId::all() {
        if lang == LspLangId::Java {
            continue;
        }
        let probe = app.lsp_probe_statuses.iter().find(|p| p.lang_id == lang);
        other_langs = other_langs.child(render_generic_lang_row(app, lang, probe, &theme, cx));
    }

    let body_scroll = v_flex()
        .id("modal-lsp-body-scroll")
        .flex_1()
        .min_h(px(120.))
        .overflow_y_scroll()
        .gap_2p5()
        .child(render_global_pool_section(
            app,
            active_count,
            ready_langs,
            &theme,
            cx,
        ))
        .child(render_java_section(app, java_probe, &theme, cx))
        .child(other_langs)
        .child(render_active_pool_section(app, &all_statuses, &theme, cx))
        .child(render_stderr_diag_section(app, &theme, cx));

    card.child(body_scroll)
        .child(render_box_resize_grip(
            "lsp-settings",
            (860.0, 660.0),
            (620.0, 420.0),
            &theme,
            cx,
        ))
        .into_any_element()
}

impl ArbiterApp {
    pub fn refresh_multi_lsp_probes(&mut self, cx: &mut Context<Self>) {
        let home = arbiter_home();
        let cfg = synced_multi_lsp_config(self);
        cx.spawn(async move |this, cx| {
            let statuses = cx
                .background_executor()
                .spawn(async move { probe_all_lsp_languages(&home, &cfg) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.lsp_probe_statuses = statuses;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_or_stop_lsp_for_active_file(&mut self, cx: &mut Context<Self>) {
        self.toggle_active_repo_lsp(cx);
    }

    pub fn restart_lsp_for_active_file(&mut self, cx: &mut Context<Self>) {
        if self.current_virtual_uri.is_some() {
            self.set_notice(
                false,
                "当前为三方库虚拟源码，请切换回本地工作区文件后再重启 LSP",
                cx,
            );
            return;
        }
        let Some(file) = self.current_file.clone() else {
            self.set_notice(true, "请先打开一个源码文件再重启对应 LSP", cx);
            return;
        };
        let roots = self.all_workspace_roots_for_lsp();
        let Some(key) = self.lsp.resolve_key_for_file(&file, &roots) else {
            self.set_notice(false, "当前文件未启用或暂无可重启的外部 LSP", cx);
            return;
        };
        if self.lsp_attaching {
            return;
        }

        let lsp = self.lsp.clone();
        let key_for_task = key.clone();
        let lang_name = key.lang_id.display_name();
        self.lsp_attaching = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { lsp.restart_key(key_for_task).await })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.lsp_attaching = false;
                match res {
                    Ok(client) => {
                        let cur_roots = app.all_workspace_roots_for_lsp();
                        if app.current_virtual_uri.is_none()
                            && let Some(cur_path) = app.current_file.clone()
                            && app.current_file_kind == OpenFileKind::Text
                            && app
                                .lsp
                                .resolve_key_for_file(&cur_path, &cur_roots)
                                .as_ref()
                                == Some(&key)
                        {
                            let rope = app.code_editor.read(cx).text();
                            if rope.len() <= 2 * 1024 * 1024 {
                                let text = rope.to_string();
                                let ver =
                                    *app.lsp_doc_versions.entry(cur_path.clone()).or_insert(1);
                                if client
                                    .did_open(
                                        &cur_path,
                                        detect_lsp_language_id(&cur_path),
                                        ver,
                                        &text,
                                    )
                                    .is_ok()
                                {
                                    app.lsp_synced_doc_versions.insert(cur_path.clone(), ver);
                                }
                            }
                        }
                        app.set_notice(
                            false,
                            format!("已重启 {lang_name} LSP ({})", client.server_label()),
                            cx,
                        );
                    }
                    Err(e) => {
                        app.set_notice(
                            true,
                            format!("{lang_name} LSP 重启失败，已自动回退轻索引: {e:#}"),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn switch_java_lsp_backend(&mut self, backend: JavaBackendKind, cx: &mut Context<Self>) {
        let mut cfg = synced_multi_lsp_config(self);
        cfg.java.backend = backend;
        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存 Java LSP 后端失败: {e:#}"), cx);
            return;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        self.restart_active_java_lsp_async(cx);
        self.set_notice(
            false,
            format!("已切换 Java LSP 后端为 {}（下次启动或重启后生效）", backend.label()),
            cx,
        );
        self.refresh_multi_lsp_probes(cx);
        cx.notify();
    }

    pub fn toggle_lang_lsp_enabled(&mut self, lang: LspLangId, cx: &mut Context<Self>) {
        let mut cfg = synced_multi_lsp_config(self);
        let now_enabled = if lang == LspLangId::Java {
            cfg.java.enabled = !cfg.java.enabled;
            cfg.java.enabled
        } else if let Some(lang_cfg) = cfg.lang_config_mut(lang) {
            lang_cfg.enabled = !lang_cfg.enabled;
            lang_cfg.enabled
        } else {
            return;
        };

        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存多语言 LSP 配置失败: {e:#}"), cx);
            return;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);

        if !now_enabled {
            let stop_keys: Vec<LspKey> = self
                .lsp
                .all_statuses()
                .into_iter()
                .filter(|s| {
                    s.key.lang_id == lang && !matches!(s.phase, LspPhase::Idle | LspPhase::Error { .. })
                })
                .map(|s| s.key)
                .collect();
            if !stop_keys.is_empty() {
                let lsp = self.lsp.clone();
                cx.background_executor()
                    .spawn(async move {
                        for key in stop_keys {
                            lsp.stop_key(&key).await;
                        }
                    })
                    .detach();
            }
        }

        self.set_notice(
            false,
            format!(
                "已{} {} LSP",
                if now_enabled { "启用" } else { "禁用" },
                lang.display_name()
            ),
            cx,
        );
        self.refresh_multi_lsp_probes(cx);
        cx.notify();
    }

    pub fn toggle_java_lsp_option(&mut self, opt: &'static str, cx: &mut Context<Self>) {
        let mut cfg = synced_multi_lsp_config(self);
        match opt {
            "lombok_enabled" => cfg.java.lombok_enabled = !cfg.java.lombok_enabled,
            "shared_index_enabled" => cfg.java.shared_index_enabled = !cfg.java.shared_index_enabled,
            "autobuild_enabled" => cfg.java.autobuild_enabled = !cfg.java.autobuild_enabled,
            "maven_download_sources" => {
                cfg.java.maven_download_sources = !cfg.java.maven_download_sources
            }
            _ => return,
        }
        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存 Java LSP 选项失败: {e:#}"), cx);
            return;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        self.restart_active_java_lsp_async(cx);
        self.refresh_multi_lsp_probes(cx);
        cx.notify();
    }

    pub fn update_global_lsp_config(
        &mut self,
        update_fn: impl FnOnce(&mut GlobalLspConfig),
        cx: &mut Context<Self>,
    ) {
        let mut cfg = synced_multi_lsp_config(self);
        update_fn(&mut cfg.global);
        cfg.global.max_active_servers = cfg.global.max_active_servers.clamp(1, 8);
        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存全局 LSP 调度配置失败: {e:#}"), cx);
            return;
        }
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        cx.notify();
    }

    pub fn save_multi_lsp_config_from_ui(&mut self, cx: &mut Context<Self>) {
        let mut cfg = synced_multi_lsp_config(self);
        let prev_java = self.multi_lsp_config.java.clone();

        let lombok_raw = self.lsp_lombok_jar_input.read(cx).value().trim().to_string();
        cfg.java.lombok_jar_path = if lombok_raw.is_empty() {
            None
        } else {
            Some(PathBuf::from(lombok_raw))
        };

        let java_cmd_raw = self
            .lsp_java_custom_cmd_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        cfg.java.custom_command = if java_cmd_raw.is_empty() {
            None
        } else {
            Some(java_cmd_raw)
        };

        if let Some(markers_ent) = self.lsp_root_markers_inputs.get(&LspLangId::Java) {
            let raw = markers_ent.read(cx).value();
            cfg.java.root_markers = parse_root_markers(&raw);
        }

        for &lang in LspLangId::all() {
            if lang == LspLangId::Java {
                continue;
            }
            let Some(lang_cfg) = cfg.lang_config_mut(lang) else {
                continue;
            };
            if let Some(cmd_ent) = self.lsp_custom_cmd_inputs.get(&lang) {
                let raw = cmd_ent.read(cx).value().trim().to_string();
                lang_cfg.command = if raw.is_empty() { None } else { Some(raw) };
            }
            if let Some(args_ent) = self.lsp_custom_args_inputs.get(&lang) {
                let raw = args_ent.read(cx).value().trim().to_string();
                lang_cfg.args = if raw.is_empty() {
                    Vec::new()
                } else {
                    parse_cli_args(&raw)
                };
            }
            if let Some(markers_ent) = self.lsp_root_markers_inputs.get(&lang) {
                let raw = markers_ent.read(cx).value();
                lang_cfg.root_markers = parse_root_markers(&raw);
            }
        }

        if let Err(e) = save_multi_lsp_config(&arbiter_home(), &cfg) {
            self.set_notice(true, format!("保存多语言 LSP 配置失败: {e:#}"), cx);
            return;
        }
        let java_changed = cfg.java != prev_java;
        self.multi_lsp_config = cfg.clone();
        self.lsp.update_config(cfg);
        if java_changed {
            self.restart_active_java_lsp_async(cx);
        }
        self.set_notice(false, "已保存多语言 LSP 配置（~/.arbiter/lsp_servers.toml）", cx);
        self.refresh_multi_lsp_probes(cx);
        cx.notify();
    }

    pub fn copy_lsp_stderr_logs(&mut self, cx: &mut Context<Self>) {
        let Some(snap) = select_diagnostic_snapshot(self) else {
            self.set_notice(false, "当前没有可复制的 LSP 诊断日志", cx);
            return;
        };
        if snap.recent_stderr.is_empty() && !matches!(snap.phase, LspPhase::Error { .. }) {
            self.set_notice(false, "当前没有可复制的 LSP stderr 输出", cx);
            return;
        }
        let text = format_diag_log_text(&snap);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.set_notice(
            false,
            format!(
                "已复制 {} ({}) 诊断日志到剪贴板",
                snap.key.lang_id.display_name(),
                snap.server_label
            ),
            cx,
        );
    }
}
