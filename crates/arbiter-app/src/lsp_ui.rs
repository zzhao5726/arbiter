use std::collections::HashSet;
use std::path::{Path, PathBuf};

use arbiter_index::{
    GlobalLspConfig, JavaBackendKind, LanguageProbeStatus, LspInstallAction, LspInstallSource,
    LspKey, LspLangId, LspPhase, LspStatusSnapshot, LspVersionStatus, MultiLspConfig,
    detect_install_source_for_path, detect_lsp_language_id, lsp_managed_dir_for_lang,
    lsp_managed_root, probe_java_lsp_env, probe_single_lsp_language,
    resolve_effective_java_runtimes, resolve_jdtls_uninstall_cmd, save_multi_lsp_config,
    set_extra_search_paths,
};
use arbiter_plugin::{collect_search_paths, refresh_env_probe_disk};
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
use crate::state::{
    ArbiterApp, LspSettingsTab, LspTaskKey, OpenFileKind, collect_batch_upgrade_langs,
};
use crate::ui_tokens;

const MAX_STDERR_DIAG_LINES: usize = 200;

fn format_ver_tag(ver: &str) -> String {
    let trimmed = ver.trim();
    if trimmed.starts_with('v') || trimmed.starts_with('V') {
        trimmed.to_string()
    } else {
        format!("v{trimmed}")
    }
}

fn short_source_label(source: LspInstallSource) -> &'static str {
    match source {
        LspInstallSource::ArbiterManaged => "Arbiter",
        LspInstallSource::Homebrew => "Homebrew",
        LspInstallSource::Rustup => "Rustup",
        LspInstallSource::SystemExternal => "外部",
        LspInstallSource::NotInstalled => "未安装",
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
    let all = app.lsp.all_statuses();
    if let Some(selected_key) = &app.lsp_selected_diag_key
        && let Some(found) = all.iter().find(|s| &s.key == selected_key)
    {
        return Some(found.clone());
    }
    if let Some(active) = active_file_lsp_status(app)
        && (matches!(active.phase, LspPhase::Error { .. }) || !active.recent_stderr.is_empty())
    {
        return Some(active);
    }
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
        LspLangId::Java => "点击右侧「一键安装 jdtls」与 JDK 21，或选择本机已有路径",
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

fn collect_lsp_shell_probe_bins(app: &ArbiterApp) -> Vec<String> {
    let mut bins: Vec<String> = app
        .plugin_host
        .providers()
        .into_iter()
        .map(|p| p.bin)
        .collect();
    for extra in [
        "jdtls",
        "java",
        "go",
        "gopls",
        "clangd",
        "node",
        "npm",
        "vtsls",
        "typescript-language-server",
        "vue-language-server",
        "intelephense",
        "phpactor",
        "python3",
        "pip3",
        "basedpyright-langserver",
        "pyright-langserver",
        "cargo",
        "rustup",
        "rust-analyzer",
        "curl",
        "unzip",
        "tar",
        "brew",
    ] {
        if !bins.iter().any(|b| b == extra) {
            bins.push(extra.to_string());
        }
    }
    bins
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
                            this.lsp_settings_tab = LspSettingsTab::Diagnostics;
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

struct LangInstallViewState<'a> {
    installed: bool,
    source: LspInstallSource,
    can_uninstall: bool,
    current_version: Option<String>,
    allow_version_actions: bool,
    ver_status: Option<&'a LspVersionStatus>,
    probe: Option<&'a LanguageProbeStatus>,
}

fn resolve_lang_install_view_state<'a>(
    app: &'a ArbiterApp,
    synced_cfg: &MultiLspConfig,
    lang: LspLangId,
) -> LangInstallViewState<'a> {
    let probe = app.lsp_probe_statuses.iter().find(|p| p.lang_id == lang);
    let ver_status = app.lsp_version_statuses.get(&lang);
    let is_java_jdtls =
        lang == LspLangId::Java && synced_cfg.java.backend == JavaBackendKind::Jdtls;
    let is_java_non_jdtls =
        lang == LspLangId::Java && synced_cfg.java.backend != JavaBackendKind::Jdtls;

    let (installed, source, can_uninstall, java_jdtls_ver) = if is_java_jdtls {
        if let Some(js) = &app.java_lsp_status {
            if let Some(eff) = &js.effective_jdtls {
                let (src, can) = detect_install_source_for_path(
                    &arbiter_home(),
                    LspLangId::Java,
                    Some(&eff.bin_path),
                    Some(js),
                );
                let can_un = can && resolve_jdtls_uninstall_cmd(&arbiter_home(), js).is_ok();
                (true, src, can_un, eff.version.clone())
            } else {
                (false, LspInstallSource::NotInstalled, false, None)
            }
        } else {
            (
                probe.is_some_and(|p| p.installed),
                probe
                    .map(|p| p.install_source)
                    .unwrap_or(LspInstallSource::NotInstalled),
                probe.is_some_and(|p| p.installed && p.can_uninstall),
                probe.and_then(|p| p.version.clone()),
            )
        }
    } else if is_java_non_jdtls {
        (
            probe.is_some_and(|p| p.installed),
            probe
                .map(|p| p.install_source)
                .unwrap_or(LspInstallSource::NotInstalled),
            false,
            None,
        )
    } else {
        (
            probe.is_some_and(|p| p.installed),
            probe
                .map(|p| p.install_source)
                .unwrap_or(LspInstallSource::NotInstalled),
            probe.is_some_and(|p| p.installed && p.can_uninstall),
            None,
        )
    };

    let current_version = if is_java_non_jdtls {
        probe.and_then(|p| p.version.clone())
    } else {
        ver_status
            .and_then(|v| v.current_version.clone())
            .or(java_jdtls_ver)
            .or_else(|| probe.and_then(|p| p.version.clone()))
    };

    LangInstallViewState {
        installed,
        source,
        can_uninstall,
        current_version,
        allow_version_actions: !is_java_non_jdtls,
        ver_status,
        probe,
    }
}

fn highest_phase_for_lang(
    all_statuses: &[LspStatusSnapshot],
    lang: LspLangId,
) -> Option<&LspStatusSnapshot> {
    all_statuses
        .iter()
        .filter(|s| s.key.lang_id == lang)
        .max_by(|a, b| {
            phase_priority(&a.phase)
                .cmp(&phase_priority(&b.phase))
                .then_with(|| a.last_used_secs.cmp(&b.last_used_secs))
        })
}

fn render_lsp_modal_header(
    app: &ArbiterApp,
    all_statuses: &[LspStatusSnapshot],
    synced_cfg: &MultiLspConfig,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let enabled_count = LspLangId::all()
        .iter()
        .filter(|&&l| synced_cfg.is_lang_enabled(l))
        .count();
    let running_count = all_statuses
        .iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle | LspPhase::Error { .. }))
        .count();
    let error_count = all_statuses
        .iter()
        .filter(|s| matches!(s.phase, LspPhase::Error { .. }))
        .count();
    let updatable_count = app
        .lsp_version_statuses
        .iter()
        .filter(|(lang, st)| {
            !(**lang == LspLangId::Java && synced_cfg.java.backend != JavaBackendKind::Jdtls)
                && st.update_available
        })
        .count();
    let batch_langs = collect_batch_upgrade_langs(
        &app.lsp_version_statuses,
        synced_cfg,
        &app.busy_direct_lsp_langs(),
    );
    let batch_k = batch_langs.len();

    let ok_color = ui_tokens::semantic_success(theme);
    let danger_color = ui_tokens::semantic_danger(theme);

    h_flex()
        .w_full()
        .flex_shrink_0()
        .justify_between()
        .items_center()
        .gap_3()
        .child(
            h_flex()
                .flex_1()
                .min_w(px(0.))
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("LSP 语言服务管理"),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(theme.secondary)
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("已启用 {enabled_count}/8")),
                )
                .child(
                    div()
                        .px_1p5()
                        .py_0p5()
                        .rounded(px(4.))
                        .bg(if running_count > 0 {
                            ok_color.opacity(0.14)
                        } else {
                            theme.secondary
                        })
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(if running_count > 0 {
                            ok_color
                        } else {
                            theme.muted_foreground
                        })
                        .child(format!("运行中 {running_count}")),
                )
                .when(error_count > 0, |el| {
                    el.child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(danger_color.opacity(0.14))
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(danger_color)
                            .child(format!("异常 {error_count}")),
                    )
                })
                .when(updatable_count > 0, |el| {
                    el.child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded(px(4.))
                            .bg(ok_color.opacity(0.16))
                            .font_family("Menlo")
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ok_color)
                            .child(format!("新版 {updatable_count}")),
                    )
                }),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .items_center()
                .child(
                    Button::new("lsp-header-check-updates")
                        .secondary()
                        .with_size(Size::XSmall)
                        .disabled(app.lsp_checking_updates)
                        .icon(LucideIcon::RefreshCw)
                        .label(if app.lsp_checking_updates {
                            "检查中..."
                        } else {
                            "检查更新"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check_lsp_updates_async(true, cx);
                        })),
                )
                .child({
                    let btn = Button::new("lsp-header-batch-upgrade")
                        .with_size(Size::XSmall)
                        .disabled(batch_k == 0 || app.lsp_checking_updates)
                        .icon(LucideIcon::CircleArrowUp);
                    let btn = if batch_k >= 1 {
                        btn.primary()
                            .label(format!("一键升级 ({batch_k})"))
                            .tooltip("并发升级所有已确认有新版本的非忙碌受管 LSP")
                    } else {
                        btn.secondary()
                            .label("一键升级")
                            .tooltip("当前暂无可自动升级的受管新版本")
                    };
                    btn.on_click(cx.listener(|this, _, _, cx| {
                        this.run_lsp_batch_upgrade(cx);
                    }))
                })
                .child(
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
        )
        .into_any_element()
}

fn render_lsp_modal_tabs(
    app: &ArbiterApp,
    diag_count: usize,
    has_error: bool,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let danger_color = ui_tokens::semantic_danger(theme);
    let make_tab = |id: &'static str,
                    tab: LspSettingsTab,
                    label: String,
                    show_err_dot: bool| {
        let active = app.lsp_settings_tab == tab;
        h_flex()
            .id(id)
            .px_3()
            .py_1()
            .gap_1p5()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .text_xs()
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .bg(if active {
                theme.background
            } else {
                theme.transparent
            })
            .text_color(if active {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .when(active, |el| el.shadow_xs())
            .child(label)
            .when(show_err_dot, |el| {
                el.child(
                    div()
                        .w(px(6.))
                        .h(px(6.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(danger_color),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.lsp_settings_tab = tab;
                cx.notify();
            }))
    };

    h_flex()
        .w_full()
        .flex_shrink_0()
        .justify_start()
        .child(
            h_flex()
                .p(px(2.))
                .rounded(px(7.))
                .bg(theme.secondary)
                .gap(px(2.))
                .child(make_tab(
                    "lsp-tab-services",
                    LspSettingsTab::Services,
                    "语言服务 (8)".to_string(),
                    false,
                ))
                .child(make_tab(
                    "lsp-tab-diagnostics",
                    LspSettingsTab::Diagnostics,
                    format!("运行与诊断 ({diag_count})"),
                    has_error,
                ))
                .child(make_tab(
                    "lsp-tab-scheduling",
                    LspSettingsTab::Scheduling,
                    "调度设置".to_string(),
                    false,
                )),
        )
        .into_any_element()
}

fn render_services_nav_list(
    app: &ArbiterApp,
    synced_cfg: &MultiLspConfig,
    all_statuses: &[LspStatusSnapshot],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let ok_color = ui_tokens::semantic_success(theme);
    let danger_color = ui_tokens::semantic_danger(theme);
    let mut nav = v_flex()
        .id("lsp-services-nav-scroll")
        .w(px(220.))
        .h_full()
        .flex_shrink_0()
        .overflow_y_scroll()
        .pr_1()
        .gap_1();

    for &lang in LspLangId::all() {
        let selected = app.lsp_selected_lang == lang;
        let enabled = synced_cfg.is_lang_enabled(lang);
        let st = resolve_lang_install_view_state(app, synced_cfg, lang);
        let runtime_snap = highest_phase_for_lang(all_statuses, lang);
        let dot_color = match runtime_snap {
            Some(snap) if !matches!(snap.phase, LspPhase::Idle) => {
                phase_display(&snap.phase, false, theme).1
            }
            _ if st.installed && enabled => theme.muted_foreground.opacity(0.45),
            _ => theme.muted_foreground.opacity(0.22),
        };

        let subtitle = if lang == LspLangId::Java && synced_cfg.java.backend != JavaBackendKind::Jdtls
        {
            let ready_s = if st.installed { "已就绪" } else { "未就绪" };
            format!("{} · {ready_s}", synced_cfg.java.backend.label())
        } else if st.installed {
            let src_s = short_source_label(st.source);
            match &st.current_version {
                Some(ver) => format!("{src_s} · {}", format_ver_tag(ver)),
                None => src_s.to_string(),
            }
        } else {
            "未安装".to_string()
        };

        let has_update = st.allow_version_actions
            && st.ver_status.is_some_and(|v| v.update_available);
        let lang_busy = app.is_lsp_lang_busy(lang);
        let log_badge = app.lsp_lang_log_badge(lang);
        let task_badge = if lang_busy {
            Some(("执行中", theme.primary))
        } else {
            match log_badge {
                Some(true) => Some(("失败", danger_color)),
                Some(false) => Some(("完成", ok_color)),
                None => None,
            }
        };

        nav = nav.child(
            h_flex()
                .id(SharedString::from(format!("lsp-nav-item-{}", lang.id_str())))
                .px_2p5()
                .py_1p5()
                .gap_2()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(if selected {
                    theme.primary
                } else {
                    theme.border.opacity(0.7)
                })
                .bg(if selected {
                    theme.primary.opacity(0.1)
                } else {
                    theme.background
                })
                .hover(|s| {
                    if selected {
                        s
                    } else {
                        s.bg(theme.accent.opacity(0.35))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.lsp_selected_lang = lang;
                    cx.notify();
                }))
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "lsp-nav-enable-{}",
                            lang.id_str()
                        )))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_lang_lsp_enabled(lang, cx);
                        }))
                        .child(render_modern_checkbox(enabled, theme)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .justify_between()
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
                                                .bg(dot_color),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(if selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(if enabled {
                                                    theme.foreground
                                                } else {
                                                    theme.muted_foreground
                                                })
                                                .truncate()
                                                .child(lang.display_name()),
                                        ),
                                )
                                .when(task_badge.is_some() || has_update, |el| {
                                    el.child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .gap_1()
                                            .items_center()
                                            .when_some(
                                                task_badge,
                                                |row, (badge_lbl, badge_color)| {
                                                    row.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .px_1()
                                                            .rounded(px(4.))
                                                            .bg(badge_color.opacity(0.16))
                                                            .font_family("Menlo")
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(badge_color)
                                                            .child(badge_lbl),
                                                    )
                                                },
                                            )
                                            .when(has_update, |row| {
                                                row.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .px_1()
                                                        .rounded(px(4.))
                                                        .bg(ok_color.opacity(0.16))
                                                        .font_family("Menlo")
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(ok_color)
                                                        .child("新版"),
                                                )
                                            }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(subtitle),
                        ),
                ),
        );
    }

    nav.into_any_element()
}

fn render_lang_hero_card(
    app: &ArbiterApp,
    synced_cfg: &MultiLspConfig,
    lang: LspLangId,
    st: &LangInstallViewState<'_>,
    runtime_snap: Option<&LspStatusSnapshot>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let enabled = synced_cfg.is_lang_enabled(lang);
    let task_busy = app.is_lsp_task_busy(&LspTaskKey::Lang(lang));
    let ok_color = ui_tokens::semantic_success(theme);
    let warn_color = ui_tokens::semantic_warning(theme);

    let is_java_non_jdtls =
        lang == LspLangId::Java && synced_cfg.java.backend != JavaBackendKind::Jdtls;

    let (status_text, status_color) = if st.installed {
        ("已安装".to_string(), ok_color)
    } else if st.probe.is_some() {
        ("未安装".to_string(), warn_color)
    } else {
        ("待探测".to_string(), theme.muted_foreground)
    };

    let cmd_line = match st.probe {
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
            format!("{cmd_s}{args_s}")
        }
        Some(p) => {
            let hint = if p.install_hint.trim().is_empty() {
                install_suggestion_for_lang(lang).to_string()
            } else {
                p.install_hint.clone()
            };
            format!("{} · {hint}", p.detail)
        }
        None => format!("建议安装: {}", install_suggestion_for_lang(lang)),
    };

    let src_color = install_source_color(st.source, theme);
    let ver_st = st.ver_status;
    let show_up_to_date = st.installed
        && st.allow_version_actions
        && ver_st.is_some_and(|v| !v.update_available && v.latest_version.is_some());
    let show_upgrade_btn = st.installed
        && st.allow_version_actions
        && ver_st.is_some_and(|v| v.update_available);
    let latest_tag = ver_st
        .and_then(|v| v.latest_version.as_deref())
        .map(format_ver_tag);
    let remote_note = ver_st
        .and_then(|v| v.remote_note.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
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
                                    "lsp-hero-toggle-{}",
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
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(lang.display_name()),
                                ),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(status_color.opacity(0.14))
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(status_color)
                                .child(status_text),
                        )
                        .when(!is_java_non_jdtls, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(src_color.opacity(0.14))
                                    .text_xs()
                                    .text_color(src_color)
                                    .child(st.source.label()),
                            )
                        })
                        .when(is_java_non_jdtls, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(theme.primary.opacity(0.12))
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .child(synced_cfg.java.backend.label()),
                            )
                        })
                        .when_some(st.current_version.clone(), |el, ver| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary)
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .child(format_ver_tag(&ver)),
                            )
                        })
                        .when_some(runtime_snap, |el, snap| {
                            let (phase_text, phase_color) =
                                phase_display(&snap.phase, false, theme);
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(phase_color.opacity(0.14))
                                    .text_xs()
                                    .text_color(phase_color)
                                    .child(format!("运行态: {phase_text}")),
                            )
                        })
                        .when(!enabled, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary)
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("已禁用"),
                            )
                        })
                        .when(show_upgrade_btn, |el| {
                            let new_lbl = match &latest_tag {
                                Some(tag) => format!("有新版本 {tag}"),
                                None => "有新版本".to_string(),
                            };
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(ok_color.opacity(0.16))
                                    .font_family("Menlo")
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(ok_color)
                                    .child(new_lbl),
                            )
                        })
                        .when(show_up_to_date, |el| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(theme.secondary.opacity(0.75))
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("已是最新"),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .items_center()
                        .when(!st.installed && !is_java_non_jdtls, |el| {
                            let label = if lang == LspLangId::Java {
                                "一键安装 jdtls"
                            } else {
                                "安装"
                            };
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "lsp-hero-install-{}",
                                    lang.id_str()
                                )))
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(task_busy)
                                .icon(LucideIcon::Download)
                                .label(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_lsp_install_action(
                                        lang,
                                        LspInstallAction::Install,
                                        cx,
                                    );
                                })),
                            )
                        })
                        .when(show_upgrade_btn, |el| {
                            let is_sys = ver_st
                                .is_some_and(|v| v.source == LspInstallSource::SystemExternal);
                            let upgrade_label = match (&latest_tag, is_sys) {
                                (Some(tag), true) => format!("安装托管版 {tag}"),
                                (None, true) => "安装托管版".to_string(),
                                (Some(tag), false) => format!("升级 {tag}"),
                                (None, false) => "升级".to_string(),
                            };
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "lsp-hero-upgrade-{}",
                                    lang.id_str()
                                )))
                                .primary()
                                .with_size(Size::XSmall)
                                .disabled(task_busy)
                                .icon(LucideIcon::CircleArrowUp)
                                .label(upgrade_label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_lsp_install_action(
                                        lang,
                                        LspInstallAction::Upgrade,
                                        cx,
                                    );
                                })),
                            )
                        })
                        .when(st.can_uninstall, |el| {
                            el.child(
                                Button::new(SharedString::from(format!(
                                    "lsp-hero-uninstall-{}",
                                    lang.id_str()
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .disabled(task_busy)
                                .icon(LucideIcon::Trash)
                                .label("卸载")
                                .tooltip("卸载该语言服务器（需二次确认）")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.request_lsp_uninstall(lang, cx);
                                })),
                            )
                        }),
                ),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .text_color(theme.muted_foreground)
                .truncate()
                .child(cmd_line),
        )
        .when_some(remote_note, |el, note| {
            el.child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Icon::new(LucideIcon::Info)
                            .size(px(12.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(note),
                    ),
            )
        })
        .into_any_element()
}

fn render_java_backend_config_section(
    app: &ArbiterApp,
    probe: Option<&LanguageProbeStatus>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let status = app.java_lsp_status.clone().unwrap_or_default();
    let cfg = &app.java_lsp_config;
    let multi_java = &app.multi_lsp_config.java;
    let jdtls_busy = app.is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java));
    let jdk_busy = app.is_lsp_task_busy(&LspTaskKey::JavaJdk21);
    let ok_color = ui_tokens::semantic_success(theme);
    let warn_color = ui_tokens::semantic_warning(theme);
    let danger_color = ui_tokens::semantic_danger(theme);
    let info_color = ui_tokens::semantic_info(theme);

    let mut backend_btns = h_flex().gap_1().flex_wrap().items_center().child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Java 后端引擎:"),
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

    let mut box_view = v_flex()
        .p_3()
        .gap_2()
        .rounded_lg()
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .child(backend_btns);

    if multi_java.backend != JavaBackendKind::Jdtls {
        let backend_hint = match multi_java.backend {
            JavaBackendKind::JavaAnalyzer => {
                "当前使用 java-analyzer / lathe 后端；留空自定义命令时自动探测 `java-analyzer` 或 `lathe`"
            }
            JavaBackendKind::IntellijServer => {
                "当前使用 IntelliJ Server 后端；留空自定义命令时自动探测 `intellij-server`"
            }
            JavaBackendKind::Custom => "当前使用自定义 Java LSP 后端；请在下方填写可执行命令",
            JavaBackendKind::Jdtls => "",
        };
        let markers_input = app.lsp_root_markers_inputs.get(&LspLangId::Java);
        let custom_args_summary = if multi_java.custom_args.is_empty() {
            "无附加启动参数（可在 ~/.arbiter/lsp_servers.toml 的 [java] custom_args 中配置）"
                .to_string()
        } else {
            format!("当前启动参数: {}", multi_java.custom_args.join(" "))
        };
        box_view = box_view
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(backend_hint),
            )
            .child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .child(
                        div()
                            .w(px(96.))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("后端命令"),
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
                                .w(px(96.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Root Markers"),
                        )
                        .child(div().flex_1().child(Input::new(input).small())),
                )
            })
            .child(
                div()
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(custom_args_summary),
            );
        return box_view.into_any_element();
    }

    // Jdtls 专项配置区块
    let jdtls_eff = status.effective_jdtls.clone();
    let jdk_eff = status.effective_jdk.clone();
    let jdk_ready = status.jdk_ready_for_jdtls;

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
                                format!("jdtls 路径 ({})", d.source)
                            } else {
                                "jdtls 路径 (未安装)".to_string()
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
                                        "未找到 jdtls，可在上方点击「一键安装 jdtls」或选择本地路径"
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
                    .child(
                        Button::new("java-jdtls-pick")
                            .secondary()
                            .with_size(Size::XSmall)
                            .disabled(jdtls_busy)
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
                                .disabled(jdtls_busy)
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
                .map(|v| format!(" {}", format_ver_tag(v)))
                .unwrap_or_default();
            jdtls_chips = jdtls_chips.child(
                div()
                    .id(("java-jdtls-chip", idx))
                    .px_2()
                    .py_0p5()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if active { theme.primary } else { theme.border })
                    .bg(if active {
                        theme.primary.opacity(0.14)
                    } else {
                        ui_tokens::card_surface_bg(theme)
                    })
                    .text_xs()
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .when(jdtls_busy, |el| el.opacity(0.5))
                    .when(!jdtls_busy, |el| {
                        el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.select_jdtls_bin_override(Some(p_pick.clone()), cx);
                        }))
                    })
                    .child(format!(
                        "{}{ver_s} · {}",
                        item.source,
                        item.bin_path.display()
                    )),
            );
        }
        box_view = box_view.child(jdtls_chips);
    }

    // 服务运行 JDK（≥ 21）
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
                                            "未找到服务端 JDK 21+，可一键安装 Temurin JDK 21 或浏览本地目录"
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
                                .disabled(jdk_busy)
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
                                .disabled(jdk_busy)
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
                                    .disabled(jdk_busy)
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
                    .border_1()
                    .border_color(if active { theme.primary } else { theme.border })
                    .bg(if active {
                        theme.primary.opacity(0.14)
                    } else {
                        ui_tokens::card_surface_bg(theme)
                    })
                    .text_xs()
                    .text_color(if active {
                        theme.primary
                    } else {
                        theme.foreground
                    })
                    .when(jdk_busy, |el| el.opacity(0.5))
                    .when(!jdk_busy, |el| {
                        el.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.select_java_home_override(Some(p_pick.clone()), cx);
                        }))
                    })
                    .child(short_label),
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

    // 可折叠限高的项目运行时 JDK 池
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
    let runtimes_expanded = app.lsp_java_runtimes_expanded;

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
                    h_flex()
                        .id("java-runtimes-collapse-toggle")
                        .flex_1()
                        .min_w(px(0.))
                        .gap_1p5()
                        .items_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lsp_java_runtimes_expanded = !this.lsp_java_runtimes_expanded;
                            cx.notify();
                        }))
                        .child(
                            Icon::new(if runtimes_expanded {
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
                                .child("项目运行时 JDK 池 (java.configuration.runtimes)"),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .rounded(px(4.))
                                .bg(theme.secondary)
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{} 个", effective_runtimes.len())),
                        ),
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

    if runtimes_expanded {
        if effective_runtimes.is_empty() && invalid_manual_runtimes.is_empty() {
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
            let mut rt_scroll = v_flex()
                .id("java-runtimes-pool-scroll")
                .max_h(px(176.))
                .overflow_y_scroll()
                .gap_1();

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
                rt_scroll = rt_scroll.child(row);
            }

            for (idx, entry) in invalid_manual_runtimes {
                let entry_name = if entry.name.trim().is_empty() {
                    "未命名 JDK".to_string()
                } else {
                    entry.name.clone()
                };
                rt_scroll = rt_scroll.child(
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

            runtimes_box = runtimes_box.child(rt_scroll);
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
                        .icon(LucideIcon::FolderOpen)
                        .label("浏览")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pick_local_java_runtime_dir(cx);
                        })),
                ),
        );
    }
    box_view = box_view.child(runtimes_box);

    // Lombok & 共享索引开关（无多余保存按钮，收敛至底部统一保存）
    let lombok_hint = probe
        .and_then(|p| p.lombok_jar.as_ref())
        .map(|p| format!("当前探测 Lombok: {}", p.display()))
        .unwrap_or_else(|| {
            "Lombok JAR 路径（留空自动探测 ~/.arbiter/tools/lombok 或 ~/.m2）".to_string()
        });

    box_view = box_view
        .child(
            v_flex()
                .pt_1p5()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .gap_1p5()
                .child(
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
                            |this, _, _, cx| {
                                this.toggle_java_lsp_option("shared_index_enabled", cx)
                            },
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
                            |this, _, _, cx| {
                                this.toggle_java_lsp_option("maven_download_sources", cx)
                            },
                            cx,
                        )),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .w(px(96.))
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Lombok JAR"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&app.lsp_lombok_jar_input).small()),
                        ),
                )
                .child(
                    div()
                        .pl(px(102.))
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(lombok_hint),
                ),
        );

    box_view.into_any_element()
}

fn render_prereq_summary_section(
    probe: Option<&LanguageProbeStatus>,
    theme: &Theme,
) -> Option<AnyElement> {
    let summary = probe
        .and_then(|p| p.prereq_summary.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(
        h_flex()
            .p_2p5()
            .gap_2()
            .items_center()
            .rounded_md()
            .bg(ui_tokens::card_surface_bg(theme))
            .border_1()
            .border_color(theme.border.opacity(0.8))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child("前置依赖探测"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(summary.to_string()),
            )
            .into_any_element(),
    )
}

fn render_lang_advanced_section(
    app: &ArbiterApp,
    synced_cfg: &MultiLspConfig,
    lang: LspLangId,
    st: &LangInstallViewState<'_>,
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let adv_expanded = app.lsp_advanced_expanded.contains(&lang);
    let task_busy = app.is_lsp_task_busy(&LspTaskKey::Lang(lang));
    let is_java_non_jdtls =
        lang == LspLangId::Java && synced_cfg.java.backend != JavaBackendKind::Jdtls;

    let cmd_input = app.lsp_custom_cmd_inputs.get(&lang);
    let args_input = app.lsp_custom_args_inputs.get(&lang);
    let markers_input = app.lsp_root_markers_inputs.get(&lang);

    let mut card = v_flex()
        .p_2p5()
        .gap_1p5()
        .rounded_md()
        .bg(ui_tokens::card_surface_bg(theme))
        .border_1()
        .border_color(theme.border.opacity(0.85))
        .child(
            h_flex()
                .id(SharedString::from(format!(
                    "lsp-adv-toggle-{}",
                    lang.id_str()
                )))
                .justify_between()
                .items_center()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.lsp_advanced_expanded.remove(&lang) {
                        this.lsp_advanced_expanded.insert(lang);
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .child(
                            Icon::new(if adv_expanded {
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
                                .child("高级配置"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("自定义命令 · Root Markers · 恢复自动探测 · 强制重装"),
                ),
        );

    if adv_expanded {
        card = card.child(
            v_flex()
                .pt_1p5()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .gap_1p5()
                .when_some(st.probe, |col, p| {
                    col.child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("托管目录: {}", p.managed_dir.display())),
                    )
                })
                .when(lang == LspLangId::Java && !is_java_non_jdtls, |col| {
                    col.child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .w(px(96.))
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
                    .when_some(markers_input, |c, input| {
                        c.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(96.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Root Markers"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                })
                .when(lang != LspLangId::Java, |col| {
                    col.when_some(cmd_input, |c, input| {
                        c.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(96.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("自定义命令"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                    .when_some(args_input, |c, input| {
                        c.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(96.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("启动参数"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                    .when_some(markers_input, |c, input| {
                        c.child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .w(px(96.))
                                        .flex_shrink_0()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Root Markers"),
                                )
                                .child(div().flex_1().child(Input::new(input).small())),
                        )
                    })
                })
                .child(
                    h_flex()
                        .justify_end()
                        .gap_1p5()
                        .child(
                            Button::new(SharedString::from(format!(
                                "lsp-adv-reset-{}",
                                lang.id_str()
                            )))
                            .ghost()
                            .with_size(Size::XSmall)
                            .disabled(task_busy)
                            .icon(LucideIcon::RotateCcw)
                            .label("恢复自动探测")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.reset_lsp_lang_to_auto_probe(lang, window, cx);
                                if lang == LspLangId::Java {
                                    this.restart_active_java_lsp_async(cx);
                                }
                            })),
                        )
                        .when(st.allow_version_actions, |row| {
                            let reinstall_action = if st.installed {
                                LspInstallAction::Upgrade
                            } else {
                                LspInstallAction::Install
                            };
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "lsp-adv-reinstall-{}",
                                    lang.id_str()
                                )))
                                .secondary()
                                .with_size(Size::XSmall)
                                .disabled(task_busy)
                                .icon(LucideIcon::Download)
                                .label("强制覆盖重装")
                                .tooltip("即使当前已是最新版本也重新拉取或覆盖安装")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.run_lsp_install_action(lang, reinstall_action, cx);
                                })),
                            )
                        }),
                ),
        );
    }

    card.into_any_element()
}

fn render_lang_detail_panel(
    app: &ArbiterApp,
    synced_cfg: &MultiLspConfig,
    lang: LspLangId,
    all_statuses: &[LspStatusSnapshot],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let st = resolve_lang_install_view_state(app, synced_cfg, lang);
    let runtime_snap = highest_phase_for_lang(all_statuses, lang);

    let mut scroll = v_flex()
        .id(SharedString::from(format!(
            "lsp-detail-scroll-{}",
            lang.id_str()
        )))
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .pr_1()
        .gap_2p5()
        .child(render_lang_hero_card(
            app,
            synced_cfg,
            lang,
            &st,
            runtime_snap,
            theme,
            cx,
        ));

    if lang == LspLangId::Java {
        scroll = scroll.child(render_java_backend_config_section(
            app, st.probe, theme, cx,
        ));
    }

    if let Some(prereq_el) = render_prereq_summary_section(st.probe, theme) {
        scroll = scroll.child(prereq_el);
    }

    scroll = scroll.child(render_lang_advanced_section(
        app, synced_cfg, lang, &st, theme, cx,
    ));

    let mut panel = v_flex().flex_1().min_w(px(0.)).h_full().gap_2();

    let mut task_keys = vec![LspTaskKey::Lang(lang)];
    if lang == LspLangId::Java {
        task_keys.push(LspTaskKey::JavaJdk21);
    }
    for key in task_keys {
        let slug = key.id_slug();
        if let Some((_, busy_msg)) = app.lsp_tasks_busy.get(&key) {
            panel = panel.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "modal-lsp-task-busy-bar-{slug}"
                    )))
                    .flex_shrink_0()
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
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .truncate()
                            .child(busy_msg.clone()),
                    ),
            );
        }

        if let Some((is_err, title, detail)) = app.lsp_task_logs.get(&key) {
            let color = if *is_err {
                ui_tokens::semantic_danger(theme)
            } else {
                ui_tokens::semantic_success(theme)
            };
            let failed_cmd_opt = if *is_err {
                app.lsp_last_failed_cmds.get(&key).cloned()
            } else {
                None
            };
            let first_line = detail
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            let copy_text = format!("{title}\n{detail}");
            let tip_detail = detail.clone();
            let key_for_close = key.clone();

            panel = panel.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "modal-lsp-task-log-bar-{slug}"
                    )))
                    .flex_shrink_0()
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .border_1()
                    .border_color(color.opacity(0.32))
                    .bg(if *is_err {
                        ui_tokens::banner_danger_bg(theme)
                    } else {
                        ui_tokens::card_surface_bg(theme)
                    })
                    .tooltip(move |window, cx| Tooltip::new(tip_detail.clone()).build(window, cx))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .gap_1p5()
                            .items_center()
                            .child(
                                Icon::new(if *is_err {
                                    LucideIcon::TriangleAlert
                                } else {
                                    LucideIcon::CircleCheck
                                })
                                .size(px(13.))
                                .text_color(color),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color)
                                    .child(title.clone()),
                            )
                            .when(!first_line.is_empty(), |el| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .font_family("Menlo")
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(format!("· {first_line}")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .items_center()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "modal-lsp-log-copy-{slug}"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Copy)
                                .label("复制")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_text.clone(),
                                    ));
                                    this.set_notice(false, "已复制任务日志到剪贴板", cx);
                                })),
                            )
                            .when_some(failed_cmd_opt, |el, (target_t, cmd_f)| {
                                el.child(
                                    Button::new(SharedString::from(format!(
                                        "modal-lsp-log-run-term-{slug}"
                                    )))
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
                                Button::new(SharedString::from(format!(
                                    "modal-lsp-log-close-{slug}"
                                )))
                                .ghost()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.lsp_task_logs.remove(&key_for_close);
                                    this.lsp_last_failed_cmds.remove(&key_for_close);
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }
    }

    panel
        .child(scroll)
        .child(
            h_flex()
                .flex_shrink_0()
                .pt_2()
                .border_t_1()
                .border_color(theme.border.opacity(0.6))
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child("修改自定义命令、参数、Lombok 路径或 Root Markers 后点击保存生效"),
                )
                .child(
                    Button::new("lsp-detail-save-config")
                        .primary()
                        .with_size(Size::Small)
                        .icon(LucideIcon::Save)
                        .label("保存配置")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_multi_lsp_config_from_ui(cx);
                        })),
                ),
        )
        .into_any_element()
}

fn render_services_tab(
    app: &ArbiterApp,
    synced_cfg: &MultiLspConfig,
    all_statuses: &[LspStatusSnapshot],
    theme: &Theme,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    h_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_3()
        .child(render_services_nav_list(
            app,
            synced_cfg,
            all_statuses,
            theme,
            cx,
        ))
        .child(render_lang_detail_panel(
            app,
            synced_cfg,
            app.lsp_selected_lang,
            all_statuses,
            theme,
            cx,
        ))
        .into_any_element()
}

fn render_diagnostics_tab(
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
        .filter(|s| !matches!(s.phase, LspPhase::Idle | LspPhase::Error { .. }))
        .count();
    let max_active = app.multi_lsp_config.global.max_active_servers;

    let mut sorted_statuses = all_statuses.to_vec();
    sorted_statuses.sort_by(|a, b| {
        phase_priority(&b.phase)
            .cmp(&phase_priority(&a.phase))
            .then_with(|| b.last_used_secs.cmp(&a.last_used_secs))
            .then_with(|| a.key.lang_id.cmp(&b.key.lang_id))
            .then_with(|| a.key.repo_root.cmp(&b.key.repo_root))
    });

    let diag_snap = app
        .lsp_selected_diag_key
        .as_ref()
        .and_then(|key| sorted_statuses.iter().find(|s| &s.key == key).cloned())
        .or_else(|| select_diagnostic_snapshot(app));
    let selected_key = diag_snap.as_ref().map(|s| s.key.clone());

    let mut instance_list = v_flex()
        .id("lsp-diag-instance-scroll")
        .max_h(px(210.))
        .overflow_y_scroll()
        .gap_1();

    if sorted_statuses.is_empty() {
        instance_list = instance_list.child(
            div()
                .px_3()
                .py_2p5()
                .rounded(px(ui_tokens::RADIUS_SM))
                .bg(ui_tokens::card_surface_bg(theme))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("暂无活跃或异常的 LSP 会话实例（当前由本地轻索引驱动）"),
        );
    } else {
        for (idx, st) in sorted_statuses.iter().enumerate() {
            let (phase_text, phase_color) = phase_display(&st.phase, false, theme);
            let can_stop = !matches!(st.phase, LspPhase::Idle);
            let select_key = st.key.clone();
            let stop_key = st.key.clone();
            let restart_key = st.key.clone();
            let is_selected = selected_key.as_ref() == Some(&st.key);

            instance_list = instance_list.child(
                h_flex()
                    .id(SharedString::from(format!("lsp-diag-item-{idx}")))
                    .px_2p5()
                    .py_1p5()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded(px(ui_tokens::RADIUS_SM))
                    .cursor_pointer()
                    .bg(if is_selected {
                        theme.primary.opacity(0.1)
                    } else {
                        ui_tokens::card_surface_bg(theme)
                    })
                    .border_1()
                    .border_color(if is_selected {
                        theme.primary
                    } else {
                        theme.border.opacity(0.7)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.lsp_selected_diag_key = Some(select_key.clone());
                        cx.notify();
                    }))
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
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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

    let has_logs = diag_snap
        .as_ref()
        .is_some_and(|s| !s.recent_stderr.is_empty() || matches!(s.phase, LspPhase::Error { .. }));
    let line_count = diag_snap
        .as_ref()
        .map(|s| s.recent_stderr.len().min(MAX_STDERR_DIAG_LINES))
        .unwrap_or(0);
    let target_label = diag_snap
        .as_ref()
        .map(|s| {
            format!(
                "{} · {} · {}",
                s.key.lang_id.display_name(),
                s.server_label,
                short_root_label(&s.key.repo_root)
            )
        })
        .unwrap_or_else(|| "暂无选中实例".to_string());
    let log_content = match diag_snap {
        Some(snap)
            if !snap.recent_stderr.is_empty()
                || matches!(snap.phase, LspPhase::Error { .. }) =>
        {
            format_diag_log_text(&snap)
        }
        _ => "当前没有可展示的 LSP stderr 诊断输出（点击上方任意实例可切换查看）。".to_string(),
    };

    v_flex()
        .flex_1()
        .min_h(px(0.))
        .gap_2p5()
        .child(
            v_flex()
                .p_2p5()
                .gap_2()
                .rounded_lg()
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
                                        .child("活跃与异常会话池"),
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
                .child(instance_list),
        )
        .child(
            v_flex()
                .flex_1()
                .min_h(px(140.))
                .p_2p5()
                .gap_1p5()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(px(0.))
                                .gap_1p5()
                                .items_center()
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
                )
                .child(
                    div()
                        .id("lsp-stderr-diag-scroll")
                        .flex_1()
                        .min_h(px(80.))
                        .overflow_y_scroll()
                        .p_2p5()
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .bg(ui_tokens::card_surface_bg(theme))
                        .border_1()
                        .border_color(theme.border.opacity(0.6))
                        .font_family("Menlo")
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(log_content),
                ),
        )
        .into_any_element()
}

fn render_scheduling_tab(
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
    let ok_color = ui_tokens::semantic_success(theme);

    let home = arbiter_home();
    let managed_root = lsp_managed_root(&home);
    let jdtls_root = lsp_managed_dir_for_lang(&home, LspLangId::Java);
    let jdk_root = home.join("tools/jdk");
    let config_file = home.join("lsp_servers.toml");
    let version_cache_file = home.join("cache/lsp_version_status.json");

    let path_row = |label: &'static str, path: PathBuf| {
        h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .w(px(140.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .font_family("Menlo")
                    .text_xs()
                    .text_color(theme.foreground)
                    .truncate()
                    .child(path.display().to_string()),
            )
    };

    v_flex()
        .id("lsp-scheduling-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .gap_2p5()
        .child(
            v_flex()
                .p_3()
                .gap_2p5()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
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
                                .child("全局会话池与内存调度"),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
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
                                                "已就绪 {ready_langs}/{}",
                                                LspLangId::all().len()
                                            )),
                                    )
                                }),
                        ),
                )
                .child(
                    h_flex()
                        .gap_4()
                        .flex_wrap()
                        .items_center()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("最大并发活跃服务数 (1–8):"),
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
                                                    g.max_active_servers =
                                                        (g.max_active_servers + 1).min(8);
                                                },
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("空闲淘汰阈值:"),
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
                                                    g.idle_timeout_secs = g
                                                        .idle_timeout_secs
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
                                .gap_1p5()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("轻索引自动释放阈值:"),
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
                                                    g.light_index_idle_timeout_secs = (g
                                                        .light_index_idle_timeout_secs
                                                        + 60)
                                                        .min(3600);
                                                },
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                )
                .child(render_toggle_chip(
                    "lsp-global-unload-light",
                    global.unload_light_index_when_lsp_ready,
                    "LSP 就绪后自动释放轻量 AST 索引（降低内存占用）",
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
        .child(
            v_flex()
                .p_3()
                .gap_1p5()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("托管根目录与配置文件"),
                )
                .child(path_row("多语言 LSP 托管根目录", managed_root))
                .child(path_row("Java jdtls 托管目录", jdtls_root))
                .child(path_row("Java JDK 托管目录", jdk_root))
                .child(path_row("多语言 LSP 配置文件", config_file))
                .child(path_row("远端版本缓存文件", version_cache_file)),
        )
        .child(
            h_flex()
                .p_3()
                .gap_3()
                .justify_between()
                .items_center()
                .rounded_lg()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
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
                                .child("本机 Shell 环境探测"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("新安装 Go / Node / Python / Rust / Homebrew 工具链后，点击重探以刷新 env_probe.json、PATH 与全部 8 语言状态"),
                        ),
                )
                .child(
                    Button::new("lsp-scheduling-reprobe-shell")
                        .secondary()
                        .with_size(Size::Small)
                        .disabled(app.lsp_env_probing || app.java_lsp_checking)
                        .icon(LucideIcon::RefreshCw)
                        .label("一键重探本机 Shell 环境")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_lsp_shell_environment(cx);
                        })),
                ),
        )
        .into_any_element()
}

/// 独立顶级模态框：LSP 语言服务管理中心
pub fn render_lsp_settings_modal(
    app: &ArbiterApp,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let (w, h) = app.box_size("lsp-settings", 900.0, 640.0);
    let synced_cfg = synced_multi_lsp_config(app);

    let all_statuses = app.lsp.all_statuses();
    let active_count = all_statuses
        .iter()
        .filter(|s| !matches!(s.phase, LspPhase::Idle | LspPhase::Error { .. }))
        .count();
    let has_error = all_statuses
        .iter()
        .any(|s| matches!(s.phase, LspPhase::Error { .. }));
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
        .p_4()
        .gap_2p5()
        .rounded_xl()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.border)
        .shadow_xl()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(render_lsp_modal_header(
            app,
            &all_statuses,
            &synced_cfg,
            &theme,
            cx,
        ));

    if app.lsp_env_probing {
        card = card.child(
            h_flex()
                .id("modal-lsp-env-probing-bar")
                .flex_shrink_0()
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
                        .flex_1()
                        .min_w(px(0.))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .truncate()
                        .child("正在重探本机 Shell 环境与非忙碌语言工具链..."),
                ),
        );
    }

    if app.lsp_tasks_busy.len() > 1 {
        let mut ordered_busy: Vec<(LspTaskKey, &str)> = Vec::new();
        for &lang in LspLangId::all() {
            let lang_key = LspTaskKey::Lang(lang);
            if let Some((_, msg)) = app.lsp_tasks_busy.get(&lang_key) {
                ordered_busy.push((lang_key, msg.as_str()));
            }
            if lang == LspLangId::Java {
                let jdk_key = LspTaskKey::JavaJdk21;
                if let Some((_, msg)) = app.lsp_tasks_busy.get(&jdk_key) {
                    ordered_busy.push((jdk_key, msg.as_str()));
                }
            }
        }

        let mut summary_row = h_flex()
            .id("modal-lsp-concurrent-summary-bar")
            .flex_shrink_0()
            .px_2p5()
            .py_1()
            .gap_1p5()
            .items_center()
            .flex_wrap()
            .rounded_md()
            .bg(theme.primary.opacity(0.08))
            .border_1()
            .border_color(theme.primary.opacity(0.22))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .items_center()
                    .child(
                        Icon::new(LucideIcon::RefreshCw)
                            .size(px(12.))
                            .text_color(theme.primary),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(format!("并发进行中 ({})", ordered_busy.len())),
                    ),
            );

        for (key, msg) in ordered_busy {
            let slug = key.id_slug();
            let label = key.display_label();
            let target_lang = key.lang_id();
            let active_target = app.lsp_settings_tab == LspSettingsTab::Services
                && app.lsp_selected_lang == target_lang;
            let tip_text = format!("{label} · {msg}");
            summary_row = summary_row.child(
                h_flex()
                    .id(SharedString::from(format!("lsp-concurrent-pill-{slug}")))
                    .px_1p5()
                    .py_0p5()
                    .gap_1()
                    .items_center()
                    .max_w(px(220.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active_target {
                        theme.primary
                    } else {
                        theme.primary.opacity(0.3)
                    })
                    .bg(if active_target {
                        theme.primary.opacity(0.16)
                    } else {
                        theme.background
                    })
                    .hover(|s| s.bg(theme.primary.opacity(0.14)))
                    .tooltip(move |window, cx| Tooltip::new(tip_text.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.lsp_settings_tab = LspSettingsTab::Services;
                        this.lsp_selected_lang = target_lang;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(msg.to_string()),
                    ),
            );
        }

        card = card.child(summary_row);
    }

    if let Some(pending) = app.pending_uninstall_lsp.clone() {
        let danger = ui_tokens::semantic_danger(&theme);
        card = card.child(
            v_flex()
                .flex_shrink_0()
                .px_3()
                .py_1p5()
                .gap_1()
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
                                .truncate()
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
                .when(
                    !pending.target_path.trim().is_empty()
                        || !pending.command_preview.trim().is_empty(),
                    |el| {
                        let summary = match (
                            pending.target_path.trim().is_empty(),
                            pending.command_preview.trim().is_empty(),
                        ) {
                            (false, false) => format!(
                                "目标: {} · 命令: {}",
                                pending.target_path, pending.command_preview
                            ),
                            (false, true) => format!("目标: {}", pending.target_path),
                            (true, false) => format!("命令: {}", pending.command_preview),
                            (true, true) => String::new(),
                        };
                        el.child(
                            div()
                                .font_family("Menlo")
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(summary),
                        )
                    },
                ),
        );
    }

    let body = match app.lsp_settings_tab {
        LspSettingsTab::Services => {
            render_services_tab(app, &synced_cfg, &all_statuses, &theme, cx)
        }
        LspSettingsTab::Diagnostics => {
            render_diagnostics_tab(app, &all_statuses, &theme, cx)
        }
        LspSettingsTab::Scheduling => {
            render_scheduling_tab(app, active_count, ready_langs, &theme, cx)
        }
    };

    card.child(render_lsp_modal_tabs(
        app,
        all_statuses.len(),
        has_error,
        &theme,
        cx,
    ))
    .child(body)
    .child(render_box_resize_grip(
        "lsp-settings",
        (900.0, 640.0),
        (680.0, 460.0),
        &theme,
        cx,
    ))
    .into_any_element()
}

impl ArbiterApp {
    pub fn refresh_multi_lsp_probes(&mut self, cx: &mut Context<Self>) {
        let home = arbiter_home();
        let cfg = synced_multi_lsp_config(self);
        let skip_langs = self.busy_lsp_langs();
        let started_epochs = self.lsp_lang_result_epoch.clone();
        cx.spawn(async move |this, cx| {
            let statuses = cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::new();
                    for &lang in LspLangId::all() {
                        if !skip_langs.contains(&lang) {
                            out.push(probe_single_lsp_language(&home, &cfg, lang));
                        }
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let current_busy = app.busy_lsp_langs();
                for p in statuses {
                    let started_epoch = started_epochs.get(&p.lang_id).copied().unwrap_or(0);
                    let current_epoch =
                        app.lsp_lang_result_epoch.get(&p.lang_id).copied().unwrap_or(0);
                    if !current_busy.contains(&p.lang_id) && current_epoch == started_epoch {
                        app.upsert_lsp_probe_status(p);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_lsp_shell_environment(&mut self, cx: &mut Context<Self>) {
        if self.lsp_env_probing || self.java_lsp_checking {
            return;
        }
        self.lsp_env_probing = true;
        cx.notify();

        let home = arbiter_home();
        let bins = collect_lsp_shell_probe_bins(self);
        let java_cfg = self.java_lsp_config.clone();
        let multi_cfg = synced_multi_lsp_config(self);
        let skip_langs = self.busy_lsp_langs();
        let started_epochs = self.lsp_lang_result_epoch.clone();
        let skip_java_env = self.is_lsp_task_busy(&LspTaskKey::Lang(LspLangId::Java))
            && self.is_lsp_task_busy(&LspTaskKey::JavaJdk21);

        cx.spawn(async move |this, cx| {
            let (fresh_java, fresh_probes) = cx
                .background_executor()
                .spawn(async move {
                    refresh_env_probe_disk(&home, &bins);
                    set_extra_search_paths(collect_search_paths());
                    let java_status = if skip_java_env {
                        None
                    } else {
                        Some(probe_java_lsp_env(&home, &java_cfg))
                    };
                    let mut probes = Vec::new();
                    for &lang in LspLangId::all() {
                        if !skip_langs.contains(&lang) {
                            probes.push(probe_single_lsp_language(&home, &multi_cfg, lang));
                        }
                    }
                    (java_status, probes)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.lsp_env_probing = false;
                if let Some(fresh_java) = fresh_java {
                    app.merge_java_lsp_status(fresh_java);
                }
                let current_busy = app.busy_lsp_langs();
                let mut updated_count = 0usize;
                for p in fresh_probes {
                    let started_epoch = started_epochs.get(&p.lang_id).copied().unwrap_or(0);
                    let current_epoch =
                        app.lsp_lang_result_epoch.get(&p.lang_id).copied().unwrap_or(0);
                    if !current_busy.contains(&p.lang_id) && current_epoch == started_epoch {
                        app.upsert_lsp_probe_status(p);
                        updated_count += 1;
                    }
                }
                let notice = if updated_count == LspLangId::all().len() {
                    "已重探本机 Shell 环境并刷新全部 8 语言探测状态"
                } else {
                    "已重探本机 Shell 环境并刷新非忙碌语言探测状态"
                };
                app.set_notice(false, notice, cx);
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
