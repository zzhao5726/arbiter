use arbiter_swarm::AgentState;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::{Icon, Theme};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

// ---------------------------------------------------------------------------
// 统一布局尺寸与圆角尺度
// ---------------------------------------------------------------------------

pub const TITLE_BAR_H: f32 = 44.0;
pub const TOOLBAR_H: f32 = 36.0;
pub const FILE_TABS_H: f32 = 32.0;
pub const RAIL_ROW_H: f32 = 28.0;
pub const TREE_ROW_H: f32 = 26.0;
pub const SEGMENT_H: f32 = 24.0;

#[allow(dead_code)]
pub const STAGE_BAR_H: f32 = 44.0;
#[allow(dead_code)]
pub const SUBBAR_H: f32 = 36.0;
#[allow(dead_code)]
pub const BANNER_H: f32 = 32.0;
#[allow(dead_code)]
pub const BOARD_LIST_W: f32 = 320.0;
#[allow(dead_code)]
pub const BOARD_ROW_H: f32 = 40.0;

pub const RADIUS_SM: f32 = 4.0;
pub const RADIUS_MD: f32 = 6.0;
pub const RADIUS_LG: f32 = 8.0;
pub const RADIUS_XL: f32 = 12.0;

// ---------------------------------------------------------------------------
// 语义色彩阶梯与终端调色板
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct SemanticTone {
    pub fg: Hsla,
    pub bg: Hsla,
    pub border: Hsla,
}

#[derive(Clone, Copy)]
pub struct TerminalPalette {
    pub outer_frame_bg: Hsla,
    pub outer_frame_border: Hsla,
    pub canvas_bg: Hsla,
    pub split_track_bg: Hsla,
    pub pane_header_bg: Hsla,
    pub pane_border: Hsla,
    pub pane_active_border: Hsla,
    pub fg_primary: Hsla,
    pub fg_secondary: Hsla,
    pub fg_muted: Hsla,
    pub cursor_bg: Hsla,
    pub selection_bg: Hsla,
    pub scrollback_badge_bg: Hsla,
    pub scrollback_badge_fg: Hsla,
    pub btn_bg: Hsla,
    pub btn_hover_bg: Hsla,
    pub scrollbar_track_bg: Hsla,
    pub scrollbar_thumb_bg: Hsla,
    pub scrollbar_thumb_hover_bg: Hsla,
    pub search_match_bg: Hsla,
    pub search_current_bg: Hsla,
    pub context_menu_bg: Hsla,
    pub context_menu_border: Hsla,
}

pub fn terminal_theme_palette(id: &str, dark: bool) -> arbiter_swarm::terminal::TerminalPalette {
    use arbiter_swarm::terminal::TerminalPalette as Palette;
    let id = if id == "system-auto" {
        if dark { "arbiter-dark" } else { "github-light" }
    } else {
        id
    };
    let (fg, bg, cursor, ansi) = match id {
        "catppuccin-mocha" => (
            0xcdd6f4,
            0x1e1e2e,
            0xf5e0dc,
            [
                0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xbac2de,
                0x585b70, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
            ],
        ),
        "catppuccin-latte" => (
            0x4c4f69,
            0xeff1f5,
            0xdc8a78,
            [
                0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
                0x6c6f85, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xbcc0cc,
            ],
        ),
        "tokyo-night" => (
            0xc0caf5,
            0x1a1b26,
            0xc0caf5,
            [
                0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xc0caf5,
            ],
        ),
        "one-dark" => (
            0xabb2bf,
            0x282c34,
            0x528bff,
            [
                0x282c34, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xffffff,
            ],
        ),
        "github-light" => (
            0x24292f,
            0xffffff,
            0x0969da,
            [
                0x24292f, 0xcf222e, 0x116329, 0x4d2d00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f,
            ],
        ),
        _ => return Palette::default(),
    };
    Palette {
        fg,
        bg,
        cursor,
        ansi,
    }
}

impl TerminalPalette {
    pub fn with_terminal_theme(
        mut self,
        palette: arbiter_swarm::terminal::TerminalPalette,
    ) -> Self {
        self.canvas_bg = rgb(palette.bg).into();
        self.fg_primary = rgb(palette.fg).into();
        self.fg_secondary = self.fg_primary.opacity(0.8);
        self.fg_muted = self.fg_primary.opacity(0.58);
        self.cursor_bg = rgb(palette.cursor).into();
        self.pane_header_bg = self.canvas_bg;
        self
    }
}

pub fn terminal_contrast(fg: u32, bg: u32, threshold: f32) -> u32 {
    if threshold <= 1.0 || fg == bg {
        return fg;
    }
    let channels = |color: u32| [(color >> 16) & 255, (color >> 8) & 255, color & 255];
    let linear = |value: u32| {
        let v = value as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let brightness = |color| {
        let [r, g, b] = channels(color).map(linear);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let background = brightness(bg);
    let contrast = |color| {
        let fg = brightness(color);
        (fg.max(background) + 0.05) / (fg.min(background) + 0.05)
    };
    if contrast(fg) >= threshold {
        return fg;
    }
    let lighten = contrast(0xffffff) >= contrast(0);
    let target = if lighten { 255.0 } else { 0.0 };
    let blend = |ratio: f32| {
        let [r, g, b] =
            channels(fg).map(|v| (v as f32 + (target - v as f32) * ratio).round() as u32);
        (r << 16) | (g << 8) | b
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..10 {
        let mid = (low + high) / 2.0;
        if contrast(blend(mid)) >= threshold {
            high = mid;
        } else {
            low = mid;
        }
    }
    blend(high)
}

#[derive(Clone, Copy)]
pub struct UiTokens {
    pub is_dark: bool,
    pub surface_elevated: Hsla,
    pub surface_overlay: Hsla,
    pub row_hover: Hsla,
    pub row_active: Hsla,
    pub border_subtle: Hsla,
    pub border_default: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent_soft: Hsla,
    pub success: SemanticTone,
    pub warning: SemanticTone,
    pub danger: SemanticTone,
    pub info: SemanticTone,
    pub purple: SemanticTone,
    pub diff_add_bg: Hsla,
    pub diff_add_fg: Hsla,
    pub diff_del_bg: Hsla,
    pub diff_del_fg: Hsla,
    pub modal_backdrop: Hsla,
    pub terminal: TerminalPalette,
}

impl UiTokens {
    pub fn from_theme(theme: &Theme) -> Self {
        let dark = theme.is_dark();

        let success = SemanticTone {
            fg: semantic_success(theme),
            bg: if dark {
                rgb(0x166534).opacity(0.24).into()
            } else {
                rgb(0xecfdf5).into()
            },
            border: if dark {
                rgb(0x22c55e).opacity(0.35).into()
            } else {
                rgb(0xa7f3d0).into()
            },
        };
        let warning = SemanticTone {
            fg: semantic_warning(theme),
            bg: banner_warning_bg(theme),
            border: if dark {
                rgb(0xf59e0b).opacity(0.36).into()
            } else {
                rgb(0xfde68a).into()
            },
        };
        let danger = SemanticTone {
            fg: semantic_danger(theme),
            bg: banner_danger_bg(theme),
            border: if dark {
                rgb(0xef4444).opacity(0.38).into()
            } else {
                rgb(0xfecaca).into()
            },
        };
        let info = SemanticTone {
            fg: semantic_info(theme),
            bg: if dark {
                rgb(0x1e3a8a).opacity(0.28).into()
            } else {
                rgb(0xeff6ff).into()
            },
            border: if dark {
                rgb(0x60a5fa).opacity(0.36).into()
            } else {
                rgb(0xbfdbfe).into()
            },
        };
        let purple = SemanticTone {
            fg: semantic_purple(theme),
            bg: if dark {
                rgb(0x4c1d95).opacity(0.28).into()
            } else {
                rgb(0xf5f3ff).into()
            },
            border: if dark {
                rgb(0xa78bfa).opacity(0.35).into()
            } else {
                rgb(0xddd6fe).into()
            },
        };
        let terminal = TerminalPalette {
            outer_frame_bg: if dark {
                terminal_split_track_bg().into()
            } else {
                rgb(0xeef1f6).into()
            },
            outer_frame_border: if dark {
                terminal_pane_border().into()
            } else {
                rgb(0xd4dae4).into()
            },
            canvas_bg: terminal_canvas_bg().into(),
            split_track_bg: terminal_split_track_bg().into(),
            pane_header_bg: terminal_pane_header_bg().into(),
            pane_border: terminal_pane_border().into(),
            pane_active_border: theme.primary.opacity(if dark { 0.65 } else { 0.55 }),
            fg_primary: rgb(0xe6edf3).into(),
            fg_secondary: rgb(0x9da7b3).into(),
            fg_muted: rgb(0x6e7681).into(),
            cursor_bg: if dark {
                rgb(0x60a5fa).into()
            } else {
                rgb(0x3b82f6).into()
            },
            selection_bg: rgba(0x3b82f648).into(),
            scrollback_badge_bg: rgb(0x1f2937).opacity(0.92).into(),
            scrollback_badge_fg: rgb(0x93c5fd).into(),
            btn_bg: rgb(0x262b36).into(),
            btn_hover_bg: rgb(0x323846).into(),
            scrollbar_track_bg: if dark {
                rgba(0xffffff0a).into()
            } else {
                rgba(0x0f172a0a).into()
            },
            scrollbar_thumb_bg: if dark {
                rgba(0x9da7b34d).into()
            } else {
                rgba(0x64748b59).into()
            },
            scrollbar_thumb_hover_bg: if dark {
                rgba(0xe6edf380).into()
            } else {
                rgba(0x33415580).into()
            },
            search_match_bg: if dark {
                rgba(0xfbbf2444).into()
            } else {
                rgba(0xf59e0b44).into()
            },
            search_current_bg: if dark {
                rgba(0xf9731699).into()
            } else {
                rgba(0xea580c88).into()
            },
            context_menu_bg: theme.popover,
            context_menu_border: theme.border,
        };
        Self {
            is_dark: dark,
            surface_elevated: card_surface_bg(theme),
            surface_overlay: if dark {
                theme.popover
            } else {
                rgb(0xffffff).into()
            },
            row_hover: if dark {
                theme.muted.opacity(0.58)
            } else {
                rgb(0xf3f4f6).into()
            },
            row_active: active_row_bg(theme),
            border_subtle: if dark {
                theme.border.opacity(0.55)
            } else {
                rgb(0xf0f2f5).into()
            },
            border_default: if dark {
                theme.border
            } else {
                rgb(0xe5e7eb).into()
            },
            text_primary: if dark {
                theme.foreground
            } else {
                rgb(0x111827).into()
            },
            text_secondary: if dark {
                theme.muted_foreground
            } else {
                rgb(0x6b7280).into()
            },
            text_muted: if dark {
                theme.muted_foreground.opacity(0.68)
            } else {
                rgb(0x9ca3af).into()
            },
            accent_soft: if dark {
                theme.primary.opacity(0.16)
            } else {
                rgb(0x2563eb).opacity(0.12).into()
            },
            success,
            warning,
            danger,
            info,
            purple,
            diff_add_bg: if dark {
                rgba(0x16653430).into()
            } else {
                rgb(0xecfdf5).into()
            },
            diff_add_fg: if dark {
                rgb(0x86efac).into()
            } else {
                rgb(0x166534).into()
            },
            diff_del_bg: if dark {
                rgba(0x7f1d1d34).into()
            } else {
                rgb(0xfef2f2).into()
            },
            diff_del_fg: if dark {
                rgb(0xfca5a5).into()
            } else {
                rgb(0x991b1b).into()
            },
            modal_backdrop: if dark {
                rgba(0x07090e94).into()
            } else {
                rgba(0x0f172a4a).into()
            },
            terminal,
        }
    }

    /// 根项目克制低饱和指示色（替代刺眼彩虹色板）
    pub fn project_accent(&self, index: usize) -> Hsla {
        if self.is_dark {
            match index % 6 {
                0 => rgb(0x60a5fa).into(), // Slate Blue
                1 => rgb(0x34d399).into(), // Sage Emerald
                2 => rgb(0xa78bfa).into(), // Muted Violet
                3 => rgb(0x38bdf8).into(), // Cool Sky
                4 => rgb(0xfbbf24).into(), // Warm Ochre
                _ => rgb(0x94a3b8).into(), // Neutral Slate
            }
        } else {
            match index % 6 {
                0 => rgb(0x3b82f6).into(),
                1 => rgb(0x10b981).into(),
                2 => rgb(0x8b5cf6).into(),
                3 => rgb(0x0284c7).into(),
                4 => rgb(0xd97706).into(),
                _ => rgb(0x64748b).into(),
            }
        }
    }

    /// 文件扩展名图标语义色
    pub fn file_icon_color(&self, path: &str) -> Hsla {
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".rs") {
            if self.is_dark {
                rgb(0xfb923c).into()
            } else {
                rgb(0xc2410c).into()
            }
        } else if lower.ends_with(".ts") || lower.ends_with(".tsx") {
            self.info.fg
        } else if lower.ends_with(".js") || lower.ends_with(".jsx") {
            self.warning.fg
        } else if lower.ends_with(".py") {
            if self.is_dark {
                rgb(0x38bdf8).into()
            } else {
                rgb(0x0369a1).into()
            }
        } else if lower.ends_with(".go") {
            if self.is_dark {
                rgb(0x2dd4bf).into()
            } else {
                rgb(0x0f766e).into()
            }
        } else if lower.ends_with(".java") || lower.ends_with(".kt") {
            if self.is_dark {
                rgb(0xf87171).into()
            } else {
                rgb(0xb91c1c).into()
            }
        } else if lower.ends_with(".md") || lower.ends_with(".mdx") {
            self.purple.fg
        } else if lower.ends_with(".json")
            || lower.ends_with(".toml")
            || lower.ends_with(".yaml")
            || lower.ends_with(".yml")
        {
            self.success.fg
        } else {
            self.text_secondary
        }
    }

    /// Git 变更状态色调
    pub fn git_status_tone(&self, status: &str) -> SemanticTone {
        match status {
            "A" | "added" | "?" | "untracked" => self.success,
            "D" | "deleted" => self.danger,
            "R" | "renamed" => self.purple,
            "C" | "conflicted" | "U" => self.danger,
            _ => self.warning,
        }
    }
}

/// 终端区域专用深空炭色常量（温和不刺眼，同时保证 ANSI 与语法高亮清晰可读）
pub fn terminal_canvas_bg() -> Rgba {
    rgb(0x15171c)
}

pub fn terminal_split_track_bg() -> Rgba {
    rgb(0x0f1115)
}

pub fn terminal_pane_header_bg() -> Rgba {
    rgb(0x1a1d24)
}

pub fn terminal_pane_border() -> Rgba {
    rgb(0x272b36)
}

pub fn semantic_success(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x4ade80).into()
    } else {
        rgb(0x10b981).into()
    }
}

pub fn semantic_warning(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0xfbbf24).into()
    } else {
        rgb(0xd97706).into()
    }
}

pub fn semantic_danger(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0xf87171).into()
    } else {
        rgb(0xdc2626).into()
    }
}

pub fn semantic_info(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x60a5fa).into()
    } else {
        rgb(0x2563eb).into()
    }
}

pub fn semantic_purple(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0xa78bfa).into()
    } else {
        rgb(0x6d28d9).into()
    }
}

/// 统一全应用 Agent 状态指示灯颜色（左侧栏聚合点 & 终端 Tab 状态点共用）
pub fn agent_state_color(state: AgentState, theme: &Theme) -> Hsla {
    match state {
        AgentState::WaitingApproval => semantic_warning(theme),
        AgentState::Busy | AgentState::Starting => semantic_success(theme),
        AgentState::Idle => semantic_info(theme),
        AgentState::Exited => theme.muted_foreground.opacity(0.55),
    }
}

/// 选中列表行背景色（克制柔透高光）
pub fn active_row_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        theme.primary.opacity(0.16)
    } else {
        rgb(0xeff6ff).into()
    }
}

/// 卡片表面柔和底色（去除重边框后的层次支撑）
pub fn card_surface_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x1b1e25).into()
    } else {
        rgb(0xffffff).into()
    }
}

/// 应用画布底色（浅色 #F6F7F9 / 深色 #13151A）
#[allow(dead_code)]
pub fn surface_app(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x13151a).into()
    } else {
        rgb(0xf6f7f9).into()
    }
}

/// 主内容表面底色（浅色 #FFFFFF / 深色 #13151A）
#[allow(dead_code)]
pub fn surface_main(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x13151a).into()
    } else {
        rgb(0xffffff).into()
    }
}

/// 侧栏与左清单底色（浅色 #F9FAFB / 深色 #0E1014）
#[allow(dead_code)]
pub fn surface_sidebar(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x0e1014).into()
    } else {
        rgb(0xf9fafb).into()
    }
}

/// 单主色强调（浅色 #2563EB / 深色 #3B82F6）
#[allow(dead_code)]
pub fn accent_primary(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x3b82f6).into()
    } else {
        rgb(0x2563eb).into()
    }
}

pub fn banner_danger_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x7f1d1d).opacity(0.32).into()
    } else {
        rgb(0xfef2f2).into()
    }
}

pub fn banner_warning_bg(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        rgb(0x78350f).opacity(0.32).into()
    } else {
        rgb(0xfffbeb).into()
    }
}

// ---------------------------------------------------------------------------
// 共享设计系统原语
// ---------------------------------------------------------------------------

/// 紧凑分段切换器容器（用于标题栏主导航、子视图切换、模态选项互斥）
pub fn segmented_bar(theme: &Theme) -> Div {
    let dark = theme.is_dark();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(RADIUS_LG))
        .bg(if dark {
            theme.muted.opacity(0.85)
        } else {
            rgb(0xf3f4f6).into()
        })
        .border_1()
        .border_color(if dark {
            theme.border.opacity(0.6)
        } else {
            rgb(0xe5e7eb).into()
        })
}

fn segmented_item_base(id: impl Into<ElementId>, active: bool, theme: &Theme) -> Stateful<Div> {
    let dark = theme.is_dark();
    let active_text: Hsla = if dark {
        theme.foreground
    } else {
        rgb(0x111827).into()
    };
    let inactive_text: Hsla = if dark {
        theme.muted_foreground
    } else {
        rgb(0x6b7280).into()
    };
    div()
        .id(id)
        .h(px(SEGMENT_H))
        .px(px(10.0))
        .rounded(px(RADIUS_MD))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_xs()
        .whitespace_nowrap()
        .cursor_pointer()
        .when(active, |this| {
            this.bg(if dark {
                rgb(0x282d38)
            } else {
                rgb(0xffffff)
            })
            .border_1()
            .border_color(if dark {
                theme.border.opacity(0.85)
            } else {
                rgb(0xe5e7eb).into()
            })
            .text_color(active_text)
            .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!active, |this| {
            this.text_color(inactive_text)
                .font_weight(FontWeight::MEDIUM)
                .hover(|s| {
                    s.text_color(active_text).bg(if dark {
                        theme.background.opacity(0.35)
                    } else {
                        rgb(0xffffff).opacity(0.65).into()
                    })
                })
        })
}

/// 分段切换器单项（激活项为浮起微卡，非激活项悬停柔和过渡）
pub fn segmented_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    segmented_item_base(id, active, theme).child(label)
}

/// 带图标的分段切换器单项
pub fn segmented_item_with_icon(
    id: impl Into<ElementId>,
    icon: LucideIcon,
    label: impl Into<SharedString>,
    active: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let label: SharedString = label.into();
    let dark = theme.is_dark();
    segmented_item_base(id, active, theme)
        .child(Icon::new(icon).size(px(13.0)).text_color(if active {
            if dark {
                theme.primary
            } else {
                rgb(0x2563eb).into()
            }
        } else if dark {
            theme.muted_foreground
        } else {
            rgb(0x6b7280).into()
        }))
        .child(label)
}

/// 柔和语义状态胶囊标签
pub fn status_pill(label: impl Into<SharedString>, tone: &SemanticTone) -> Div {
    let label: SharedString = label.into();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(RADIUS_SM))
        .bg(tone.bg)
        .border_1()
        .border_color(tone.border)
        .text_xs()
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .text_color(tone.fg)
        .child(label)
}

/// 快捷键键帽徽章（用于搜索触发器、Spotlight 底部提示、空状态）
pub fn kbd_badge(text: impl Into<SharedString>, theme: &Theme) -> Div {
    let text: SharedString = text.into();
    let dark = theme.is_dark();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(px(18.0))
        .px(px(5.0))
        .rounded(px(RADIUS_SM))
        .bg(if dark {
            theme.background.opacity(0.65)
        } else {
            rgb(0xffffff).into()
        })
        .border_1()
        .border_color(if dark {
            theme.border
        } else {
            rgb(0xe5e7eb).into()
        })
        .text_xs()
        .whitespace_nowrap()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if dark {
            theme.muted_foreground
        } else {
            rgb(0x6b7280).into()
        })
        .child(text)
}

/// 居中空状态引导视图（图标徽章 + 标题 + 说明文字）
pub fn empty_state_view(
    icon: LucideIcon,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    let title: SharedString = title.into();
    let subtitle: SharedString = subtitle.into();
    let tokens = UiTokens::from_theme(theme);
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .px(px(24.0))
        .py(px(28.0))
        .child(
            div()
                .w(px(42.0))
                .h(px(42.0))
                .rounded(px(RADIUS_XL))
                .bg(tokens.surface_elevated)
                .border_1()
                .border_color(tokens.border_subtle)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(18.0)).text_color(tokens.text_secondary)),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(tokens.text_primary)
                .text_center()
                .child(title),
        )
        .when(!subtitle.is_empty(), |this| {
            this.child(
                div()
                    .max_w(px(340.0))
                    .text_xs()
                    .line_height(px(18.0))
                    .text_color(tokens.text_secondary)
                    .text_center()
                    .child(subtitle),
            )
        })
}

const BRAND_AGY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M20.8 21.58C22.01 22.49 23.84 21.88 22.17 20.21C17.15 15.34 18.21 1.97 11.98 1.97C5.75 1.97 6.81 15.34 1.79 20.21C-0.03 22.03 1.95 22.49 3.16 21.58C7.87 18.39 7.57 12.76 11.98 12.76C16.39 12.76 16.08 18.39 20.8 21.58Z"/></svg>"#;
const BRAND_CLAUDE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"/></svg>"#;
const BRAND_OPENAI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z"/></svg>"#;
const BRAND_CURSOR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M22.106 5.68L12.5.135a.998.998 0 00-.998 0L1.893 5.68a.84.84 0 00-.419.726v11.186c0 .3.16.577.42.727l9.607 5.547a.999.999 0 00.998 0l9.608-5.547a.84.84 0 00.42-.727V6.407a.84.84 0 00-.42-.726zm-.603 1.176L12.228 22.92c-.063.108-.228.064-.228-.061V12.34a.59.59 0 00-.295-.51l-9.11-5.26c-.107-.062-.063-.228.062-.228h18.55c.264 0 .428.286.296.514z"/></svg>"#;
const BRAND_GROK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M9.27 15.29l7.978-5.897c.391-.29.95-.177 1.137.272.98 2.369.542 5.215-1.41 7.169-1.951 1.954-4.667 2.382-7.149 1.406l-2.711 1.257c3.889 2.661 8.611 2.003 11.562-.953 2.341-2.344 3.066-5.539 2.388-8.42l.006.007c-.983-4.232.242-5.924 2.75-9.383.06-.082.12-.164.179-.248l-3.301 3.305v-.01L9.267 15.292M7.623 16.723c-2.792-2.67-2.31-6.801.071-9.184 1.761-1.763 4.647-2.483 7.166-1.425l2.705-1.25a7.808 7.808 0 00-1.829-1A8.975 8.975 0 005.984 5.83c-2.533 2.536-3.33 6.436-1.962 9.764 1.022 2.487-.653 4.246-2.34 6.022-.599.63-1.199 1.259-1.682 1.925l7.62-6.815"/></svg>"#;
const BRAND_COPILOT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M19.245 5.364c1.322 1.36 1.877 3.216 2.11 5.817.622 0 1.2.135 1.592.654l.73.964c.21.278.323.61.323.955v2.62c0 .339-.173.669-.453.868C20.239 19.602 16.157 21.5 12 21.5c-4.6 0-9.205-2.583-11.547-4.258-.28-.2-.452-.53-.453-.868v-2.62c0-.345.113-.679.321-.956l.73-.963c.392-.517.974-.654 1.593-.654l.029-.297c.25-2.446.81-4.213 2.082-5.52 2.461-2.54 5.71-2.851 7.146-2.864h.198c1.436.013 4.685.323 7.146 2.864zm-7.244 4.328c-.284 0-.613.016-.962.05-.123.447-.305.85-.57 1.108-1.05 1.023-2.316 1.18-2.994 1.18-.638 0-1.306-.13-1.851-.464-.516.165-1.012.403-1.044.996a65.882 65.882 0 00-.063 2.884l-.002.48c-.002.563-.005 1.126-.013 1.69.002.326.204.63.51.765 2.482 1.102 4.83 1.657 6.99 1.657 2.156 0 4.504-.555 6.985-1.657a.854.854 0 00.51-.766c.03-1.682.006-3.372-.076-5.053-.031-.596-.528-.83-1.046-.996-.546.333-1.212.464-1.85.464-.677 0-1.942-.157-2.993-1.18-.266-.258-.447-.661-.57-1.108-.32-.032-.64-.049-.96-.05zm-2.525 4.013c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zm5 0c.539 0 .976.426.976.95v1.753c0 .525-.437.95-.976.95a.964.964 0 01-.976-.95v-1.752c0-.525.437-.951.976-.951zM7.635 5.087c-1.05.102-1.935.438-2.385.906-.975 1.037-.765 3.668-.21 4.224.405.394 1.17.657 1.995.657h.09c.649-.013 1.785-.176 2.73-1.11.435-.41.705-1.433.675-2.47-.03-.834-.27-1.52-.63-1.813-.39-.336-1.275-.482-2.265-.394zm6.465.394c-.36.292-.6.98-.63 1.813-.03 1.037.24 2.06.675 2.47.968.957 2.136 1.104 2.776 1.11h.044c.825 0 1.59-.263 1.995-.657.555-.556.765-3.187-.21-4.224-.45-.468-1.335-.804-2.385-.906-.99-.088-1.875.058-2.265.394zM12 7.615c-.24 0-.525.015-.84.044.03.16.045.336.06.526l-.001.159a2.94 2.94 0 01-.014.25c.225-.022.425-.027.612-.028h.366c.187 0 .387.006.612.028-.015-.146-.015-.277-.015-.409.015-.19.03-.365.06-.526a9.29 9.29 0 00-.84-.044z"/></svg>"#;
const BRAND_QWEN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M19.713 2.825h-5.907c0-.251-.066-.503-.196-.728L12.819.728A1.46 1.46 0 0 0 11.559 0h-1.58c-.52 0-1 .275-1.26.728l-2.42 4.19a1.45 1.45 0 0 0 0 1.453l.791 1.37c.26.448.74.727 1.26.727h11.36c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-.79-1.37a1.46 1.46 0 0 0-1.26-.728zM.195 9.905l2.951 5.115a1.46 1.46 0 0 0-.531.531l-.791 1.37a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h4.84c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451L5.086 7.083a1.46 1.46 0 0 0-1.26-.728h-1.58c-.52 0-1 .276-1.26.728l-.79 1.37a1.45 1.45 0 0 0 0 1.452m15.888 13.367 2.951-5.115c.217.125.469.196.728.196h1.582c.52 0 1-.275 1.26-.728l.79-1.37a1.45 1.45 0 0 0 0-1.451l-2.42-4.191a1.46 1.46 0 0 0-1.259-.728h-1.582c-.52 0-1 .276-1.259.728l-5.678 9.838a1.45 1.45 0 0 0 0 1.452l.79 1.37c.26.448.74.727 1.26.727h1.582c.52 0 1-.275 1.26-.728z"/></svg>"#;
const BRAND_KIMI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M21.846 0a1.923 1.923 0 110 3.846H20.15a.226.226 0 01-.227-.226V1.923C19.923.861 20.784 0 21.846 0z"/><path d="M11.065 11.199l7.257-7.2c.137-.136.06-.41-.116-.41H14.3a.164.164 0 00-.117.051l-7.82 7.756c-.122.12-.302.013-.302-.179V3.82c0-.127-.083-.23-.185-.23H3.186c-.103 0-.186.103-.186.23V19.77c0 .128.083.23.186.23h2.69c.103 0 .186-.102.186-.23v-3.25c0-.069.025-.135.069-.178l2.424-2.406a.158.158 0 01.205-.023l6.484 4.772a7.677 7.677 0 003.453 1.283c.108.012.2-.095.2-.23v-3.06c0-.117-.07-.212-.164-.227a5.028 5.028 0 01-2.027-.807l-5.613-4.064c-.117-.078-.132-.279-.028-.381z"/></svg>"#;
const BRAND_OPENCODE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M16 6H8v12h8V6zm4 16H4V2h16v20z"/></svg>"#;
const BRAND_CLINE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M17.035 3.991c2.75 0 4.98 2.24 4.98 5.003v1.667l1.45 2.896a1.01 1.01 0 01-.002.909l-1.448 2.864v1.668c0 2.762-2.23 5.002-4.98 5.002H7.074c-2.751 0-4.98-2.24-4.98-5.002V17.33l-1.48-2.855a1.01 1.01 0 01-.003-.927l1.482-2.887V8.994c0-2.763 2.23-5.003 4.98-5.003h9.962zM8.265 9.6a2.274 2.274 0 00-2.274 2.274v4.042a2.274 2.274 0 004.547 0v-4.042A2.274 2.274 0 008.265 9.6zm7.326 0a2.274 2.274 0 00-2.274 2.274v4.042a2.274 2.274 0 104.548 0v-4.042A2.274 2.274 0 0015.59 9.6z"/><path d="M12.054 5.558a2.779 2.779 0 100-5.558 2.779 2.779 0 000 5.558z"/></svg>"#;
const BRAND_CODEBUDDY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M18.777 1.647c.28-.02.536.114.972.51 1.018.926 2.437 2.828 3.318 4.452l.34.631.482.24.11.06v3.638a5.206 5.206 0 00-5.32-1.23c-.491.166-1.021.471-2.08 1.082l-6.09 3.516c-1.057.61-1.586.916-1.975 1.259a5.208 5.208 0 00-1.493 5.572c.165.49.471 1.02 1.082 2.08l.315.543h-3.26c-.685 0-1.34-.135-1.939-.377-.169-.956-.009-1.789.469-2.335.158-.18.164-.189.13-.493a11.846 11.846 0 01-.057-1.711l.02-.444-.667-1.18C2.1 15.622 1.445 14.078 1.192 12.9c-.133-.647-.125-.934.04-1.146.1-.128.427-.261.822-.334.994-.175 3.162-.017 5.575.41l.25.043.551-.487c.915-.81 1.522-1.264 2.641-1.962 1.167-.73 2.484-1.331 3.967-1.807l.476-.152.261-.688c.937-2.471 1.896-4.293 2.58-4.9.235-.21.25-.22.422-.23z"/><path d="M12.139 18.2a1.203 1.203 0 011.642.44l1.296 2.243a1.204 1.204 0 01-2.083 1.203l-1.296-2.243a1.203 1.203 0 01.44-1.644zM18.629 14.452a1.203 1.203 0 011.642.44l1.295 2.244a1.203 1.203 0 11-2.083 1.203l-1.295-2.243a1.203 1.203 0 01.44-1.644z"/></svg>"#;
const BRAND_PI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M2 2h15v10h-5V7H7v5h5v5H7v5H2V2z"/><path d="M17 12h5v10h-5V12z"/></svg>"#;
const BRAND_QODERCLI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M23.376 14.458v-4.056c0-2.304-1.003-4.154-2.748-5.075L11.612.574l-.046.086-.045.086c1.68.886 2.644 2.673 2.644 4.902v4.056a7.928 7.928 0 01-.014.454l-.005.061c-.005.081-.01.164-.018.245a4.897 4.897 0 01-.011.1l-.01.076c-.008.068-.015.135-.025.203l-.018.113-.01.058a9.99 9.99 0 01-.098.513l-.007.03a7.209 7.209 0 01-.074.294l-.024.086c-.027.099-.056.197-.087.296l-.027.085a9.592 9.592 0 01-.111.323l-.033.085-.018.046c-.032.082-.064.166-.098.248-.019.048-.04.096-.061.145l-.007.017a6 6 0 01-.084.187c-.024.056-.05.11-.077.165-.03.061-.058.122-.089.182a9.423 9.423 0 01-.176.332c-.03.056-.062.111-.094.167-.031.053-.062.108-.095.16-.033.055-.066.11-.101.164-.033.053-.065.104-.1.155-.034.055-.07.107-.111.169l-.099.144a15.193 15.193 0 01-.34.457c-.04.05-.08.102-.121.151l-.107.128-.007.008a6.987 6.987 0 01-.262.298l-.149.16-.116.12a9.562 9.562 0 01-.204.198l-.03.03-.072.069a9.05 9.05 0 01-.263.235l-.025.022-.029.026-.042.035a11.7 11.7 0 01-.22.18l-.07.055-.018.013a8.904 8.904 0 01-.194.146c-.029.02-.057.042-.086.063a7.7 7.7 0 01-.22.152l-.057.04a8.865 8.865 0 01-.293.185l-.062.037a10.424 10.424 0 01-.307.173l-.037.02-.196.103-.108.052-.012.006a6.196 6.196 0 01-.315.143c-.065.028-.13.054-.196.08l-.035.014-.086.034c-.07.026-.143.05-.215.075l-.039.014-.064.023a8.056 8.056 0 01-.323.097l-.63.173a7.285 7.285 0 01-.33.08l-.07.015c-.053.012-.104.023-.157.032l-.065.011-.085.015a2.332 2.332 0 01-.194.027l-.085.01a4.715 4.715 0 01-.16.018l-.034.003a4.861 4.861 0 01-.246.016h-.033a2.714 2.714 0 01-.155.005h-.106a3.384 3.384 0 01-.225-.007H4.86l-.15-.012-.066-.006a5.586 5.586 0 01-.187-.02l-.04-.005a5.14 5.14 0 01-.219-.035l-.054-.01a6.943 6.943 0 01-.347-.082l-.03-.008-.038-.01a5.034 5.034 0 01-.269-.086l-.063-.023a4.216 4.216 0 01-.188-.073l-.071-.031-.016-.007a4.959 4.959 0 01-.16-.074l-.026-.013a.164.164 0 00-.014-.007l-.671-.351.486.486h.016l8.995 4.742.093.048.03.014.02.01c.056.026.111.052.169.076l.016.008.073.032.195.076.022.008a.718.718 0 01.03.012l.014.004a4.693 4.693 0 00.323.1l.027.007c.073.02.147.038.22.055l.018.004.027.006.066.013.088.016c.075.014.15.026.226.038l.042.004c.064.009.128.016.193.022l.126.012.06.003.05.002.098.005c.046.002.094.002.14.003h.12c.05 0 .1-.002.161-.005h.033l.07-.004a6.17 6.17 0 00.184-.014l.033-.003a.753.753 0 00.058-.005l.108-.012.081-.01.08-.01.129-.021.082-.014.071-.012c.054-.01.107-.021.16-.033l.066-.013.059-.013c.096-.022.192-.046.287-.073l.63-.172a7.354 7.354 0 00.397-.122l.04-.015c.075-.025.149-.051.222-.078.032-.011.062-.024.093-.037l.03-.012c.067-.027.135-.054.2-.082l.128-.056.195-.09.021-.01.102-.05c.068-.034.135-.069.202-.105l.037-.02.073-.038c.08-.044.16-.092.24-.139l.026-.015a8.086 8.086 0 00.322-.2l.065-.045 1.98.902a1.748 1.748 0 002.472-1.59v-7.33l.004.004z" opacity=".5"/><path d="M11.617.576a3.904 3.904 0 00-.093-.047c-.016-.009-.033-.016-.05-.024a5.854 5.854 0 00-.166-.077l-.09-.04a4.094 4.094 0 00-.194-.074c-.017-.006-.035-.015-.053-.02l-.013-.005a5.18 5.18 0 00-.277-.088l-.07-.019a4.034 4.034 0 00-.219-.053c-.015-.003-.03-.008-.044-.012L10.253.1l-.057-.011a5.177 5.177 0 00-.225-.036L9.928.047a5.972 5.972 0 00-.191-.022L9.669.02a1.33 1.33 0 00-.058-.005L9.515.009a4.058 4.058 0 00-.111-.005C9.354 0 9.304 0 9.254 0h-.109c-.052 0-.106.004-.16.004L8.884.01A5.32 5.32 0 008.7.022l-.083.006h-.008c-.05.005-.1.013-.15.019l-.12.014c-.056.008-.112.018-.169.028-.037.006-.074.011-.11.018a7.054 7.054 0 00-.572.133l-.63.172c-.111.031-.22.064-.33.1-.037.011-.072.025-.108.037a12.91 12.91 0 00-.345.126c-.067.027-.133.054-.2.083l-.128.055a11.916 11.916 0 00-.318.15 7.376 7.376 0 00-.311.163c-.082.045-.16.092-.24.14a9.424 9.424 0 00-.35.218l-.016.01-.06.04a9.242 9.242 0 00-.51.37 12.54 12.54 0 00-.315.254l-.043.034-.01.007-.045.041c-.09.078-.18.158-.268.24l-.106.101c-.07.067-.139.135-.207.204l-.056.054-.063.067-.153.164-.12.133-.148.17c-.024.03-.049.057-.073.086l-.043.053a5.96 5.96 0 00-.123.155l-.118.151c-.04.053-.08.106-.118.16l-.075.101-.038.056-.107.155-.11.164a9.91 9.91 0 00-.168.265c-.012.02-.023.043-.037.063a12.43 12.43 0 00-.192.335l-.09.168c-.019.034-.04.07-.057.105-.011.022-.02.043-.032.065l-.092.188-.08.167a19.15 19.15 0 00-.083.192c-.017.038-.035.076-.05.115-.008.016-.014.034-.021.051-.035.083-.067.167-.1.253l-.051.134c-.04.11-.077.22-.113.33l-.02.057c0 .002 0 .005-.002.007l-.008.026c-.032.1-.06.2-.09.301l-.023.089c-.027.1-.052.2-.075.301l-.007.03a7.63 7.63 0 00-.057.267l-.008.048c-.015.074-.026.148-.038.223L.082 8.4c-.011.078-.02.156-.029.234-.006.051-.013.103-.017.154a6.57 6.57 0 00-.02.26c-.003.044-.007.086-.009.13-.004.128-.007.257-.007.386v4.056c0 1.478.42 2.741 1.138 3.692A4.75 4.75 0 002.73 18.67l9.015 4.753c-1.656-.874-2.728-2.685-2.73-5.051v-4.056c0-.13.004-.26.01-.39.002-.043.006-.085.01-.128.005-.088.01-.174.019-.261l.017-.155c.01-.077.018-.155.029-.234l.026-.164c.013-.074.025-.15.039-.223.02-.105.04-.21.064-.313l.008-.031c.023-.1.048-.201.075-.301l.023-.088c.028-.1.058-.202.09-.302l.008-.025.021-.063c.036-.11.073-.22.113-.33l.052-.134c.031-.085.065-.169.1-.253.022-.056.047-.111.07-.166a13.856 13.856 0 01.164-.358c.03-.063.06-.126.092-.188l.088-.172a9.22 9.22 0 01.187-.338l.096-.164c.034-.057.069-.112.104-.168l.1-.159a10.49 10.49 0 01.567-.786l.123-.155.116-.139c.05-.057.098-.115.148-.171a14.092 14.092 0 01.272-.297 9.706 9.706 0 01.432-.425c.088-.083.177-.163.268-.241l.054-.048a10.08 10.08 0 01.553-.435l.092-.068c.075-.053.15-.105.226-.156.019-.013.038-.028.06-.04a9.18 9.18 0 01.362-.227c.08-.047.16-.094.241-.139l.11-.058a7.643 7.643 0 01.521-.256l.126-.056a7.509 7.509 0 01.546-.208l.107-.037c.11-.036.22-.069.33-.1l.63-.172c.095-.026.191-.05.287-.072l.097-.02c.062-.014.125-.029.187-.04l.114-.018c.055-.01.11-.02.166-.028.04-.006.08-.01.12-.014.053-.007.105-.014.157-.019l.083-.006c.061-.005.123-.01.184-.013.034-.003.067-.003.101-.004l.16-.006h.11a3.187 3.187 0 01.261.008l.153.01.067.007c.064.006.128.013.192.022l.043.005a5.232 5.232 0 01.281.047l.141.03c.073.016.146.035.218.053l.07.019c.094.026.187.055.278.087l.067.025a4.326 4.326 0 01.449.19l.143.072L11.617.576z"/></svg>"#;
const BRAND_MIMO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M.958 15.936a.459.459 0 01.459.44v2.729a.46.46 0 01-.918 0v-2.729a.459.459 0 01.459-.44zm4.814-2.035a.46.46 0 01.553.45v4.754a.458.458 0 11-.918 0V15.48L3.74 17.202a.462.462 0 01-.655.016.462.462 0 01-.065-.082L.628 14.67a.459.459 0 01.658-.637l2.124 2.187 2.127-2.188a.46.46 0 01.235-.13zm2.068.004a.46.46 0 01.458.445v4.755a.46.46 0 01-.458.458.459.459 0 01-.458-.458V14.35a.459.459 0 01.458-.445zm1.973 2.014a.46.46 0 01.46.457v2.729a.46.46 0 01-.784.324.46.46 0 01-.134-.324v-2.729a.46.46 0 01.458-.458zm.002-2.045a.458.458 0 01.328.157l2.127 2.19 2.125-2.19a.459.459 0 01.784.318v4.756a.46.46 0 01-.455.458.46.46 0 01-.458-.458V15.48l-1.667 1.723a.46.46 0 01-.65.008l-.005-.005c0-.002-.002-.002-.004-.003l-2.455-2.534a.46.46 0 01-.008-.667.461.461 0 01.338-.128zm6.797 1.206a.46.46 0 01.53.651A1.966 1.966 0 0019.81 18.4a.462.462 0 01.623.18.46.46 0 01-.181.624 2.863 2.863 0 01-1.38.353l-.142-.004a2.88 2.88 0 01-2.393-4.263.461.461 0 01.274-.21zm.864-.931a2.884 2.884 0 013.915 3.914.46.46 0 01-.402.24l-.057-.004a.458.458 0 01-.164-.055.46.46 0 01-.182-.622 1.967 1.967 0 00-2.669-2.67.459.459 0 11-.441-.803zM9.59 6.368c1.481 0 1.696 1.202 1.696 1.654v2.648h-.917v-.432c-.26.346-.792.535-1.36.535-.133 0-1.289-.03-1.384-1.136-.082-.932.675-1.61 2.053-1.61h.691c0-.563-.367-.886-.983-.886-.44.013-.864.174-1.2.458l-.36-.664c.484-.379 1.012-.567 1.764-.567zm4.427.1c1.263 0 2.082.97 2.083 2.15 0 1.181-.824 2.154-2.083 2.154-1.26 0-2.084-.972-2.084-2.152 0-1.18.82-2.153 2.084-2.153zm6.801.015c.68 0 1.202.465 1.197 1.548v2.642H21.1V8.29c0-.312-.002-.98-.63-.98s-.628.667-.628.838v2.524h-.89V8.148c0-.17-.001-.838-.63-.838-.628 0-.628.668-.628.98v2.383h-.917v-4.03h.917V7a1.22 1.22 0 01.947-.516c.398 0 .76.193.982.686a1.321 1.321 0 011.195-.686zm-18.093.872l1.457-1.772H5.32L3.311 8.07l2.14 2.602H4.24L2.725 8.796 1.21 10.672H0L2.138 8.07.13 5.583h1.138l1.458 1.772zm4.149 3.317h-.916V6.644h.916v4.028zm16.99 0h-.916V6.644h.916v4.028zM9.925 8.71c-1.055 0-1.359.412-1.326.742.032.329.324.537.757.537a1.013 1.013 0 001.014-.968l.002-.31h-.447zM14.018 7.3c-.663 0-1.184.487-1.184 1.32 0 .832.52 1.32 1.184 1.32.662 0 1.182-.49 1.182-1.32 0-.832-.52-1.32-1.182-1.32zM6.417 5.001a.568.568 0 01.587.582.588.588 0 01-1.175 0A.57.57 0 016.417 5zm16.991 0a.57.57 0 01.592.582.588.588 0 01-1.174 0 .57.57 0 01.357-.542.572.572 0 01.225-.04z"/></svg>"#;
const BRAND_HERMES_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M11.6 1.0C15.9 1.0 19.3 3.7 20.6 8.3C21.3 11.0 21.7 13.9 22.1 16.4C22.4 17.3 22.9 17.7 23.3 17.9C23.0 19.8 21.8 21.8 20.0 22.5C17.8 23.3 15.1 21.6 13.7 18.7C12.7 16.5 12.3 13.6 12.1 9.1C10.3 8.4 7.7 8.3 5.7 8.9C5.2 9.4 5.2 10.6 5.4 11.5C4.9 12.1 4.6 12.6 4.9 13.1C5.2 13.5 5.5 13.8 5.5 14.5C5.5 15.6 6.4 16.7 8.0 17.6C8.6 18.0 8.8 18.7 8.5 19.6C8.0 21.1 7.0 22.3 5.5 22.8C3.5 23.4 1.6 21.7 1.1 19.2C0.8 17.8 1.0 16.5 1.8 15.5C2.1 16.6 2.8 17.2 3.5 16.8C4.1 16.4 4.2 15.1 3.9 13.5C3.6 11.8 2.9 10.2 2.9 8.1C2.9 3.9 6.8 1.0 11.6 1.0ZM7.4 2.1C11.1 1.3 14.8 3.2 16.6 7.0C16.9 7.6 16.6 8.3 16.0 8.5C15.4 8.7 14.8 8.3 14.5 7.6C13.0 4.6 10.2 3.2 7.3 3.6C6.6 3.7 6.5 2.3 7.4 2.1Z"/><path d="M7.35 11.2C8.05 10.3 9.65 10.25 10.9 11.05C10.55 11.5 10.15 11.75 9.7 11.85C9.2 12.3 8.3 12.35 7.75 11.95C7.42 11.72 7.3 11.45 7.35 11.2Z"/></svg>"#;

/// 返回内嵌官方品牌单色 SVG 字节流（由全局 AssetSource 统一提供）
pub fn brand_svg_bytes(path: &str) -> Option<&'static [u8]> {
    match path {
        "brands/agy.svg" => Some(BRAND_AGY_SVG),
        "brands/claude.svg" => Some(BRAND_CLAUDE_SVG),
        "brands/openai.svg" => Some(BRAND_OPENAI_SVG),
        "brands/cursor.svg" => Some(BRAND_CURSOR_SVG),
        "brands/grok.svg" => Some(BRAND_GROK_SVG),
        "brands/copilot.svg" => Some(BRAND_COPILOT_SVG),
        "brands/qwen.svg" => Some(BRAND_QWEN_SVG),
        "brands/kimi.svg" => Some(BRAND_KIMI_SVG),
        "brands/opencode.svg" => Some(BRAND_OPENCODE_SVG),
        "brands/cline.svg" => Some(BRAND_CLINE_SVG),
        "brands/codebuddy.svg" => Some(BRAND_CODEBUDDY_SVG),
        "brands/pi.svg" => Some(BRAND_PI_SVG),
        "brands/qodercli.svg" => Some(BRAND_QODERCLI_SVG),
        "brands/mimo.svg" => Some(BRAND_MIMO_SVG),
        "brands/hermes.svg" => Some(BRAND_HERMES_SVG),
        _ => None,
    }
}

/// 不同 AI Agent 与 Shell 终端的官方品牌图标与品牌色彩（侧栏会话、CLI 管理、顶栏共用）
pub fn provider_icon_and_color(provider_id: &str, theme: &Theme) -> (Icon, Hsla) {
    let mono_ink: Hsla = if theme.is_dark() {
        rgb(0xf4f4f5).into()
    } else {
        rgb(0x18181b).into()
    };
    match provider_id {
        "agy" => (Icon::default().path("brands/agy.svg"), rgb(0x3186ff).into()),
        "claude" => (
            Icon::default().path("brands/claude.svg"),
            rgb(0xd97757).into(),
        ),
        "codex" => (
            Icon::default().path("brands/openai.svg"),
            rgb(0x10a37f).into(),
        ),
        "grok" => (Icon::default().path("brands/grok.svg"), mono_ink),
        "opencode" => (
            Icon::default().path("brands/opencode.svg"),
            mono_ink,
        ),
        "cursor-agent" => (Icon::default().path("brands/cursor.svg"), mono_ink),
        "copilot" => (
            Icon::default().path("brands/copilot.svg"),
            semantic_purple(theme),
        ),
        "kimi" => (
            Icon::default().path("brands/kimi.svg"),
            rgb(0x06b6d4).into(),
        ),
        "qwen" => (
            Icon::default().path("brands/qwen.svg"),
            rgb(0x6366f1).into(),
        ),
        "cline" => (
            Icon::default().path("brands/cline.svg"),
            rgb(0x3b82f6).into(),
        ),
        "pi" => (
            Icon::default().path("brands/pi.svg"),
            rgb(0x10b981).into(),
        ),
        "mimo" => (
            Icon::default().path("brands/mimo.svg"),
            rgb(0xff6900).into(),
        ),
        "hermes" => (
            Icon::default().path("brands/hermes.svg"),
            rgb(0x8b5cf6).into(),
        ),
        "codebuddy" => (
            Icon::default().path("brands/codebuddy.svg"),
            rgb(0x0ea5e9).into(),
        ),
        "qodercli" => (
            Icon::default().path("brands/qodercli.svg"),
            rgb(0x14b8a6).into(),
        ),
        "shell" => (
            Icon::new(LucideIcon::SquareTerminal),
            theme.muted_foreground,
        ),
        _ => (Icon::new(LucideIcon::Terminal), semantic_info(theme)),
    }
}

/// 顶栏与紧凑胶囊用 Agent 简称
pub fn provider_short_label<'a>(provider_id: &str, fallback_name: &'a str) -> &'a str {
    match provider_id {
        "agy" => "Antigravity",
        "claude" => "Claude",
        "codex" => "Codex",
        "cursor-agent" => "Cursor",
        "grok" => "Grok",
        "opencode" => "OpenCode",
        "copilot" => "Copilot",
        "qwen" => "Qwen",
        "kimi" => "Kimi",
        "cline" => "Cline",
        "pi" => "Pi",
        "codebuddy" => "CodeBuddy",
        "qodercli" => "Qoder",
        "mimo" => "MiMo",
        "hermes" => "Hermes",
        _ => fallback_name,
    }
}
