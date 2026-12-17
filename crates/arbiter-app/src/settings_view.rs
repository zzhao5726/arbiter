use anyhow::{Result, bail};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{
    AppPrefsConfig, AppThemeMode, ArbiterApp, GlobalCanvasView, OptionAsMeta,
    RailPinnedEntry, SettingsSection, TerminalCursorStyle, TerminalPrefsConfig,
    TerminalTriggerRule, TriggerAction, default_rail_pinned_entries, save_app_prefs,
    save_terminal_prefs,
};

const SECTIONS: [(SettingsSection, &str); 5] = [
    (SettingsSection::General, "通用与外观"),
    (SettingsSection::Terminal, "终端与快捷键"),
    (SettingsSection::Sessions, "会话管理"),
    (SettingsSection::Agents, "Agent 与协同"),
    (SettingsSection::AboutAndUpdates, "关于与更新"),
];

impl ArbiterApp {
    pub(crate) fn sessions_visible(&self) -> bool {
        matches!(
            self.active_global_view,
            Some(
                GlobalCanvasView::Sessions | GlobalCanvasView::Settings(SettingsSection::Sessions)
            )
        )
    }

    pub(crate) fn open_global_canvas(
        &mut self,
        view: GlobalCanvasView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_all_modals();
        self.show_global_search = false;
        self.settings_edit = None;
        self.sessions_center.cancel_selection();
        if let Some(ws_id) = self.active_workspace_id {
            for term in self.hub.workspace_terminals(ws_id) {
                term.set_focused(false);
            }
        }
        let previous_sessions_visible = self.sessions_visible();
        let update_settings = GlobalCanvasView::Settings(SettingsSection::AboutAndUpdates);
        let entering_update_settings = view == update_settings
            && self.active_global_view.as_ref() != Some(&update_settings);
        if self.active_global_view.as_ref() == Some(&update_settings) && view != update_settings {
            self.clear_updater_feedback();
        }
        self.active_global_view = Some(view);
        if entering_update_settings {
            self.observe_background_update_download();
        }
        if previous_sessions_visible && !self.sessions_visible() {
            self.sessions_center.release_snapshot();
        }
        match self.active_global_view {
            Some(
                GlobalCanvasView::Sessions | GlobalCanvasView::Settings(SettingsSection::Sessions),
            ) => {
                if !previous_sessions_visible {
                    self.open_sessions_center(window, cx);
                }
            }
            _ => {}
        }
        self.global_canvas_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn leave_global_canvas(&mut self) {
        self.usage_modal_agent = None;
        if let Some(view) = self.active_global_view.take() {
            self.settings_edit = None;
            self.sessions_center.release_snapshot();
            if view == GlobalCanvasView::Settings(SettingsSection::AboutAndUpdates) {
                self.clear_updater_feedback();
            }
            self.pending_uninstall_cli = None;
        }
    }

    pub(crate) fn open_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match section {
            SettingsSection::Agents => self.open_cli_settings(window, cx),
            SettingsSection::AboutAndUpdates => self.open_update_settings(false, window, cx),
            _ => self.open_global_canvas(GlobalCanvasView::Settings(section), window, cx),
        }
    }

    pub(crate) fn open_update_settings(
        &mut self,
        force_check: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = GlobalCanvasView::Settings(SettingsSection::AboutAndUpdates);
        let entering = self.active_global_view.as_ref() != Some(&view);
        self.open_global_canvas(view, window, cx);
        self.prepare_updater_settings(force_check, cx);
        if entering {
            self.observe_background_update_download();
        }
    }

    pub(crate) fn commit_terminal_prefs(
        &mut self,
        prefs: TerminalPrefsConfig,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        save_terminal_prefs(&prefs)?;
        let font_changed = self.terminal_prefs.font_size != prefs.font_size;
        for view in self.terminal_views.values() {
            view.update(cx, |v, cx| {
                if font_changed {
                    v.set_font_size(prefs.font_size, cx);
                }
                cx.notify();
            });
        }
        if self.terminal_prefs.theme_id != prefs.theme_id {
            self.hub.set_terminal_palette(crate::ui_tokens::terminal_theme_palette(
                &prefs.theme_id,
                cx.theme().is_dark(),
            ));
        }
        self.hub.set_terminal_shell_integration(prefs.shell_integration);
        self.hub.set_terminal_trigger_rules(&prefs.triggers);
        self.terminal_prefs = prefs;
        cx.notify();
        Ok(())
    }

    fn change_terminal_prefs(
        &mut self,
        change: impl FnOnce(&mut TerminalPrefsConfig),
        cx: &mut Context<Self>,
    ) {
        let mut prefs = self.terminal_prefs.clone();
        change(&mut prefs);
        if let Err(error) = self.commit_terminal_prefs(prefs, cx) {
            self.set_notice(true, format!("终端偏好保存失败：{error:#}"), cx);
        }
    }

    pub(crate) fn apply_app_appearance(&self, window: &mut Window, cx: &mut App) {
        match self.app_prefs.theme_mode {
            AppThemeMode::FollowSystem => Theme::sync_system_appearance(Some(window), cx),
            AppThemeMode::Light => Theme::change(ThemeMode::Light, Some(window), cx),
            AppThemeMode::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
        }
        self.hub.set_terminal_palette(crate::ui_tokens::terminal_theme_palette(
            &self.terminal_prefs.theme_id,
            cx.theme().is_dark(),
        ));
    }

    pub(crate) fn apply_interface_size(&self, window: &mut Window, cx: &App) {
        let size = self
            .app_prefs
            .interface_font_size
            .filter(|size| size.is_finite())
            .map(|size| px(size.clamp(12.0, 24.0)))
            .unwrap_or(cx.theme().font_size);
        window.set_rem_size(size);
    }

    fn commit_app_prefs(
        &mut self,
        prefs: AppPrefsConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        save_app_prefs(&prefs)?;
        let theme_changed = prefs.theme_mode != self.app_prefs.theme_mode;
        self.app_prefs = prefs;
        if theme_changed {
            self.apply_app_appearance(window, cx);
        }
        cx.notify();
        Ok(())
    }

    fn change_app_prefs(
        &mut self,
        change: impl FnOnce(&mut AppPrefsConfig),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut prefs = self.app_prefs.clone();
        change(&mut prefs);
        if let Err(error) = self.commit_app_prefs(prefs, window, cx) {
            self.set_notice(true, format!("应用偏好保存失败：{error:#}"), cx);
        }
    }
}

pub(crate) fn render_global_canvas(
    app: &mut ArbiterApp,
    view: GlobalCanvasView,
    window: &mut Window,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let back = Button::new("global-canvas-back")
        .ghost()
        .with_size(Size::Small)
        .icon(LucideIcon::ArrowLeft)
        .label("返回工作区")
        .on_click(cx.listener(|this, _, _, cx| {
            this.leave_global_canvas();
            cx.notify();
        }));
    let GlobalCanvasView::Settings(section) = view else {
        let content = match view {
            GlobalCanvasView::Sessions => crate::sessions_view::render(app, cx),
            GlobalCanvasView::Settings(_) => unreachable!(),
        };
        return v_flex()
            .size_full()
            .p_5()
            .gap_3()
            .min_h(px(0.))
            .child(h_flex().flex_shrink_0().child(back))
            .child(content)
            .into_any_element();
    };

    let nav = v_flex()
        .id("settings-nav")
        .h_full()
        .w(px(210.))
        .flex_shrink_0()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(theme.border)
        .p_3()
        .gap_1()
        .child(back)
        .child(
            div()
                .px_2()
                .py_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child("设置中心"),
        )
        .children(
            SECTIONS
                .into_iter()
                .enumerate()
                .map(|(index, (target, label))| {
                    div()
                        .id(("settings-section", index))
                        .px_2()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .text_sm()
                        .hover(|el| el.bg(theme.accent))
                        .when(target == section, |el| {
                            el.bg(theme.accent).font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.active_global_view != Some(GlobalCanvasView::Settings(target)) {
                                this.open_settings_section(target, window, cx);
                            }
                        }))
                }),
        );
    let content = match section {
        SettingsSection::Sessions => crate::sessions_view::render(app, cx),
        SettingsSection::Agents => crate::modals::render_cli_settings_content(app, window, cx),
        SettingsSection::AboutAndUpdates => crate::modals::render_updater_settings_content(app, cx),
        _ => render_basic_section(app, section, cx),
    };
    h_flex()
        .size_full()
        .items_start()
        .child(nav)
        .child(
            div()
                .h_full()
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .when(
                    matches!(section, SettingsSection::Sessions),
                    |el| el.p_5(),
                )
                .child(content),
        )
        .into_any_element()
}

fn render_basic_section(
    app: &ArbiterApp,
    section: SettingsSection,
    cx: &mut Context<ArbiterApp>,
) -> AnyElement {
    let title = SECTIONS
        .iter()
        .find(|(target, _)| *target == section)
        .unwrap()
        .1;
    let panel = v_flex()
        .id(("settings-content", section as usize))
        .size_full()
        .overflow_y_scroll()
        .items_stretch()
        .p_5()
        .gap_3()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        );
    match section {
        SettingsSection::General => panel.child(render_general(app, cx)),
        SettingsSection::Terminal => panel.child(render_terminal(app, cx)),
        _ => panel,
    }
    .into_any_element()
}

fn setting_row(label: &'static str, control: impl IntoElement) -> Div {
    h_flex()
        .gap_2()
        .flex_wrap()
        .justify_between()
        .items_center()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
        .child(control)
}

fn setting_group(title: &'static str, theme: &Theme) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
}

fn toggle(
    id: &'static str,
    label: &'static str,
    checked: bool,
    cx: &mut Context<ArbiterApp>,
    change: impl Fn(&mut ArbiterApp, &mut Window, &mut Context<ArbiterApp>) + 'static,
) -> impl IntoElement {
    let theme = cx.theme().clone();
    h_flex()
        .id(id)
        .gap_2()
        .p_1()
        .rounded_sm()
        .cursor_pointer()
        .text_sm()
        .hover(|el| el.bg(theme.accent))
        .child(crate::modals::render_modern_checkbox(checked, &theme))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| change(this, window, cx)))
}

fn choices<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: &[(T, &'static str)],
    selected: T,
    cx: &mut Context<ArbiterApp>,
    change: impl Fn(&mut ArbiterApp, T, &mut Window, &mut Context<ArbiterApp>) + Copy + 'static,
) -> Div {
    h_flex()
        .gap_1()
        .flex_wrap()
        .children(options.iter().enumerate().map(|(index, &(value, label))| {
            let button = Button::new((id, index))
                .with_size(Size::XSmall)
                .label(label);
            let button = if value == selected {
                button.primary()
            } else {
                button.secondary()
            };
            button.on_click(cx.listener(move |this, _, window, cx| {
                if value != selected {
                    change(this, value, window, cx);
                }
            }))
        }))
}

fn render_general(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Div {
    let theme = cx.theme().clone();
    let prefs = &app.app_prefs;
    v_flex()
        .gap_3()
        .child(
            setting_group("外观", &theme)
                .child(setting_row(
                    "应用主题",
                    choices(
                        "app-theme",
                        &[
                            (AppThemeMode::FollowSystem, "跟随系统"),
                            (AppThemeMode::Light, "浅色"),
                            (AppThemeMode::Dark, "深色"),
                        ],
                        prefs.theme_mode,
                        cx,
                        |app, mode, window, cx| {
                            app.change_app_prefs(|p| p.theme_mode = mode, window, cx);
                        },
                    ),
                ))
                .child(editable(
                    app,
                    EditField::InterfaceSize,
                    "界面字号（12–24 px）",
                    prefs
                        .interface_font_size
                        .map(|size| size.to_string())
                        .unwrap_or_default(),
                    "默认字号",
                    cx,
                )),
        )
        .child(setting_group("编辑器", &theme).child(toggle(
            "editor-auto-save",
            "自动保存修改",
            app.editor_auto_save,
            cx,
            |app, _, cx| app.toggle_editor_auto_save(cx),
        )))
        .child(render_rail_pin_settings(app, cx))
        .child(
            setting_group("通知偏好", &theme)
                .child(toggle(
                    "app-notification-popup",
                    "应用内通知弹窗",
                    prefs.notification_popup,
                    cx,
                    |app, window, cx| {
                        app.change_app_prefs(
                            |p| p.notification_popup = !p.notification_popup,
                            window,
                            cx,
                        );
                    },
                ))
                .child(toggle(
                    "app-notification-sound",
                    "通知提示音",
                    prefs.notification_sound,
                    cx,
                    |app, window, cx| {
                        app.change_app_prefs(
                            |p| p.notification_sound = !p.notification_sound,
                            window,
                            cx,
                        );
                    },
                )),
        )
}

fn render_rail_pin_settings(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Div {
    let theme = cx.theme().clone();
    let pins = &app.app_prefs.rail_pinned_entries;
    let is_full = pins.len() == RailPinnedEntry::LIMIT;
    let other_entries = RailPinnedEntry::ALL
        .iter()
        .filter(|entry| !pins.contains(entry));
    setting_group("侧栏底部快捷入口（最多 2 项）", &theme)
        .child(setting_row(
            "设置 · 始终固定在第一位",
            Button::new("rail-pins-default")
                .ghost()
                .with_size(Size::XSmall)
                .label("恢复默认")
                .on_click(cx.listener(|app, _, window, cx| {
                    app.change_app_prefs(
                        |prefs| prefs.rail_pinned_entries = default_rail_pinned_entries(),
                        window,
                        cx,
                    );
                })),
        ))
        .children(
            pins.iter()
                .chain(other_entries)
                .copied()
                .enumerate()
                .map(|(index, entry)| {
                    let pinned = index < pins.len();
                    let enabled = pinned || !is_full;
                    let id = entry as usize;
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .child(
                            h_flex()
                                .id(("rail-pin", id))
                                .flex_1()
                                .gap_2()
                                .p_1()
                                .rounded_sm()
                                .text_sm()
                                .child(crate::modals::render_modern_checkbox(pinned, &theme))
                                .child(entry.label())
                                .when(!enabled, |el| el.text_color(theme.muted_foreground))
                                .when(enabled, |el| {
                                    el.cursor_pointer()
                                        .hover(|el| el.bg(theme.accent))
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            app.change_app_prefs(
                                                |prefs| {
                                                    let pins = &mut prefs.rail_pinned_entries;
                                                    if pinned {
                                                        pins.retain(|candidate| {
                                                            *candidate != entry
                                                        });
                                                    } else {
                                                        pins.push(entry);
                                                    }
                                                },
                                                window,
                                                cx,
                                            );
                                        }))
                                }),
                        )
                        .when(pinned, |el| {
                            el.child(
                                Button::new(("rail-pin-up", id))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowUp)
                                    .tooltip("向前移动")
                                    .disabled(index == 0)
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.change_app_prefs(
                                            |prefs| {
                                                prefs.rail_pinned_entries.swap(index, index - 1)
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(("rail-pin-down", id))
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .icon(LucideIcon::ArrowDown)
                                    .tooltip("向后移动")
                                    .disabled(index + 1 == pins.len())
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.change_app_prefs(
                                            |prefs| {
                                                prefs.rail_pinned_entries.swap(index, index + 1)
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        })
                }),
        )
}

const TERMINAL_THEMES: [(&str, &str); 7] = [
    ("system-auto", "跟随系统"),
    ("arbiter-dark", "Arbiter Dark"),
    ("catppuccin-mocha", "Catppuccin Mocha"),
    ("tokyo-night", "Tokyo Night"),
    ("one-dark", "One Dark"),
    ("github-light", "GitHub Light"),
    ("catppuccin-latte", "Catppuccin Latte"),
];

fn render_terminal(app: &ArbiterApp, cx: &mut Context<ArbiterApp>) -> Div {
    let theme = cx.theme().clone();
    let p = &app.terminal_prefs;
    macro_rules! terminal_toggle {
        ($field:ident, $label:literal) => {
            toggle(stringify!($field), $label, p.$field, cx, |app, _, cx| {
                app.change_terminal_prefs(|p| p.$field = !p.$field, cx);
            })
        };
    }
    let selected_theme = TERMINAL_THEMES
        .iter()
        .find_map(|&(id, _)| (id == p.theme_id).then_some(id))
        .unwrap_or("");
    v_flex()
        .gap_3()
        .child(
            setting_group("字体与排版", &theme)
                .child(editable(
                    app,
                    EditField::FontFamily,
                    "主等宽字体",
                    p.font_family.clone(),
                    "自动选择",
                    cx,
                ))
                .child(editable(
                    app,
                    EditField::FallbackFonts,
                    "Nerd / CJK 回退字体（逗号分隔）",
                    p.fallback_fonts.join(", "),
                    "系统默认回退",
                    cx,
                ))
                .child(editable(
                    app,
                    EditField::FontSize,
                    "终端字号（9–28 px）",
                    p.font_size.to_string(),
                    "",
                    cx,
                ))
                .child(editable(
                    app,
                    EditField::LineHeight,
                    "行高倍率（1–3）",
                    p.line_height_scale.to_string(),
                    "",
                    cx,
                ))
                .child(terminal_toggle!(ligatures, "字体连字")),
        )
        .child(
            setting_group("配色与光标", &theme)
                .child(setting_row(
                    "终端配色",
                    choices(
                        "terminal-theme",
                        &TERMINAL_THEMES,
                        selected_theme,
                        cx,
                        |app, value, _, cx| {
                            app.change_terminal_prefs(|p| p.theme_id = value.into(), cx);
                        },
                    ),
                ))
                .child(terminal_toggle!(min_contrast_enabled, "最低文字对比度校正"))
                .when(p.min_contrast_enabled, |el| {
                    el.child(editable(
                        app,
                        EditField::Contrast,
                        "最低对比度阈值（1–21）",
                        p.min_contrast.to_string(),
                        "",
                        cx,
                    ))
                })
                .child(setting_row(
                    "光标样式",
                    choices(
                        "terminal-cursor",
                        &[
                            (TerminalCursorStyle::Block, "块状"),
                            (TerminalCursorStyle::Beam, "竖线"),
                            (TerminalCursorStyle::Underline, "下划线"),
                        ],
                        p.cursor_style,
                        cx,
                        |app, value, _, cx| {
                            app.change_terminal_prefs(|p| p.cursor_style = value, cx)
                        },
                    ),
                ))
                .child(terminal_toggle!(cursor_blink, "光标闪烁")),
        )
        .child(
            setting_group("输入与窗格", &theme)
                .child(setting_row(
                    "Option as Meta",
                    choices(
                        "option-as-meta",
                        &[
                            (OptionAsMeta::None, "关闭"),
                            (OptionAsMeta::Left, "左侧"),
                            (OptionAsMeta::Both, "双侧"),
                        ],
                        p.option_as_meta,
                        cx,
                        |app, value, _, cx| {
                            app.change_terminal_prefs(|p| p.option_as_meta = value, cx)
                        },
                    ),
                ))
                .child(terminal_toggle!(copy_on_select, "选中即复制"))
                .child(terminal_toggle!(smart_copy_unwrap, "智能合并跨行复制"))
                .child(terminal_toggle!(scroll_on_keystroke, "键入时滚动到底部"))
                .child(terminal_toggle!(
                    shell_integration,
                    "启用 Shell Integration"
                ))
                .child(terminal_toggle!(
                    confirm_close_active,
                    "关闭运行中终端前确认"
                ))
                .child(terminal_toggle!(dim_inactive_panes, "非活跃窗格变暗"))
                .child(editable(
                    app,
                    EditField::WordSeparators,
                    "选词分隔符",
                    p.word_separators.clone(),
                    "默认分隔符",
                    cx,
                )),
        )
        .child(render_triggers(app, &theme, cx))
        .child(
            setting_group("快捷键参考", &theme)
                .child(setting_row(
                    "设置 / 全局搜索",
                    if cfg!(target_os = "macos") {
                        "⌘, / ⌘P"
                    } else {
                        "Ctrl+, / Ctrl+Shift+P"
                    },
                ))
                .child(setting_row(
                    "终端字号放大 / 缩小 / 复位",
                    if cfg!(target_os = "macos") {
                        "⌘= / ⌘- / ⌘0"
                    } else {
                        "Ctrl+= / Ctrl+- / Ctrl+0"
                    },
                ))
                .child(setting_row(
                    "原样复制（保留换行）",
                    if cfg!(target_os = "macos") {
                        "⌘⇧C"
                    } else {
                        "Ctrl+Alt+C"
                    },
                )),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditField {
    InterfaceSize,
    FontFamily,
    FallbackFonts,
    FontSize,
    LineHeight,
    Contrast,
    WordSeparators,
    NewRule,
    Pattern(usize),
    Foreground(usize),
    Background(usize),
    NotificationTitle(usize),
}

pub(crate) struct SettingsEdit {
    field: EditField,
    input: Entity<InputState>,
    error: Option<String>,
}

impl ArbiterApp {
    fn start_settings_edit(
        &mut self,
        field: EditField,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(value, window, cx);
            input.focus(window, cx);
            input
        });
        self.settings_edit = Some(SettingsEdit {
            field,
            input,
            error: None,
        });
        cx.notify();
    }

    fn save_settings_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.settings_edit else {
            return;
        };
        let field = edit.field;
        let raw = edit.input.read(cx).value();
        match self.save_settings_value(field, &raw, window, cx) {
            Ok(()) => {
                self.settings_edit = None;
                self.global_canvas_focus.focus(window, cx);
            }
            Err(err) => {
                if let Some(edit) = self.settings_edit.as_mut() {
                    edit.error = Some(format!("{err:#}"));
                }
            }
        }
        cx.notify();
    }

    fn save_settings_value(
        &mut self,
        field: EditField,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let text = raw.trim();
        let number = |lo, hi| -> Result<f32> {
            match text.parse::<f32>() {
                Ok(value) if (lo..=hi).contains(&value) => Ok(value),
                _ => bail!("请输入 {lo}–{hi} 之间的数值。"),
            }
        };
        if field == EditField::InterfaceSize {
            let mut prefs = self.app_prefs.clone();
            prefs.interface_font_size = if text.is_empty() {
                None
            } else {
                Some(number(12.0, 24.0)?)
            };
            return self.commit_app_prefs(prefs, window, cx);
        }
        let validate_pattern = || -> Result<()> {
            if text.is_empty() {
                bail!("正则表达式不能为空。");
            }
            regex::Regex::new(raw).map_err(|err| anyhow::anyhow!("正则表达式无效：{err}"))?;
            Ok(())
        };
        let mut prefs = self.terminal_prefs.clone();
        match field {
            EditField::InterfaceSize => unreachable!(),
            EditField::FontFamily => prefs.font_family = text.into(),
            EditField::FallbackFonts => {
                prefs.fallback_fonts = text
                    .split([',', '，'])
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            EditField::FontSize => prefs.font_size = number(9.0, 28.0)?,
            EditField::LineHeight => prefs.line_height_scale = number(1.0, 3.0)?,
            EditField::Contrast => prefs.min_contrast = number(1.0, 21.0)?,
            EditField::WordSeparators => prefs.word_separators = raw.into(),
            EditField::NewRule => {
                validate_pattern()?;
                prefs.triggers.push(TerminalTriggerRule {
                    id: uuid::Uuid::new_v4().to_string(),
                    pattern: raw.into(),
                    enabled: true,
                    ..Default::default()
                });
            }
            EditField::Pattern(index) => {
                validate_pattern()?;
                prefs.triggers[index].pattern = raw.into();
            }
            EditField::Foreground(index) | EditField::Background(index) => {
                let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6);
                if !text.is_empty()
                    && !hex.is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    bail!("请输入 #RRGGBB 格式的颜色，或留空使用默认颜色。");
                }
                if let TriggerAction::Highlight { fg, bg } = &mut prefs.triggers[index].action {
                    *if field == EditField::Foreground(index) {
                        fg
                    } else {
                        bg
                    } = text.into();
                }
            }
            EditField::NotificationTitle(index) => {
                if let TriggerAction::Notify { title } = &mut prefs.triggers[index].action {
                    *title = text.into();
                }
            }
        }
        self.commit_terminal_prefs(prefs, cx)
    }
}

fn editable(
    app: &ArbiterApp,
    field: EditField,
    label: &'static str,
    value: String,
    empty: &'static str,
    cx: &mut Context<ArbiterApp>,
) -> Div {
    if let Some(edit) = app
        .settings_edit
        .as_ref()
        .filter(|edit| edit.field == field)
    {
        let danger = crate::ui_tokens::semantic_danger(cx.theme());
        return v_flex()
            .gap_1()
            .child(div().text_sm().child(label))
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(&edit.input)))
                    .child(
                        Button::new("prefs-edit-save")
                            .primary()
                            .with_size(Size::Small)
                            .label("保存")
                            .on_click(
                                cx.listener(|app, _, window, cx| {
                                    app.save_settings_edit(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("prefs-edit-cancel")
                            .ghost()
                            .with_size(Size::Small)
                            .label("取消")
                            .on_click(cx.listener(|app, _, window, cx| {
                                app.settings_edit = None;
                                app.global_canvas_focus.focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(edit.error.clone(), |el, err| {
                el.child(div().text_xs().text_color(danger).child(err))
            });
    }
    let display = if value.is_empty() {
        empty.into()
    } else {
        value.clone()
    };
    let color = cx.theme().muted_foreground;
    setting_row(
        label,
        h_flex()
            .gap_2()
            .max_w_full()
            .min_w(px(0.))
            .child(
                div()
                    .max_w(px(280.))
                    .truncate()
                    .text_xs()
                    .text_color(color)
                    .child(display),
            )
            .child(
                Button::new(SharedString::from(format!("prefs-edit-{label}")))
                    .secondary()
                    .with_size(Size::XSmall)
                    .label(if field == EditField::NewRule {
                        "添加"
                    } else {
                        "编辑"
                    })
                    .on_click(cx.listener(move |app, _, window, cx| {
                        app.start_settings_edit(field, &value, window, cx)
                    })),
            ),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleAction {
    Approval,
    Highlight,
    Notify,
}

fn render_triggers(app: &ArbiterApp, theme: &Theme, cx: &mut Context<ArbiterApp>) -> Div {
    let editing = app.settings_edit.is_some();
    let mut group = setting_group("输出触发规则（正则）", theme);
    for (index, rule) in app.terminal_prefs.triggers.iter().enumerate() {
        let selected = match rule.action {
            TriggerAction::ApprovalDetect => RuleAction::Approval,
            TriggerAction::Highlight { .. } => RuleAction::Highlight,
            TriggerAction::Notify { .. } => RuleAction::Notify,
        };
        group = group.child(
            v_flex()
                .id(("trigger-rule", index))
                .gap_2()
                .p_2()
                .rounded_md()
                .bg(theme.secondary.opacity(0.4))
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("规则 {}", index + 1)),
                        )
                        .child(
                            Button::new("remove-rule")
                                .ghost()
                                .with_size(Size::XSmall)
                                .label("删除规则")
                                .disabled(editing)
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.change_terminal_prefs(
                                        |p| {
                                            p.triggers.remove(index);
                                        },
                                        cx,
                                    );
                                })),
                        ),
                )
                .child(editable(
                    app,
                    EditField::Pattern(index),
                    "正则表达式",
                    rule.pattern.clone(),
                    "",
                    cx,
                ))
                .child(toggle(
                    "trigger-enabled",
                    "启用规则",
                    rule.enabled,
                    cx,
                    move |app, _, cx| {
                        app.change_terminal_prefs(
                            |p| p.triggers[index].enabled = !p.triggers[index].enabled,
                            cx,
                        );
                    },
                ))
                .child(toggle(
                    "trigger-case",
                    "区分大小写",
                    rule.case_sensitive,
                    cx,
                    move |app, _, cx| {
                        app.change_terminal_prefs(
                            |p| {
                                p.triggers[index].case_sensitive = !p.triggers[index].case_sensitive
                            },
                            cx,
                        );
                    },
                ))
                .child(setting_row(
                    "触发动作",
                    choices(
                        "trigger-action",
                        &[
                            (RuleAction::Approval, "审批识别"),
                            (RuleAction::Highlight, "高亮"),
                            (RuleAction::Notify, "通知"),
                        ],
                        selected,
                        cx,
                        move |app, action, _, cx| {
                            app.settings_edit = None;
                            app.change_terminal_prefs(
                                |p| {
                                    p.triggers[index].action = match action {
                                        RuleAction::Approval => TriggerAction::ApprovalDetect,
                                        RuleAction::Highlight => TriggerAction::Highlight {
                                            fg: String::new(),
                                            bg: String::new(),
                                        },
                                        RuleAction::Notify => TriggerAction::Notify {
                                            title: String::new(),
                                        },
                                    }
                                },
                                cx,
                            );
                        },
                    ),
                ))
                .children(match &rule.action {
                    TriggerAction::ApprovalDetect => vec![],
                    TriggerAction::Highlight { fg, bg } => vec![
                        editable(
                            app,
                            EditField::Foreground(index),
                            "前景色（#RRGGBB）",
                            fg.clone(),
                            "默认",
                            cx,
                        ),
                        editable(
                            app,
                            EditField::Background(index),
                            "背景色（#RRGGBB）",
                            bg.clone(),
                            "默认",
                            cx,
                        ),
                    ],
                    TriggerAction::Notify { title } => vec![editable(
                        app,
                        EditField::NotificationTitle(index),
                        "通知标题",
                        title.clone(),
                        "默认",
                        cx,
                    )],
                }),
        );
    }
    group.child(editable(
        app,
        EditField::NewRule,
        "新增正则规则",
        String::new(),
        "",
        cx,
    ))
}
