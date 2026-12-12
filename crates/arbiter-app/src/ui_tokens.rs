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
const BRAND_CLINE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M12 1.5a1.6 1.6 0 011.1 2.8v1.7h3.4A4.5 4.5 0 0121 10.5v1.1h1.2a.8.8 0 01.8.8v3.2a.8.8 0 01-.8.8H21v.6a4.5 4.5 0 01-4.5 4.5h-9A4.5 4.5 0 013 17.2v-.6H1.8a.8.8 0 01-.8-.8v-3.2a.8.8 0 01.8-.8H3v-1.1A4.5 4.5 0 017.5 6h3.4V4.3A1.6 1.6 0 0112 1.5zM8.5 11.2a2 2 0 100 4 2 2 0 000-4zm7 0a2 2 0 100 4 2 2 0 000-4z"/></svg>"#;
const BRAND_CODEBUDDY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M12 2.5c5.2 0 9.5 3.6 9.5 8.4 0 3.4-1.9 6-4.9 7.4l.9 2.7a.7.7 0 01-1 .8L12 19.4l-4.5 2.4a.7.7 0 01-1-.8l.9-2.7C4.4 16.9 2.5 14.3 2.5 10.9 2.5 6.1 6.8 2.5 12 2.5zM8.4 8.6a1.5 1.5 0 000 3 1.5 1.5 0 000-3zm7.2 0a1.5 1.5 0 000 3 1.5 1.5 0 000-3z"/></svg>"#;
const BRAND_PI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M3 4h18v3.2h-3.6V20h-3.2V7.2H9.8V20H6.6V7.2H3V4z"/></svg>"#;
const BRAND_QODERCLI_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M12 2a10 10 0 018.1 15.8l1.9 1.9-2.2 2.2-1.9-1.9A10 10 0 1112 2zm0 3.2a6.8 6.8 0 104.1 12.2l-2.5-2.5 2.2-2.2 2.5 2.5A6.8 6.8 0 0012 5.2z"/></svg>"#;
const BRAND_MIMO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M7.5 2h9C20 2 22 4 22 7.5v9c0 3.5-2 5.5-5.5 5.5h-9C4 22 2 20 2 16.5v-9C2 4 4 2 7.5 2zm0 2.4C5.5 4.4 4.4 5.5 4.4 7.5v9c0 2 1.1 3.1 3.1 3.1h9c2 0 3.1-1.1 3.1-3.1v-9c0-2-1.1-3.1-3.1-3.1h-9zM6.8 8.2h2.1v.8c.5-.7 1.2-1 2-1 .9 0 1.6.4 2 1.1.6-.7 1.3-1.1 2.2-1.1 1.5 0 2.4 1 2.4 2.7v5.1h-2.2v-4.6c0-.7-.3-1.1-.9-1.1-.6 0-1 .4-1 1.1v4.6H11v-4.6c0-.7-.3-1.1-.9-1.1-.6 0-1 .4-1 1.1v4.6H6.8V8.2z"/></svg>"#;
const BRAND_HERMES_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><path d="M2 4c3.5-1 7 0 10 3 3-3 6.500-4 10-3-1 3.200-3.200 5-6 5.800 1.800.300 3.200.200 4.200-.200-1 2.800-3.200 4.400-6.200 4.400 1 .700 2.200 1 3.500.800-1.300 2.300-3.700 3.200-6.500 2.400V20a1 1 0 01-2 0v-3.800C8.200 17 5.800 16.100 4.500 13.800c1.300.200 2.500-.100 3.500-.800-3 0-5.200-1.600-6.200-4.400 1 .400 2.400.500 4.200.200C3.200 9 1 7.200 2 4z"/></svg>"#;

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
