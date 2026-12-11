use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arbiter_swarm::{
    ManagedTerminal, SwarmHub, TerminalCursorShape, TerminalSearchMatch, TerminalSearchOptions,
    TerminalSnapshot,
};
use arbiter_workspace::{WorkspaceId, arbiter_home};
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::ArbiterApp;
use crate::ui_tokens;

pub const TERMINAL_KEY_CONTEXT: &str = "Terminal";

/// 注册终端专用按键屏障，防止外层 Root/全局快捷键抢走 Tab / Shift+Tab / Ctrl+C 等控制键
pub fn bind_terminal_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-n", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-s", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-q", gpui::NoAction, Some(TERMINAL_KEY_CONTEXT)),
    ]);
}

#[cfg(target_os = "macos")]
const TERMINAL_FONT_FAMILY: &str = "Menlo";
#[cfg(target_os = "windows")]
const TERMINAL_FONT_FAMILY: &str = "Consolas";
#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
const TERMINAL_FONT_FAMILY: &str = "monospace";

const TERMINAL_FONT_SIZE: f32 = 13.0;
const TERMINAL_FONT_SIZE_MIN: f32 = 9.0;
const TERMINAL_FONT_SIZE_MAX: f32 = 28.0;
const TERMINAL_LINE_HEIGHT: f32 = 19.0;
const TERMINAL_PAD_X: f32 = 12.0;
const TERMINAL_PAD_Y: f32 = 10.0;
const INNER_EDGE_BAND_PX: f32 = 8.0;
const SCROLLBAR_GUTTER_W: f32 = 10.0;
const SCROLLBAR_MIN_THUMB_H: f32 = 24.0;
const CONTEXT_MENU_W: f32 = 184.0;
const CONTEXT_MENU_H: f32 = 220.0;

struct TerminalPrepaint {
    snap: Arc<TerminalSnapshot>,
    selection: Option<((isize, usize), (isize, usize))>,
    search_matches: Vec<TerminalSearchMatch>,
    search_current_match: Option<TerminalSearchMatch>,
    cell_w: f32,
    line_h: f32,
    pad_x: f32,
    pad_y: f32,
    base_font: Font,
    font_size: Pixels,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TermLinkTarget {
    File {
        path: PathBuf,
        line: Option<u32>,
        col: Option<u32>,
    },
    Url(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HoveredTermLink {
    target: TermLinkTarget,
    segments: Vec<(usize, Range<usize>)>,
}

struct ScrollbarMetrics {
    track_top_y: f32,
    thumb_top: f32,
    thumb_h: f32,
    max_thumb_top: f32,
}

/// 基于 GPUI 原生文本系统与平台 IME 协议的终端视图（支持中文输入法、动态 Resize 与鼠标框选复制）
pub struct TerminalView {
    pub ws_id: WorkspaceId,
    pub agent_name: String,
    pub term: Arc<ManagedTerminal>,
    pub hub: Arc<SwarmHub>,
    pub focus_handle: FocusHandle,
    pub app: WeakEntity<ArbiterApp>,
    ime_preedit: Option<String>,
    ime_selected_utf16: Range<usize>,
    ime_cursor_bounds: Option<Bounds<Pixels>>,
    last_pty_size: (u16, u16),
    cell_metrics: (f32, f32, f32, f32),
    last_bounds: Option<Bounds<Pixels>>,
    sel_anchor: Option<(isize, usize)>,
    sel_head: Option<(isize, usize)>,
    selection_active: bool,
    is_selecting: bool,
    drag_start_y: Option<f32>,
    last_drag_pos: Option<Point<Pixels>>,
    last_layout_epoch: u64,
    auto_scroll_task: Option<Task<()>>,
    is_dragging_scrollbar: bool,
    scrollbar_drag_grab_offset: f32,
    hovered_link: Option<HoveredTermLink>,
    last_hover_probe: Option<(usize, usize, u64)>,
    last_mouse_pos: Option<Point<Pixels>>,
    link_modifier_held: bool,
    scroll_pixel_remainder: f32,
    font_size: f32,
    multi_click_guard: bool,
    context_menu_pos: Option<Point<Pixels>>,
    search_open: bool,
    search_input: Option<Entity<InputState>>,
    _search_input_sub: Option<Subscription>,
    search_case_sensitive: bool,
    search_regex: bool,
    search_matches: Vec<TerminalSearchMatch>,
    search_current_idx: usize,
    search_error: Option<String>,
    search_last_revision: u64,
    search_last_layout_epoch: u64,
}

impl TerminalView {
    pub fn new(
        ws_id: WorkspaceId,
        term: Arc<ManagedTerminal>,
        hub: Arc<SwarmHub>,
        focus_handle: FocusHandle,
        app: WeakEntity<ArbiterApp>,
    ) -> Self {
        let snap = term.snapshot_arc();
        let initial_layout_epoch = snap.layout_epoch;
        let initial_pty_size = (snap.cols as u16, snap.rows as u16);
        Self {
            ws_id,
            agent_name: term.agent_name.clone(),
            term,
            hub,
            focus_handle,
            app,
            ime_preedit: None,
            ime_selected_utf16: 0..0,
            ime_cursor_bounds: None,
            last_pty_size: initial_pty_size,
            cell_metrics: (7.8, TERMINAL_LINE_HEIGHT, TERMINAL_PAD_X, TERMINAL_PAD_Y),
            last_bounds: None,
            sel_anchor: None,
            sel_head: None,
            selection_active: false,
            is_selecting: false,
            drag_start_y: None,
            last_drag_pos: None,
            last_layout_epoch: initial_layout_epoch,
            auto_scroll_task: None,
            is_dragging_scrollbar: false,
            scrollbar_drag_grab_offset: 0.0,
            hovered_link: None,
            last_hover_probe: None,
            last_mouse_pos: None,
            link_modifier_held: false,
            scroll_pixel_remainder: 0.0,
            font_size: TERMINAL_FONT_SIZE,
            multi_click_guard: false,
            context_menu_pos: None,
            search_open: false,
            search_input: None,
            _search_input_sub: None,
            search_case_sensitive: false,
            search_regex: false,
            search_matches: Vec::new(),
            search_current_idx: 0,
            search_error: None,
            search_last_revision: 0,
            search_last_layout_epoch: initial_layout_epoch,
        }
    }

    /// 替换为新的托管终端实例，重置尺寸与布局纪元并清理旧终端交互状态
    pub fn rebind_terminal(&mut self, term: Arc<ManagedTerminal>, cx: &mut Context<Self>) {
        self.agent_name = term.agent_name.clone();
        self.term = term;
        // 重置尺寸与布局纪元，强制下一帧 prepaint 向 Host 补发 ResizeTerminal
        self.last_pty_size = (0, 0);
        self.last_layout_epoch = 0;
        self.search_last_layout_epoch = 0;
        // 清理旧终端残留的选区、悬停、搜索与右键菜单状态
        self.sel_anchor = None;
        self.sel_head = None;
        self.selection_active = false;
        self.is_selecting = false;
        self.hovered_link = None;
        self.last_hover_probe = None;
        self.search_matches.clear();
        self.search_current_idx = 0;
        self.search_error = None;
        self.search_last_revision = 0;
        self.context_menu_pos = None;
        cx.notify();
    }

    pub fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        let next = clamp_terminal_font_size(font_size);
        if (self.font_size - next).abs() > f32::EPSILON {
            self.font_size = next;
            cx.notify();
        }
    }

    pub fn open_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.context_menu_pos = None;
        if self.search_input.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索终端输出..."));
            let sub = cx.subscribe_in(
                &input,
                window,
                |this, _, ev: &InputEvent, _window, cx| match ev {
                    InputEvent::Change => {
                        this.recompute_search_matches(true, cx);
                    }
                    InputEvent::PressEnter { secondary, .. } => {
                        this.step_search_match(if *secondary { -1 } else { 1 }, cx);
                    }
                    _ => {}
                },
            );
            self.search_input = Some(input);
            self._search_input_sub = Some(sub);
        }
        self.search_open = true;
        let has_query = if let Some(input) = self.search_input.clone() {
            let non_empty = !input.read(cx).value().is_empty();
            input.update(cx, |i, cx| {
                i.focus(window, cx);
                if non_empty {
                    i.select_all(window, cx);
                }
            });
            non_empty
        } else {
            false
        };
        if has_query {
            self.recompute_search_matches(true, cx);
        } else {
            let snap = self.term.snapshot_arc();
            self.search_last_revision = snap.revision;
            self.search_last_layout_epoch = snap.layout_epoch;
            cx.notify();
        }
    }

    pub fn close_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.search_matches.clear();
        self.search_current_idx = 0;
        self.search_error = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    pub fn has_open_context_menu(&self) -> bool {
        self.context_menu_pos.is_some()
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu_pos.take().is_some() {
            cx.notify();
        }
    }

    fn has_blocking_modal(&self, cx: &App) -> bool {
        self.app
            .upgrade()
            .is_some_and(|a| a.read(cx).has_blocking_modal_for_terminal_shortcuts())
    }

    fn rail_close_modal_open(&self, cx: &App) -> bool {
        self.app
            .upgrade()
            .is_some_and(|app| app.read(cx).pending_rail_close_sessions.is_some())
    }

    fn refresh_search_matches_for_snap(
        &mut self,
        snap: &TerminalSnapshot,
        jump_to_match: bool,
        cx: &App,
    ) {
        self.search_last_revision = snap.revision;
        self.search_last_layout_epoch = snap.layout_epoch;
        let query = self
            .search_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        if query.is_empty() {
            self.search_matches.clear();
            self.search_current_idx = 0;
            self.search_error = None;
            return;
        }
        let opts = TerminalSearchOptions {
            case_sensitive: self.search_case_sensitive,
            use_regex: self.search_regex,
        };
        match self.term.search_scrollback(&query, opts, 5000) {
            Ok(matches) => {
                self.search_error = None;
                if matches.is_empty() {
                    self.search_matches.clear();
                    self.search_current_idx = 0;
                } else {
                    if self.search_current_idx >= matches.len() {
                        self.search_current_idx = 0;
                    }
                    self.search_matches = matches;
                    if jump_to_match
                        && let Some(m) = self.search_matches.get(self.search_current_idx)
                    {
                        self.term.scroll_to_abs_line_centered(m.abs_line);
                        self.search_last_revision = self.term.revision();
                    }
                }
            }
            Err(err) => {
                self.search_matches.clear();
                self.search_current_idx = 0;
                self.search_error = Some(err);
            }
        }
    }

    fn recompute_search_matches(&mut self, jump_to_match: bool, cx: &mut Context<Self>) {
        let snap = self.term.snapshot_arc();
        self.refresh_search_matches_for_snap(&snap, jump_to_match, cx);
        cx.notify();
    }

    fn step_search_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        let len = self.search_matches.len() as isize;
        let next = (self.search_current_idx as isize + delta).rem_euclid(len) as usize;
        self.search_current_idx = next;
        if let Some(m) = self.search_matches.get(next) {
            self.term.scroll_to_abs_line_centered(m.abs_line);
            self.search_last_revision = self.term.revision();
        }
        cx.notify();
    }

    fn clear_and_reset_history(&mut self, cx: &mut Context<Self>) {
        self.clear_selection();
        self.hovered_link = None;
        self.last_hover_probe = None;
        self.search_matches.clear();
        self.search_current_idx = 0;
        self.search_error = None;
        let _ = self.term.clear_scrollback_and_screen();
        cx.notify();
    }

    pub fn clear_selection(&mut self) {
        self.sel_anchor = None;
        self.sel_head = None;
        self.selection_active = false;
        self.is_selecting = false;
        self.drag_start_y = None;
        self.last_drag_pos = None;
        self.auto_scroll_task = None;
    }

    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    pub fn is_dragging_scrollbar(&self) -> bool {
        self.is_dragging_scrollbar
    }

    fn sync_layout_epoch(&mut self, layout_epoch: u64) {
        if layout_epoch != self.last_layout_epoch {
            self.last_layout_epoch = layout_epoch;
            self.sel_anchor = None;
            self.sel_head = None;
            self.selection_active = false;
            self.is_selecting = false;
            self.last_drag_pos = None;
            self.auto_scroll_task = None;
            self.drag_start_y = None;
        }
    }

    fn copy_selection_with_toast(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.clear_selection();
            if let Some(app) = self.app.upgrade() {
                app.update(cx, |app, cx| app.set_notice(false, "已复制到剪贴板", cx));
            }
            cx.notify();
        }
    }

    fn scrollbar_metrics(&self, snap: &TerminalSnapshot) -> Option<ScrollbarMetrics> {
        if snap.alt_screen || snap.history_size == 0 || snap.rows == 0 {
            return None;
        }
        let pad_y = self.cell_metrics.3;
        let line_h = self.cell_metrics.1.max(1.0);
        let (track_top_y, track_h) = if let Some(bounds) = self.last_bounds {
            (
                f32::from(bounds.origin.y) + pad_y,
                (f32::from(bounds.size.height) - pad_y * 2.0).max(SCROLLBAR_MIN_THUMB_H),
            )
        } else {
            (pad_y, (snap.rows as f32 * line_h).max(SCROLLBAR_MIN_THUMB_H))
        };
        let total_lines = (snap.history_size + snap.rows) as f32;
        let min_thumb = SCROLLBAR_MIN_THUMB_H.min(track_h);
        let thumb_h = (track_h * snap.rows as f32 / total_lines).clamp(min_thumb, track_h);
        let max_thumb_top = (track_h - thumb_h).max(0.0);
        let ratio = (snap.display_offset as f32 / snap.history_size as f32).clamp(0.0, 1.0);
        let thumb_top = max_thumb_top * (1.0 - ratio);
        Some(ScrollbarMetrics {
            track_top_y,
            thumb_top,
            thumb_h,
            max_thumb_top,
        })
    }

    pub fn handle_window_mouse_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if self.is_dragging_scrollbar {
            let snap = self.term.snapshot_arc();
            if let Some(sb) = self.scrollbar_metrics(&snap)
                && sb.max_thumb_top > 0.0
            {
                let y_in_track = f32::from(pos.y) - sb.track_top_y;
                let desired_thumb_top =
                    (y_in_track - self.scrollbar_drag_grab_offset).clamp(0.0, sb.max_thumb_top);
                let ratio = 1.0 - (desired_thumb_top / sb.max_thumb_top).clamp(0.0, 1.0);
                let target = (ratio * snap.history_size as f32).round() as usize;
                if target != snap.display_offset {
                    self.term.scroll_to_display_offset(target);
                    cx.notify();
                }
            }
            return;
        }
        if !self.is_selecting {
            return;
        }
        let mut changed = self.hovered_link.take().is_some();
        self.last_drag_pos = Some(pos);
        let snap = self.term.snapshot_arc();
        if let Some(cell) = self.point_to_abs_cell(pos, &snap)
            && self.sel_head != Some(cell)
        {
            self.sel_head = Some(cell);
            if self.sel_head != self.sel_anchor {
                self.selection_active = true;
            }
            changed = true;
        }
        self.sync_auto_scroll(pos, cx);
        if changed {
            cx.notify();
        }
    }

    pub fn handle_window_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.multi_click_guard = false;
        if !self.is_selecting && !self.is_dragging_scrollbar {
            return;
        }
        self.is_selecting = false;
        self.is_dragging_scrollbar = false;
        self.drag_start_y = None;
        self.last_drag_pos = None;
        self.auto_scroll_task = None;
        cx.notify();
    }

    fn normalized_selection(&self) -> Option<((isize, usize), (isize, usize))> {
        normalize_selection_coords(self.sel_anchor, self.sel_head, self.selection_active)
    }

    fn point_to_cell(&self, pos: Point<Pixels>) -> Option<(usize, usize)> {
        let bounds = self.last_bounds?;
        let (cell_w, line_h, pad_x, pad_y) = self.cell_metrics;
        if cell_w <= 0.0 || line_h <= 0.0 {
            return None;
        }
        let rel_x = (f32::from(pos.x) - f32::from(bounds.origin.x) - pad_x).max(0.0);
        let rel_y = (f32::from(pos.y) - f32::from(bounds.origin.y) - pad_y).max(0.0);
        let cols = (self.last_pty_size.0 as usize).max(1);
        let rows = (self.last_pty_size.1 as usize).max(1);
        let col = ((rel_x / cell_w).floor() as usize).min(cols - 1);
        let row = ((rel_y / line_h).floor() as usize).min(rows - 1);
        Some((row, col))
    }

    fn point_to_abs_cell(&self, pos: Point<Pixels>, snap: &TerminalSnapshot) -> Option<(isize, usize)> {
        if snap.rows == 0 || snap.cols == 0 {
            return None;
        }
        let (vp_row, col) = self.point_to_cell(pos)?;
        let vp_top_abs =
            snap.evicted_lines as isize + snap.history_size as isize - snap.display_offset as isize;
        Some((
            vp_top_abs + vp_row.min(snap.rows - 1) as isize,
            col.min(snap.cols - 1),
        ))
    }

    fn auto_scroll_delta(&self, pos: Point<Pixels>) -> i32 {
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        let top = f32::from(bounds.origin.y);
        let bottom = top + f32::from(bounds.size.height);
        let pad_y = self.cell_metrics.3;
        let line_h = self.cell_metrics.1.max(1.0);
        compute_auto_scroll_delta(
            f32::from(pos.y),
            top,
            bottom,
            pad_y,
            line_h,
            self.drag_start_y,
        )
    }

    fn sync_auto_scroll(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.is_selecting || self.auto_scroll_delta(pos) == 0 {
            self.auto_scroll_task = None;
            return;
        }
        let snap = self.term.snapshot_arc();
        if snap.alt_screen || snap.history_size == 0 {
            self.auto_scroll_task = None;
            return;
        }
        if self.auto_scroll_task.is_some() {
            return;
        }
        self.auto_scroll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let mut keep_running = false;
                let _ = this.update(cx, |view, cx| {
                    if !view.is_selecting {
                        view.auto_scroll_task = None;
                        return;
                    }
                    let before = view.term.snapshot_arc();
                    if before.alt_screen || before.history_size == 0 {
                        view.auto_scroll_task = None;
                        return;
                    }
                    let Some(pos) = view.last_drag_pos else {
                        view.auto_scroll_task = None;
                        return;
                    };
                    let delta = view.auto_scroll_delta(pos);
                    if delta == 0 {
                        view.auto_scroll_task = None;
                        return;
                    }
                    keep_running = true;
                    let at_limit = (delta > 0 && before.display_offset >= before.history_size)
                        || (delta < 0 && before.display_offset == 0);
                    if !at_limit {
                        view.term.scroll_display(delta);
                    }
                    let snap = view.term.snapshot_arc();
                    let mut changed = !at_limit && snap.display_offset != before.display_offset;
                    if let Some(cell) = view.point_to_abs_cell(pos, &snap)
                        && view.sel_head != Some(cell)
                    {
                        view.sel_head = Some(cell);
                        if view.sel_head != view.sel_anchor {
                            view.selection_active = true;
                        }
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                });
                if !keep_running {
                    break;
                }
            }
        }));
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let snap = self.term.snapshot_arc();
        if snap.cols > 0 && (snap.history_size + snap.rows) > 0 {
            self.sel_anchor = Some((snap.evicted_lines as isize, 0));
            self.sel_head = Some((
                snap.evicted_lines as isize
                    + (snap.history_size + snap.rows).saturating_sub(1) as isize,
                snap.cols.saturating_sub(1),
            ));
            self.selection_active = true;
            self.is_selecting = false;
            self.drag_start_y = None;
            self.last_drag_pos = None;
            self.auto_scroll_task = None;
            cx.notify();
        }
    }

    fn scroll_event_lines(&mut self, event: &ScrollEvent) -> i32 {
        let line_h = self.cell_metrics.1.max(1.0);
        match event.delta {
            ScrollDelta::Lines(p) => p.y.round() as i32,
            ScrollDelta::Pixels(p) => {
                let dy = f32::from(p.y);
                if event.touch_phase == TouchPhase::Started
                    || (dy != 0.0
                        && self.scroll_pixel_remainder != 0.0
                        && dy.signum() != self.scroll_pixel_remainder.signum())
                {
                    self.scroll_pixel_remainder = 0.0;
                }
                self.scroll_pixel_remainder += dy;
                let step = (self.scroll_pixel_remainder / line_h).trunc() as i32;
                self.scroll_pixel_remainder -= step as f32 * line_h;
                step
            }
        }
    }

    fn refresh_hovered_link(&mut self, cx: &mut Context<Self>) {
        if !self.link_modifier_held || self.is_selecting || self.is_dragging_scrollbar {
            self.last_hover_probe = None;
            if self.hovered_link.take().is_some() {
                cx.notify();
            }
            return;
        }
        let Some(pos) = self.last_mouse_pos else {
            self.last_hover_probe = None;
            if self.hovered_link.take().is_some() {
                cx.notify();
            }
            return;
        };
        if !self.last_bounds.is_some_and(|b| b.contains(&pos)) {
            self.last_hover_probe = None;
            if self.hovered_link.take().is_some() {
                cx.notify();
            }
            return;
        }
        match self.point_to_cell(pos) {
            Some((r, c)) => {
                let rev = self.term.revision();
                if self.last_hover_probe != Some((r, c, rev)) {
                    self.last_hover_probe = Some((r, c, rev));
                    let snap = self.term.snapshot_arc();
                    let next = self.detect_link_at_cell(r, c, &snap, cx);
                    if self.hovered_link != next {
                        self.hovered_link = next;
                        cx.notify();
                    }
                }
            }
            None => {
                self.last_hover_probe = None;
                if self.hovered_link.take().is_some() {
                    cx.notify();
                }
            }
        }
    }

    fn selected_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.normalized_selection()?;
        self.term.extract_grid_text(r0, c0, r1, c1)
    }

    /// 根据光标单元格探测终端内文件超链接（支持跨行软换行、表格列折行、`~/` 与 `:line:col`）
    fn detect_link_at_cell(
        &self,
        row: usize,
        col: usize,
        snap: &TerminalSnapshot,
        cx: &App,
    ) -> Option<HoveredTermLink> {
        match detect_link_candidate_in_snapshot(row, col, snap)? {
            DetectedLinkCandidate::Url { url, segments } => Some(HoveredTermLink {
                target: TermLinkTarget::Url(url),
                segments,
            }),
            DetectedLinkCandidate::Path {
                raw_path,
                line,
                col: col_num,
                segments,
            } => {
                let search_roots = self
                    .app
                    .upgrade()
                    .map(|ent| ent.read(cx).terminal_link_search_roots(&self.term.cwd))
                    .unwrap_or_else(|| vec![self.term.cwd.clone()]);
                let resolved = resolve_terminal_path(&raw_path, &search_roots)?;

                Some(HoveredTermLink {
                    target: TermLinkTarget::File {
                        path: resolved,
                        line,
                        col: col_num,
                    },
                    segments,
                })
            }
        }
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.rail_close_modal_open(cx) {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };

        let mut ext_paths: Vec<PathBuf> = Vec::new();
        let mut text_buf = String::new();
        let mut first_image: Option<&Image> = None;

        for entry in &item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    for p in paths.paths() {
                        if !p.as_os_str().is_empty() {
                            ext_paths.push(p.clone());
                        }
                    }
                }
                ClipboardEntry::String(s) => {
                    text_buf.push_str(&s.text);
                }
                ClipboardEntry::Image(img) if first_image.is_none() && !img.bytes.is_empty() => {
                    first_image = Some(img);
                }
                _ => {}
            }
        }

        let payload = if !ext_paths.is_empty() {
            format_paths_for_terminal(&ext_paths)
        } else if !text_buf.is_empty() {
            text_buf
        } else if let Some(img) = first_image {
            let Some(saved) = save_clipboard_image_to_disk(img) else {
                return;
            };
            format_paths_for_terminal(&[saved])
        } else {
            return;
        };

        if payload.is_empty() {
            return;
        }

        self.clear_selection();
        if let Ok(submitted) = self.term.paste_user_text(&payload) {
            if submitted {
                self.hub.record_human_submit(self.ws_id);
            }
            cx.notify();
        }
    }

    fn send_bytes_with_submit(&mut self, bytes: &[u8], is_submit: bool, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        self.clear_selection();
        if let Ok(submitted) = self.term.write_user_input_ex(bytes, is_submit) {
            if submitted {
                self.hub.record_human_submit(self.ws_id);
            }
            cx.notify();
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 搜索框等子组件聚焦时，避免冒泡的编辑键被父级 TerminalView 劫持透传至 PTY
        if !self.focus_handle.is_focused(window) {
            return;
        }

        let ks = &event.keystroke;

        // 输入法拼写期间：仅拦截 Escape 用于取消本地预编辑，其余交由系统输入法处理
        if self.ime_preedit.is_some() {
            if ks.key == "escape" {
                self.ime_preedit = None;
                self.ime_selected_utf16 = 0..0;
                window.notify_text_input_changed(&self.focus_handle);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }

        // 优先消费 Esc 关闭终端右键菜单或搜索栏，绝不向 PTY 透传 0x1b
        if ks.key == "escape"
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && !ks.modifiers.shift
        {
            if self.context_menu_pos.is_some() {
                self.close_context_menu(cx);
                cx.stop_propagation();
                return;
            }
            if self.has_blocking_modal(cx) {
                return;
            }
            if self.search_open {
                self.close_search_bar(window, cx);
                cx.stop_propagation();
                return;
            }
        }

        // 复制快捷键始终由终端界面处理，避免无选区时误发中断。
        let is_copy = (ks.modifiers.platform && ks.key.eq_ignore_ascii_case("c"))
            || (ks.modifiers.control && ks.modifiers.shift && ks.key.eq_ignore_ascii_case("c"));
        if is_copy {
            self.copy_selection_with_toast(cx);
            cx.stop_propagation();
            return;
        }

        // 粘贴：Cmd+V / Ctrl+Shift+V / Shift+Insert（支持纯文本、Finder/资源管理器文件及剪贴板截图）
        let is_paste = (ks.modifiers.platform && ks.key.eq_ignore_ascii_case("v"))
            || (ks.modifiers.control && ks.modifiers.shift && ks.key.eq_ignore_ascii_case("v"))
            || (ks.modifiers.shift
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
                && ks.key == "insert");
        if is_paste {
            self.paste_from_clipboard(cx);
            cx.stop_propagation();
            return;
        }

        // Cmd+K 真·清屏并清历史
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("k") {
            self.clear_and_reset_history(cx);
            cx.stop_propagation();
            return;
        }

        // Cmd+A 全选历史与可见区域
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("a") {
            self.select_all(cx);
            cx.stop_propagation();
            return;
        }

        // macOS 终端行编辑与非备用屏滚屏快捷键
        if cfg!(target_os = "macos")
            && ks.modifiers.platform
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.shift
        {
            let mac_edit: Option<&[u8]> = match ks.key.as_str() {
                "left" => Some(b"\x01"),
                "right" => Some(b"\x05"),
                "backspace" => Some(b"\x15"),
                "delete" => Some(b"\x0b"),
                _ => None,
            };
            if let Some(seq) = mac_edit {
                self.send_bytes_with_submit(seq, false, cx);
                cx.stop_propagation();
                return;
            }
            let snap = self.term.snapshot_arc();
            if snap.alt_screen || snap.mouse_mode {
                let seq: Option<Vec<u8>> = match ks.key.as_str() {
                    "pageup" => Some(b"\x1b[5~".to_vec()),
                    "pagedown" => Some(b"\x1b[6~".to_vec()),
                    "up" => {
                        if snap.mouse_mode {
                            let btn = 64u8;
                            let mut buf = Vec::new();
                            for _ in 0..3 {
                                if snap.sgr_mouse {
                                    buf.extend_from_slice(format!("\x1b[<{btn};1;1M").as_bytes());
                                } else {
                                    buf.extend_from_slice(&[0x1b, b'[', b'M', 32 + btn, 33, 33]);
                                }
                            }
                            Some(buf)
                        } else {
                            let step = if snap.app_cursor { b"\x1bOA" } else { b"\x1b[A" };
                            Some(step.repeat(3))
                        }
                    }
                    "down" => {
                        if snap.mouse_mode {
                            let btn = 65u8;
                            let mut buf = Vec::new();
                            for _ in 0..3 {
                                if snap.sgr_mouse {
                                    buf.extend_from_slice(format!("\x1b[<{btn};1;1M").as_bytes());
                                } else {
                                    buf.extend_from_slice(&[0x1b, b'[', b'M', 32 + btn, 33, 33]);
                                }
                            }
                            Some(buf)
                        } else {
                            let step = if snap.app_cursor { b"\x1bOB" } else { b"\x1b[B" };
                            Some(step.repeat(3))
                        }
                    }
                    _ => None,
                };
                if let Some(bytes) = seq {
                    self.term.write_pty_raw(&bytes);
                    cx.stop_propagation();
                    return;
                }
            }
            if !snap.alt_screen {
                let page = (self.last_pty_size.1 as i32 - 2).max(1);
                let scrolled = match ks.key.as_str() {
                    "pageup" => {
                        self.term.scroll_display(page);
                        true
                    }
                    "pagedown" => {
                        self.term.scroll_display(-page);
                        true
                    }
                    "up" => {
                        self.term.scroll_display(3);
                        true
                    }
                    "down" => {
                        self.term.scroll_display(-3);
                        true
                    }
                    "home" => {
                        self.term.scroll_to_top();
                        true
                    }
                    "end" => {
                        self.term.scroll_to_bottom();
                        true
                    }
                    _ => false,
                };
                if scrolled {
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
            }
        }

        // 放行其余 Cmd+* 应用级全局快捷键
        if ks.modifiers.platform {
            return;
        }

        // 非备用屏下 Shift+PageUp/PageDown/Home/End 本地翻页滚屏
        if ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !self.term.snapshot_arc().alt_screen
        {
            let page = (self.last_pty_size.1 as i32 - 2).max(1);
            let scrolled = match ks.key.as_str() {
                "pageup" => {
                    self.term.scroll_display(page);
                    true
                }
                "pagedown" => {
                    self.term.scroll_display(-page);
                    true
                }
                "home" => {
                    self.term.scroll_to_top();
                    true
                }
                "end" => {
                    self.term.scroll_to_bottom();
                    true
                }
                _ => false,
            };
            if scrolled {
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }

        // Tab 全组合兼容（优先于 Ctrl/Alt 分支处理，防止被通用分支截走）
        if ks.key == "tab" {
            let seq: &[u8] = if ks.modifiers.control && ks.modifiers.shift {
                b"\x1b[27;6;9~"
            } else if ks.modifiers.control {
                b"\x1b[27;5;9~"
            } else if ks.modifiers.alt && ks.modifiers.shift {
                b"\x1b\x1b[Z"
            } else if ks.modifiers.alt {
                b"\x1b\t"
            } else if ks.modifiers.shift {
                b"\x1b[Z"
            } else {
                b"\t"
            };
            self.send_bytes_with_submit(seq, false, cx);
            cx.stop_propagation();
            return;
        }

        // 终端内换行与提交语义拆分：Shift+Enter / Option+Enter / Ctrl+Enter 插入换行而不提交
        if ks.key == "enter" {
            if ks.modifiers.alt {
                self.send_bytes_with_submit(b"\x1b\r", false, cx);
                cx.stop_propagation();
                return;
            }
            if ks.modifiers.shift || ks.modifiers.control {
                let seq: &[u8] = if self.term.is_bracketed_paste_enabled() {
                    b"\x1b[200~\n\x1b[201~"
                } else {
                    b"\x1b\r"
                };
                self.send_bytes_with_submit(seq, false, cx);
                cx.stop_propagation();
                return;
            }
            self.send_bytes_with_submit(b"\r", true, cx);
            cx.stop_propagation();
            return;
        }

        // 非 macOS 下放行 Ctrl+Shift+F 与 Ctrl+=/-/+/0 到全局快捷键路由
        #[cfg(not(target_os = "macos"))]
        if should_passthrough_non_macos_ctrl_shortcut(ks) {
            return;
        }

        // Ctrl+* 控制字符映射
        if ks.modifiers.control && !ks.modifiers.alt {
            if ks.key == "space" {
                self.send_bytes_with_submit(&[0x00], false, cx);
                cx.stop_propagation();
                return;
            }
            if ks.key == "backspace" {
                self.send_bytes_with_submit(&[0x17], false, cx);
                cx.stop_propagation();
                return;
            }
            if matches!(ks.key.as_str(), "-" | "_" | "/") {
                self.send_bytes_with_submit(&[0x1f], false, cx);
                cx.stop_propagation();
                return;
            }
            if ks.key.len() == 1 {
                let ch = ks.key.as_bytes()[0].to_ascii_lowercase();
                let ctrl_byte = match ch {
                    b'a'..=b'z' => Some(ch - b'a' + 1),
                    b'@' | b'2' | b'`' => Some(0x00),
                    b'[' | b'3' => Some(0x1b),
                    b'\\' | b'4' => Some(0x1c),
                    b']' | b'5' => Some(0x1d),
                    b'^' | b'6' => Some(0x1e),
                    b'7' => Some(0x1f),
                    b'8' => Some(0x7f),
                    _ => None,
                };
                if let Some(byte) = ctrl_byte {
                    self.send_bytes_with_submit(&[byte], false, cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }

        // Alt/Option 词移动、删除与通用 ESC+ASCII 前缀映射
        if ks.modifiers.alt && !ks.modifiers.control {
            let alt_seq: Option<&[u8]> = match ks.key.as_str() {
                "backspace" => Some(b"\x1b\x7f"),
                "escape" => Some(b"\x1b\x1b"),
                "delete" if !ks.modifiers.shift => Some(b"\x1bd"),
                "d" if !ks.modifiers.shift => Some(b"\x1bd"),
                "left" | "b" if !ks.modifiers.shift => Some(b"\x1bb"),
                "right" | "f" if !ks.modifiers.shift => Some(b"\x1bf"),
                _ => None,
            };
            if let Some(seq) = alt_seq {
                self.send_bytes_with_submit(seq, false, cx);
                cx.stop_propagation();
                return;
            }
            if ks.key.len() == 1 && ks.key.is_ascii() {
                let byte = if ks.modifiers.shift {
                    ks.key_char
                        .as_deref()
                        .filter(|s| s.len() == 1 && s.is_ascii())
                        .map(|s| s.as_bytes()[0])
                        .unwrap_or_else(|| ks.key.as_bytes()[0].to_ascii_uppercase())
                } else {
                    ks.key.as_bytes()[0]
                };
                self.send_bytes_with_submit(&[0x1b, byte], false, cx);
                cx.stop_propagation();
                return;
            }
        }

        // 带修饰键的方向键、Home/End 与 F1~F12 输出标准 xterm CSI 序列
        if ks.modifiers.shift || ks.modifiers.alt || ks.modifiers.control {
            let mod_param = 1
                + usize::from(ks.modifiers.shift)
                + usize::from(ks.modifiers.alt) * 2
                + usize::from(ks.modifiers.control) * 4;
            if let Some(suffix) = match ks.key.as_str() {
                "up" => Some('A'),
                "down" => Some('B'),
                "right" => Some('C'),
                "left" => Some('D'),
                "home" => Some('H'),
                "end" => Some('F'),
                "f1" => Some('P'),
                "f2" => Some('Q'),
                "f3" => Some('R'),
                "f4" => Some('S'),
                _ => None,
            } {
                let seq = format!("\x1b[1;{mod_param}{suffix}");
                self.send_bytes_with_submit(seq.as_bytes(), false, cx);
                cx.stop_propagation();
                return;
            }
            if let Some(code) = match ks.key.as_str() {
                "insert" => Some(2),
                "delete" => Some(3),
                "pageup" => Some(5),
                "pagedown" => Some(6),
                "f5" => Some(15),
                "f6" => Some(17),
                "f7" => Some(18),
                "f8" => Some(19),
                "f9" => Some(20),
                "f10" => Some(21),
                "f11" => Some(23),
                "f12" => Some(24),
                _ => None,
            } {
                let seq = format!("\x1b[{code};{mod_param}~");
                self.send_bytes_with_submit(seq.as_bytes(), false, cx);
                cx.stop_propagation();
                return;
            }
        }

        let app_cursor = self.term.snapshot_arc().app_cursor;
        let special_bytes: Option<&[u8]> = match ks.key.as_str() {
            "backspace" => Some(&[0x7f]),
            "insert" => Some(b"\x1b[2~"),
            "delete" => Some(b"\x1b[3~"),
            "escape" => Some(&[0x1b]),
            "up" => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }),
            "down" => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }),
            "right" => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }),
            "left" => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }),
            "home" => Some(if app_cursor { b"\x1bOH" } else { b"\x1b[H" }),
            "end" => Some(if app_cursor { b"\x1bOF" } else { b"\x1b[F" }),
            "pageup" => Some(b"\x1b[5~"),
            "pagedown" => Some(b"\x1b[6~"),
            "f1" => Some(b"\x1bOP"),
            "f2" => Some(b"\x1bOQ"),
            "f3" => Some(b"\x1bOR"),
            "f4" => Some(b"\x1bOS"),
            "f5" => Some(b"\x1b[15~"),
            "f6" => Some(b"\x1b[17~"),
            "f7" => Some(b"\x1b[18~"),
            "f8" => Some(b"\x1b[19~"),
            "f9" => Some(b"\x1b[20~"),
            "f10" => Some(b"\x1b[21~"),
            "f11" => Some(b"\x1b[23~"),
            "f12" => Some(b"\x1b[24~"),
            _ => None,
        };
        if let Some(seq) = special_bytes {
            self.send_bytes_with_submit(seq, false, cx);
            cx.stop_propagation();
        }
    }
}

impl EntityInputHandler for TerminalView {
    fn accepts_text_input(&self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        !self.rail_close_modal_open(cx)
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let Some(preedit) = self.ime_preedit.as_deref() else {
            *adjusted_range = Some(0..0);
            return Some(String::new());
        };
        let (sliced, actual) = utf16_slice(preedit, range_utf16);
        *adjusted_range = Some(actual);
        Some(sliced)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.rail_close_modal_open(cx) {
            return None;
        }
        // 接受输入时必须返回 Some，macOS NSTextInputClient 才能稳定开启候选词窗口
        if self.ime_preedit.is_some() {
            Some(UTF16Selection {
                range: self.ime_selected_utf16.clone(),
                reversed: false,
            })
        } else {
            Some(UTF16Selection {
                range: 0..0,
                reversed: false,
            })
        }
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.ime_preedit
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| 0..s.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_preedit.is_some() {
            self.ime_preedit = None;
            self.ime_selected_utf16 = 0..0;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 原生 IME 回调可使用上一帧的 handler，且不经过 KeyDown 捕获。
        if self.rail_close_modal_open(cx) {
            self.unmark_text(window, cx);
            return;
        }
        self.ime_preedit = None;
        self.ime_selected_utf16 = 0..0;
        self.clear_selection();
        if !text.is_empty()
            && let Ok(submitted) = self.term.write_user_input(text.as_bytes())
            && submitted
        {
            self.hub.record_human_submit(self.ws_id);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rail_close_modal_open(cx) {
            self.unmark_text(window, cx);
            return;
        }
        if new_text.is_empty() {
            self.ime_preedit = None;
            self.ime_selected_utf16 = 0..0;
        } else {
            let total_u16 = new_text.encode_utf16().count();
            self.ime_preedit = Some(new_text.to_string());
            self.ime_selected_utf16 = new_selected_range.unwrap_or(total_u16..total_u16);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(b) = self.ime_cursor_bounds {
            return Some(b);
        }
        let (cell_w, line_h, pad_x, pad_y) = self.cell_metrics;
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(pad_x),
                element_bounds.origin.y + px(pad_y),
            ),
            size(px(cell_w.max(6.0)), px(line_h.max(14.0))),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(0)
    }
}

impl TerminalView {
    fn render_search_opt_btn(
        &self,
        id: &'static str,
        label: &'static str,
        tip: &'static str,
        active: bool,
        theme: &Theme,
        on_click: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        h_flex()
            .id(id)
            .h(px(22.0))
            .px_1()
            .items_center()
            .justify_center()
            .rounded(px(ui_tokens::RADIUS_SM))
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
            .on_click(cx.listener(move |this, _, _, cx| {
                on_click(this, cx);
            }))
            .child(label)
    }

    fn render_search_bar(
        &self,
        theme: &Theme,
        term_pal: ui_tokens::TerminalPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(input) = self.search_input.as_ref() else {
            return div().into_any_element();
        };
        let total = self.search_matches.len();
        let has_matches = total > 0;
        let count_text = if let Some(err) = &self.search_error {
            err.clone()
        } else if total == 0 {
            "0 / 0".to_string()
        } else {
            let cur = (self.search_current_idx + 1).min(total);
            format!("{cur} / {total}")
        };

        h_flex()
            .id("terminal-search-bar")
            .absolute()
            .top(px(8.0))
            .right(px(SCROLLBAR_GUTTER_W + 10.0))
            .w(px(340.0))
            .max_w(relative(0.92))
            .px_2()
            .py_1()
            .gap_1()
            .items_center()
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(term_pal.context_menu_border)
            .bg(term_pal.context_menu_bg)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let ks = &event.keystroke;
                if ks.key == "escape"
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.platform
                    && !ks.modifiers.shift
                {
                    if this.has_blocking_modal(cx) {
                        return;
                    }
                    this.close_search_bar(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(110.0))
                    .child(Input::new(input).small()),
            )
            .child(self.render_search_opt_btn(
                "terminal-search-case",
                "Aa",
                "区分大小写",
                self.search_case_sensitive,
                theme,
                |this, cx| {
                    this.search_case_sensitive = !this.search_case_sensitive;
                    this.recompute_search_matches(true, cx);
                },
                cx,
            ))
            .child(self.render_search_opt_btn(
                "terminal-search-regex",
                ".*",
                "正则表达式",
                self.search_regex,
                theme,
                |this, cx| {
                    this.search_regex = !this.search_regex;
                    this.recompute_search_matches(true, cx);
                },
                cx,
            ))
            .child(
                div()
                    .min_w(px(38.0))
                    .max_w(px(68.0))
                    .text_xs()
                    .font_family(TERMINAL_FONT_FAMILY)
                    .text_color(if self.search_error.is_some() {
                        ui_tokens::semantic_danger(theme)
                    } else if has_matches {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .truncate()
                    .child(count_text),
            )
            .child(
                Button::new("terminal-search-prev")
                    .ghost()
                    .with_size(Size::XSmall)
                    .disabled(!has_matches)
                    .icon(LucideIcon::ArrowUp)
                    .tooltip("上一处匹配 (Shift+Enter)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_search_match(-1, cx);
                    })),
            )
            .child(
                Button::new("terminal-search-next")
                    .ghost()
                    .with_size(Size::XSmall)
                    .disabled(!has_matches)
                    .icon(LucideIcon::ArrowDown)
                    .tooltip("下一处匹配 (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_search_match(1, cx);
                    })),
            )
            .child(
                Button::new("terminal-search-close")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(LucideIcon::X)
                    .tooltip("关闭查找 (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_search_bar(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_context_menu_item(
        &self,
        id: &'static str,
        label: &'static str,
        shortcut: &'static str,
        disabled: bool,
        tokens: &ui_tokens::UiTokens,
        on_click: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let row = h_flex()
            .id(id)
            .h(px(28.0))
            .px_2()
            .rounded(px(ui_tokens::RADIUS_SM))
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(if disabled {
                tokens.text_muted
            } else {
                tokens.text_primary
            })
            .child(label)
            .when(!shortcut.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(tokens.text_muted)
                        .child(shortcut),
                )
            });

        if disabled {
            row.cursor_default()
        } else {
            let hover_bg = tokens.row_hover;
            row.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_click(this, window, cx);
                }))
        }
    }

    fn render_context_menu(
        &self,
        menu_pos: Point<Pixels>,
        has_selection: bool,
        display_offset: usize,
        tokens: &ui_tokens::UiTokens,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let term_pal = tokens.terminal;
        let copy_sc = if cfg!(target_os = "macos") {
            "⌘C"
        } else {
            "Ctrl+Shift+C"
        };
        let paste_sc = if cfg!(target_os = "macos") {
            "⌘V"
        } else {
            "Ctrl+Shift+V"
        };
        let select_all_sc = if cfg!(target_os = "macos") { "⌘A" } else { "" };
        let find_sc = if cfg!(target_os = "macos") {
            "⌘F"
        } else {
            "Ctrl+Shift+F"
        };
        let clear_sc = if cfg!(target_os = "macos") { "⌘K" } else { "" };

        v_flex()
            .id("terminal-context-menu")
            .absolute()
            .left(menu_pos.x)
            .top(menu_pos.y)
            .w(px(CONTEXT_MENU_W))
            .p_1()
            .gap_0p5()
            .rounded(px(ui_tokens::RADIUS_MD))
            .border_1()
            .border_color(term_pal.context_menu_border)
            .bg(term_pal.context_menu_bg)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(self.render_context_menu_item(
                "terminal-ctx-copy",
                "复制",
                copy_sc,
                !has_selection,
                tokens,
                |this, _, cx| {
                    this.close_context_menu(cx);
                    this.copy_selection_with_toast(cx);
                },
                cx,
            ))
            .child(self.render_context_menu_item(
                "terminal-ctx-paste",
                "粘贴",
                paste_sc,
                false,
                tokens,
                |this, _, cx| {
                    this.close_context_menu(cx);
                    this.paste_from_clipboard(cx);
                },
                cx,
            ))
            .child(self.render_context_menu_item(
                "terminal-ctx-select-all",
                "全选",
                select_all_sc,
                false,
                tokens,
                |this, _, cx| {
                    this.close_context_menu(cx);
                    this.select_all(cx);
                },
                cx,
            ))
            .child(div().my_0p5().h(px(1.0)).bg(tokens.border_subtle))
            .child(self.render_context_menu_item(
                "terminal-ctx-find",
                "查找",
                find_sc,
                false,
                tokens,
                |this, window, cx| {
                    this.close_context_menu(cx);
                    this.open_search_bar(window, cx);
                },
                cx,
            ))
            .child(self.render_context_menu_item(
                "terminal-ctx-clear",
                "清屏并清历史",
                clear_sc,
                false,
                tokens,
                |this, _, cx| {
                    this.close_context_menu(cx);
                    this.clear_and_reset_history(cx);
                },
                cx,
            ))
            .child(self.render_context_menu_item(
                "terminal-ctx-scroll-bottom",
                "回到底部",
                "",
                display_offset == 0,
                tokens,
                |this, _, cx| {
                    this.close_context_menu(cx);
                    this.term.scroll_to_bottom();
                    cx.notify();
                },
                cx,
            ))
            .into_any_element()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let focused = focus_handle.is_focused(window);
        let theme = cx.theme().clone();
        let tokens = ui_tokens::UiTokens::from_theme(&theme);
        let term_pal = tokens.terminal;
        let primary_color: Hsla = term_pal.cursor_bg;
        let link_color: Hsla = tokens.info.fg;
        if self.ime_preedit.is_some() && self.rail_close_modal_open(cx) {
            self.ime_preedit = None;
            self.ime_selected_utf16 = 0..0;
        }
        let ime_preedit = self.ime_preedit.clone();
        let snap_render = self.term.snapshot_arc();
        self.sync_layout_epoch(snap_render.layout_epoch);
        if self.search_open
            && (snap_render.revision != self.search_last_revision
                || snap_render.layout_epoch != self.search_last_layout_epoch)
        {
            self.refresh_search_matches_for_snap(&snap_render, false, cx);
        }
        let search_open = self.search_open;
        let context_menu_pos = self.context_menu_pos;
        let has_selection = self.normalized_selection().is_some();
        let font_size_f = self.font_size;
        let scrollbar_metrics = self.scrollbar_metrics(&snap_render);
        let display_offset = snap_render.display_offset;
        let is_dragging_scrollbar = self.is_dragging_scrollbar;
        let pad_y_render = self.cell_metrics.3;
        let hovered_link = self.hovered_link.clone();
        let is_hovering_link = hovered_link.is_some();
        let term_prepaint = self.term.clone();
        let view_prepaint = view_entity.clone();
        let view_paint = view_entity.clone();
        let fh_paint = focus_handle.clone();
        let fh_mouse = focus_handle.clone();
        let fh_right = focus_handle.clone();
        let fh_drop = focus_handle.clone();

        div()
            .id(SharedString::from(format!(
                "native-term-{}",
                self.agent_name
            )))
            .relative()
            .key_context(TERMINAL_KEY_CONTEXT)
            .track_focus(&focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(term_pal.canvas_bg)
            .when(is_hovering_link, |s| s.cursor_pointer())
            .when(!is_hovering_link, |s| s.cursor_text())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !*hovered {
                    this.last_mouse_pos = None;
                    this.last_hover_probe = None;
                    if this.hovered_link.take().is_some() {
                        cx.notify();
                    }
                }
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                let active = is_link_modifier_active(&ev.modifiers);
                if this.link_modifier_held != active {
                    this.link_modifier_held = active;
                    this.last_hover_probe = None;
                    this.refresh_hovered_link(cx);
                }
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                if this.rail_close_modal_open(cx) {
                    return;
                }
                fh_drop.focus(window, cx);
                let items: Vec<PathBuf> = paths
                    .paths()
                    .iter()
                    .filter(|p| !p.as_os_str().is_empty())
                    .cloned()
                    .collect();
                if items.is_empty() {
                    return;
                }
                let formatted = format_paths_for_terminal(&items);
                if formatted.is_empty() {
                    return;
                }
                this.clear_selection();
                if let Ok(submitted) = this.term.paste_user_text(&formatted) {
                    if submitted {
                        this.hub.record_human_submit(this.ws_id);
                    }
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key_down(event, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Copy, _, cx| {
                    if !this.rail_close_modal_open(cx) {
                        this.copy_selection_with_toast(cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Paste, _, cx| {
                    this.paste_from_clipboard(cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::SelectAll, _, cx| {
                    if !this.rail_close_modal_open(cx) {
                        this.select_all(cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    fh_mouse.focus(window, cx);
                    this.context_menu_pos = None;
                    let snap = this.term.snapshot_arc();
                    if let Some(cell) = this.point_to_abs_cell(ev.position, &snap) {
                        if ev.click_count >= 3 {
                            if let Some((start, end)) = this.term.logical_line_range_at(cell.0) {
                                this.sel_anchor = Some(start);
                                this.sel_head = Some(end);
                                this.selection_active = true;
                            } else {
                                this.sel_anchor = Some(cell);
                                this.sel_head = Some(cell);
                                this.selection_active = false;
                            }
                            this.is_selecting = false;
                            this.multi_click_guard = true;
                            this.drag_start_y = None;
                            this.last_drag_pos = None;
                            this.auto_scroll_task = None;
                            cx.notify();
                            return;
                        }
                        if ev.click_count == 2 {
                            if let Some((start, end)) = this.term.word_range_at(cell.0, cell.1) {
                                this.sel_anchor = Some(start);
                                this.sel_head = Some(end);
                                this.selection_active = true;
                            } else {
                                this.sel_anchor = Some(cell);
                                this.sel_head = Some(cell);
                                this.selection_active = false;
                            }
                            this.is_selecting = false;
                            this.multi_click_guard = true;
                            this.drag_start_y = None;
                            this.last_drag_pos = None;
                            this.auto_scroll_task = None;
                            cx.notify();
                            return;
                        }
                        this.multi_click_guard = false;
                        if ev.modifiers.shift && this.sel_anchor.is_some() {
                            this.sel_head = Some(cell);
                            this.selection_active = true;
                        } else {
                            this.sel_anchor = Some(cell);
                            this.sel_head = Some(cell);
                            this.selection_active = false;
                        }
                        this.is_selecting = true;
                        this.drag_start_y = Some(f32::from(ev.position.y));
                        this.last_drag_pos = Some(ev.position);
                        this.auto_scroll_task = None;
                        cx.notify();
                    } else {
                        this.multi_click_guard = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    fh_right.focus(window, cx);
                    let clamped = clamp_context_menu_pos(ev.position, this.last_bounds);
                    this.context_menu_pos = Some(clamped);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.last_mouse_pos = Some(ev.position);
                this.link_modifier_held = is_link_modifier_active(&ev.modifiers);
                if this.is_selecting || this.is_dragging_scrollbar {
                    if ev.dragging() {
                        this.handle_window_mouse_move(ev.position, cx);
                    } else {
                        this.handle_window_mouse_up(cx);
                    }
                } else {
                    this.refresh_hovered_link(cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    if this.is_dragging_scrollbar {
                        this.handle_window_mouse_up(cx);
                        return;
                    }
                    if this.multi_click_guard {
                        this.multi_click_guard = false;
                        this.is_selecting = false;
                        this.drag_start_y = None;
                        this.last_drag_pos = None;
                        this.auto_scroll_task = None;
                        return;
                    }
                    if this.is_selecting {
                        let snap = this.term.snapshot_arc();
                        if let Some(cell) = this.point_to_abs_cell(ev.position, &snap) {
                            this.sel_head = Some(cell);
                            if this.sel_head != this.sel_anchor {
                                this.selection_active = true;
                            }
                        }
                        let is_click = this.sel_anchor == this.sel_head;
                        this.is_selecting = false;
                        this.drag_start_y = None;
                        this.last_drag_pos = None;
                        this.auto_scroll_task = None;
                        if is_click && is_link_modifier_active(&ev.modifiers) {
                            let link = this.hovered_link.clone().or_else(|| {
                                this.point_to_cell(ev.position)
                                    .and_then(|(r, c)| this.detect_link_at_cell(r, c, &snap, cx))
                            });
                            if let Some(link) = link {
                                this.clear_selection();
                                match link.target {
                                    TermLinkTarget::Url(url) => {
                                        cx.open_url(&url);
                                    }
                                    TermLinkTarget::File { path, line, col } => {
                                        if let Some(app_ent) = this.app.upgrade() {
                                            window.defer(cx, move |window, cx| {
                                                app_ent.update(cx, |app, cx| {
                                                    app.open_terminal_file_link(
                                                        path, line, col, window, cx,
                                                    );
                                                });
                                            });
                                        }
                                    }
                                }
                                cx.notify();
                                return;
                            }
                        }
                        cx.notify();
                    }
                }),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let lines = this.scroll_event_lines(event);
                if lines == 0 {
                    return;
                }
                let snap = this.term.snapshot_arc();
                if snap.mouse_mode && !event.modifiers.shift {
                    let (row_0, col_0) = this.point_to_cell(event.position).unwrap_or((0, 0));
                    let row_1 = (row_0 + 1).clamp(1, snap.rows.max(1));
                    let col_1 = (col_0 + 1).clamp(1, snap.cols.max(1));
                    let btn: u8 = if lines > 0 { 64 } else { 65 };
                    let steps = lines.unsigned_abs().min(8);
                    let mut buf = Vec::with_capacity(steps as usize * 16);
                    for _ in 0..steps {
                        if snap.sgr_mouse {
                            buf.extend_from_slice(
                                format!("\x1b[<{btn};{col_1};{row_1}M").as_bytes(),
                            );
                        } else if col_1 <= 223 && row_1 <= 223 {
                            buf.extend_from_slice(&[
                                0x1b,
                                b'[',
                                b'M',
                                32 + btn,
                                32 + col_1 as u8,
                                32 + row_1 as u8,
                            ]);
                        }
                    }
                    this.term.write_pty_raw(&buf);
                    return;
                }
                if snap.alt_screen && !event.modifiers.shift {
                    let step = if lines > 0 {
                        if snap.app_cursor {
                            b"\x1bOA".as_slice()
                        } else {
                            b"\x1b[A".as_slice()
                        }
                    } else if snap.app_cursor {
                        b"\x1bOB".as_slice()
                    } else {
                        b"\x1b[B".as_slice()
                    };
                    let steps = lines.unsigned_abs().min(8) as usize;
                    this.term.write_pty_raw(&step.repeat(steps));
                    return;
                }
                this.term.scroll_display(lines);
                if this.is_selecting
                    && let Some(pos) = this.last_drag_pos
                {
                    let snap = this.term.snapshot_arc();
                    if let Some(cell) = this.point_to_abs_cell(pos, &snap) {
                        this.sel_head = Some(cell);
                        if this.sel_head != this.sel_anchor {
                            this.selection_active = true;
                        }
                    }
                }
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let base_font = font(TERMINAL_FONT_FAMILY);
                        let font_size = px(font_size_f);
                        let text_sys = window.text_system();
                        let font_id = text_sys.resolve_font(&base_font);
                        let cell_w =
                            f32::from(text_sys.layout_width(font_id, font_size, 'M')).max(6.0);
                        let line_h = compute_terminal_line_height(font_size_f);
                        let pad_x = TERMINAL_PAD_X;
                        let pad_y = TERMINAL_PAD_Y;

                        let inner_w = (f32::from(bounds.size.width)
                            - pad_x * 2.0
                            - SCROLLBAR_GUTTER_W)
                            .max(cell_w * 20.0);
                        let inner_h =
                            (f32::from(bounds.size.height) - pad_y * 2.0).max(line_h * 6.0);
                        let target_cols = (inner_w / cell_w).floor().clamp(20.0, 400.0) as u16;
                        let target_rows = (inner_h / line_h).floor().clamp(6.0, 160.0) as u16;

                        let need_resize = view_prepaint.update(cx, |this, _| {
                            this.cell_metrics = (cell_w, line_h, pad_x, pad_y);
                            this.last_bounds = Some(bounds);
                            // 注入临界窗口及注入后 300ms 冷却窗内跳过 SIGWINCH，避免破坏回显检测与快照比对；保持 last_pty_size 待冷却结束后同步
                            if this.last_pty_size != (target_cols, target_rows)
                                && !this.term.is_paste_submitting()
                                && this.term.last_inject_elapsed_ms().is_none_or(|ms| ms > 300)
                            {
                                this.last_pty_size = (target_cols, target_rows);
                                true
                            } else {
                                false
                            }
                        });
                        if need_resize {
                            let _ = term_prepaint.resize(target_cols, target_rows);
                        }

                        let snap = term_prepaint.snapshot_arc();
                        let (selection, search_matches, search_current_match) =
                            view_prepaint.update(cx, |this, cx| {
                                this.sync_layout_epoch(snap.layout_epoch);
                                if this.search_open
                                    && (snap.revision != this.search_last_revision
                                        || snap.layout_epoch != this.search_last_layout_epoch)
                                {
                                    this.refresh_search_matches_for_snap(&snap, false, cx);
                                    cx.notify();
                                }
                                let current = if this.search_open {
                                    this.search_matches.get(this.search_current_idx).copied()
                                } else {
                                    None
                                };
                                let matches = if this.search_open {
                                    this.search_matches.clone()
                                } else {
                                    Vec::new()
                                };
                                (this.normalized_selection(), matches, current)
                            });

                        TerminalPrepaint {
                            snap,
                            selection,
                            search_matches,
                            search_current_match,
                            cell_w,
                            line_h,
                            pad_x,
                            pad_y,
                            base_font,
                            font_size,
                        }
                    },
                    move |bounds, prepaint, window, cx| {
                        // 保留焦点；关闭弹窗后下一帧自动恢复原生输入注册。
                        if fh_paint.is_focused(window)
                            && !view_paint.read(cx).rail_close_modal_open(cx)
                        {
                            window.handle_input(
                                &fh_paint,
                                ElementInputHandler::new(bounds, view_paint.clone()),
                                cx,
                            );
                        }

                        let view_scroll = view_paint.clone();
                        window.on_mouse_event::<ScrollEvent>(move |ev, phase, _, cx| {
                            if phase != DispatchPhase::Capture || !view_scroll.read(cx).is_selecting
                            {
                                return;
                            }
                            cx.stop_propagation();
                            view_scroll.update(cx, |this, cx| {
                                let lines = this.scroll_event_lines(ev);
                                if lines == 0 {
                                    return;
                                }
                                let snap = this.term.snapshot_arc();
                                if !snap.alt_screen || ev.modifiers.shift {
                                    this.term.scroll_display(lines);
                                    if let Some(pos) = this.last_drag_pos {
                                        let new_snap = this.term.snapshot_arc();
                                        if let Some(cell) = this.point_to_abs_cell(pos, &new_snap) {
                                            this.sel_head = Some(cell);
                                            if this.sel_head != this.sel_anchor {
                                                this.selection_active = true;
                                            }
                                        }
                                    }
                                    cx.notify();
                                }
                            });
                        });

                        let snap = &prepaint.snap;
                        let selection = prepaint.selection;
                        let cell_w = prepaint.cell_w;
                        let line_h = prepaint.line_h;
                        let pad_x = prepaint.pad_x;
                        let pad_y = prepaint.pad_y;
                        let origin_x = bounds.origin.x + px(pad_x);
                        let origin_y = bounds.origin.y + px(pad_y);

                        // 1. 更新系统 IME 候选窗坐标锚点
                        let preedit_cols = ime_preedit
                            .as_deref()
                            .map(|s| {
                                s.chars()
                                    .map(|c| if c.is_ascii() { 1usize } else { 2usize })
                                    .sum::<usize>()
                            })
                            .unwrap_or(0);
                        let ime_col = snap.cursor_col + preedit_cols;
                        let ime_anchor_bounds = Bounds::new(
                            point(
                                origin_x + px(ime_col as f32 * cell_w),
                                origin_y + px(snap.cursor_row as f32 * line_h),
                            ),
                            size(px(cell_w), px(line_h)),
                        );
                        if focused {
                            let moved = view_paint.update(cx, |this, _| {
                                this.ime_cursor_bounds.replace(ime_anchor_bounds)
                                    != Some(ime_anchor_bounds)
                            });
                            if moved {
                                window.invalidate_character_coordinates();
                            }
                        } else {
                            view_paint.update(cx, |this, _| {
                                this.ime_cursor_bounds = None;
                            });
                        }

                        // 2. 绘制单元格背景色 & 鼠标框选高亮
                        let max_cols = snap.cols.max(1);
                        let vp_top_abs = snap.evicted_lines as isize
                            + snap.history_size as isize
                            - snap.display_offset as isize;
                        for (row_idx, row) in snap.lines.iter().enumerate() {
                            let row_y = origin_y + px(row_idx as f32 * line_h);
                            for span in &row.spans {
                                if let Some(bg_hex) = span.bg {
                                    let bg_bounds = Bounds::new(
                                        point(origin_x + px(span.start_col as f32 * cell_w), row_y),
                                        size(px(span.col_len as f32 * cell_w), px(line_h)),
                                    );
                                    window.paint_quad(fill(bg_bounds, rgb(bg_hex)));
                                }
                            }

                            let abs_row = vp_top_abs + row_idx as isize;
                            if let Some(((r0, c0), (r1, c1))) = selection
                                && abs_row >= r0
                                && abs_row <= r1
                            {
                                let sc = if abs_row == r0 { c0 } else { 0 };
                                let ec = if abs_row == r1 {
                                    c1.min(max_cols - 1)
                                } else {
                                    max_cols - 1
                                };
                                if ec >= sc {
                                    let sel_bounds = Bounds::new(
                                        point(origin_x + px(sc as f32 * cell_w), row_y),
                                        size(px((ec - sc + 1) as f32 * cell_w), px(line_h)),
                                    );
                                    window.paint_quad(fill(sel_bounds, term_pal.selection_bg));
                                }
                            }

                            for m in &prepaint.search_matches {
                                if m.abs_line != abs_row {
                                    continue;
                                }
                                let sc = m.start_col.min(max_cols);
                                let ec = m.end_col.min(max_cols);
                                if ec > sc {
                                    let is_current = prepaint.search_current_match == Some(*m);
                                    let bg = if is_current {
                                        term_pal.search_current_bg
                                    } else {
                                        term_pal.search_match_bg
                                    };
                                    let match_bounds = Bounds::new(
                                        point(origin_x + px(sc as f32 * cell_w), row_y),
                                        size(px((ec - sc) as f32 * cell_w), px(line_h)),
                                    );
                                    window.paint_quad(fill(match_bounds, bg));
                                }
                            }
                        }

                        // 3. 绘制文本与下划线
                        let default_fg: Hsla = term_pal.fg_primary;
                        let line_height_px = px(line_h);
                        for (row_idx, row) in snap.lines.iter().enumerate() {
                            let row_y = origin_y + px(row_idx as f32 * line_h);
                            for span in &row.spans {
                                if span.text.bytes().all(|b| b == b' ')
                                    && !span.underline
                                    && !span.strikethrough
                                {
                                    continue;
                                }
                                let mut fg_color: Hsla =
                                    span.fg.map(|hex| rgb(hex).into()).unwrap_or(default_fg);
                                if span.hidden {
                                    fg_color = fg_color.opacity(0.0);
                                } else if span.dim {
                                    fg_color = fg_color.opacity(0.45);
                                }
                                let mut span_font = if span.bold {
                                    prepaint.base_font.clone().bold()
                                } else {
                                    prepaint.base_font.clone()
                                };
                                if span.italic {
                                    span_font = span_font.italic();
                                }
                                let underline = (!span.hidden && span.underline).then(|| UnderlineStyle {
                                    thickness: px(1.0),
                                    color: Some(fg_color),
                                    wavy: false,
                                });
                                let strikethrough =
                                    (!span.hidden && span.strikethrough).then(|| StrikethroughStyle {
                                        thickness: px(1.0),
                                        color: Some(fg_color),
                                    });
                                let run = TextRun {
                                    len: span.text.len(),
                                    font: span_font,
                                    color: fg_color,
                                    background_color: None,
                                    underline,
                                    strikethrough,
                                };
                                let shaped = window.text_system().shape_line(
                                    SharedString::from(span.text.clone()),
                                    prepaint.font_size,
                                    &[run],
                                    None,
                                );
                                let pos =
                                    point(origin_x + px(span.start_col as f32 * cell_w), row_y);
                                let _ = shaped.paint(
                                    pos,
                                    line_height_px,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }

                        // 3.5 绘制终端内可点击路径悬停高亮与下划线
                        if let Some(link) = &hovered_link {
                            for (row_idx, col_range) in &link.segments {
                                if *row_idx >= snap.lines.len() || col_range.is_empty() {
                                    continue;
                                }
                                let row_y = origin_y + px(*row_idx as f32 * line_h);
                                let seg_x = origin_x + px(col_range.start as f32 * cell_w);
                                let seg_w = px(col_range.len() as f32 * cell_w);
                                let hi_bounds =
                                    Bounds::new(point(seg_x, row_y), size(seg_w, px(line_h)));
                                window.paint_quad(fill(hi_bounds, link_color.opacity(0.12)));
                                let ul_bounds = Bounds::new(
                                    point(seg_x, row_y + px(line_h - 2.0)),
                                    size(seg_w, px(1.5)),
                                );
                                window.paint_quad(fill(ul_bounds, link_color));
                            }
                        }

                        // 4. 绘制原生终端光标或中文输入法内联预编辑文本
                        let cursor_x = origin_x + px(snap.cursor_col as f32 * cell_w);
                        let cursor_y = origin_y + px(snap.cursor_row as f32 * line_h);
                        if let Some(preedit) = ime_preedit.as_deref()
                            && !preedit.is_empty()
                        {
                            let run = TextRun {
                                len: preedit.len(),
                                font: prepaint.base_font.clone(),
                                color: term_pal.fg_primary,
                                background_color: None,
                                underline: Some(UnderlineStyle {
                                    thickness: px(1.5),
                                    color: Some(primary_color),
                                    wavy: false,
                                }),
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                SharedString::from(preedit.to_string()),
                                prepaint.font_size,
                                &[run],
                                None,
                            );
                            let preedit_w = f32::from(shaped.width()).max(cell_w);
                            let preedit_bg = Bounds::new(
                                point(cursor_x, cursor_y),
                                size(px(preedit_w + 4.0), px(line_h)),
                            );
                            window.paint_quad(fill(preedit_bg, term_pal.pane_header_bg));
                            let _ = shaped.paint(
                                point(cursor_x + px(2.0), cursor_y),
                                line_height_px,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        } else if snap.display_offset == 0
                            && snap.cursor_shape != TerminalCursorShape::Hidden
                        {
                            let cell_bounds = Bounds::new(
                                point(cursor_x, cursor_y),
                                size(px(cell_w), px(line_h)),
                            );
                            if focused {
                                match snap.cursor_shape {
                                    TerminalCursorShape::Block => {
                                        window.paint_quad(fill(
                                            cell_bounds,
                                            primary_color.opacity(0.45),
                                        ));
                                    }
                                    TerminalCursorShape::Beam => {
                                        let beam = Bounds::new(
                                            point(cursor_x, cursor_y + px(1.0)),
                                            size(px(2.0), px(line_h - 2.0)),
                                        );
                                        window.paint_quad(fill(beam, primary_color));
                                    }
                                    TerminalCursorShape::Underline => {
                                        let under = Bounds::new(
                                            point(cursor_x, cursor_y + px(line_h - 2.0)),
                                            size(px(cell_w), px(2.0)),
                                        );
                                        window.paint_quad(fill(under, primary_color));
                                    }
                                    TerminalCursorShape::Hidden => {}
                                }
                            } else {
                                window.paint_quad(outline(
                                    cell_bounds,
                                    term_pal.fg_muted,
                                    BorderStyle::Solid,
                                ));
                            }
                        }

                    },
                )
                .size_full(),
            )
            .when_some(scrollbar_metrics, |root, sb| {
                root.child(
                    div()
                        .id("terminal-scrollbar-track")
                        .absolute()
                        .right(px(2.0))
                        .top(px(pad_y_render))
                        .bottom(px(pad_y_render))
                        .w(px(SCROLLBAR_GUTTER_W))
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .bg(term_pal.scrollbar_track_bg)
                        .cursor_default()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                let snap = this.term.snapshot_arc();
                                let Some(sb) = this.scrollbar_metrics(&snap) else {
                                    return;
                                };
                                let y_in_track = f32::from(ev.position.y) - sb.track_top_y;
                                if y_in_track >= sb.thumb_top
                                    && y_in_track <= sb.thumb_top + sb.thumb_h
                                {
                                    this.scrollbar_drag_grab_offset = y_in_track - sb.thumb_top;
                                } else {
                                    let desired_thumb_top = (y_in_track - sb.thumb_h * 0.5)
                                        .clamp(0.0, sb.max_thumb_top);
                                    this.scrollbar_drag_grab_offset =
                                        (y_in_track - desired_thumb_top).clamp(0.0, sb.thumb_h);
                                    if sb.max_thumb_top > 0.0 {
                                        let ratio = 1.0
                                            - (desired_thumb_top / sb.max_thumb_top)
                                                .clamp(0.0, 1.0);
                                        let target =
                                            (ratio * snap.history_size as f32).round() as usize;
                                        this.term.scroll_to_display_offset(target);
                                    }
                                }
                                this.is_dragging_scrollbar = true;
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .id("terminal-scrollbar-thumb")
                                .absolute()
                                .left_0()
                                .right_0()
                                .top(px(sb.thumb_top))
                                .h(px(sb.thumb_h))
                                .rounded(px(ui_tokens::RADIUS_SM))
                                .bg(if is_dragging_scrollbar {
                                    term_pal.scrollbar_thumb_hover_bg
                                } else {
                                    term_pal.scrollbar_thumb_bg
                                })
                                .hover(|s| s.bg(term_pal.scrollbar_thumb_hover_bg)),
                        ),
                )
            })
            .when(display_offset > 0, |root| {
                root.child(
                    div()
                        .id("terminal-scrollback-bottom-btn")
                        .absolute()
                        .top(px(if search_open { 48.0 } else { 8.0 }))
                        .right(px(SCROLLBAR_GUTTER_W + 10.0))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(ui_tokens::RADIUS_SM))
                        .bg(term_pal.scrollback_badge_bg)
                        .text_color(term_pal.scrollback_badge_fg)
                        .text_xs()
                        .cursor_pointer()
                        .hover(|s| s.bg(term_pal.btn_hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down(MouseButton::Right, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.term.scroll_to_bottom();
                            cx.notify();
                        }))
                        .child(format!("↑ 历史 +{} 行 · 回到底部 ↓", display_offset)),
                )
            })
            .when(search_open, |root| {
                root.child(self.render_search_bar(&theme, term_pal, cx))
            })
            .when_some(context_menu_pos, |root, menu_pos| {
                root.child(self.render_context_menu(
                    menu_pos,
                    has_selection,
                    display_offset,
                    &tokens,
                    cx,
                ))
            })
    }
}

fn clamp_terminal_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        TERMINAL_FONT_SIZE
    } else {
        size.clamp(TERMINAL_FONT_SIZE_MIN, TERMINAL_FONT_SIZE_MAX)
    }
}

fn compute_terminal_line_height(font_size: f32) -> f32 {
    let clamped = clamp_terminal_font_size(font_size);
    (clamped * (TERMINAL_LINE_HEIGHT / TERMINAL_FONT_SIZE))
        .round()
        .max(clamped + 4.0)
}

#[cfg(any(not(target_os = "macos"), test))]
fn should_passthrough_non_macos_ctrl_shortcut(ks: &Keystroke) -> bool {
    if !ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
        return false;
    }
    if ks.modifiers.shift && ks.key.eq_ignore_ascii_case("f") {
        return true;
    }
    matches!(ks.key.as_str(), "=" | "+" | "-" | "0")
}

fn clamp_context_menu_pos(
    ev_pos: Point<Pixels>,
    bounds: Option<Bounds<Pixels>>,
) -> Point<Pixels> {
    let Some(bounds) = bounds else {
        return point(px(8.0), px(8.0));
    };
    let rel_x = f32::from(ev_pos.x) - f32::from(bounds.origin.x);
    let rel_y = f32::from(ev_pos.y) - f32::from(bounds.origin.y);
    let max_x = (f32::from(bounds.size.width) - CONTEXT_MENU_W - 6.0).max(4.0);
    let max_y = (f32::from(bounds.size.height) - CONTEXT_MENU_H - 6.0).max(4.0);
    point(px(rel_x.clamp(4.0, max_x)), px(rel_y.clamp(4.0, max_y)))
}

fn normalize_selection_coords(
    anchor: Option<(isize, usize)>,
    head: Option<(isize, usize)>,
    selection_active: bool,
) -> Option<((isize, usize), (isize, usize))> {
    let a = anchor?;
    let b = head?;
    if a == b && !selection_active {
        return None;
    }
    if a <= b { Some((a, b)) } else { Some((b, a)) }
}

fn compute_auto_scroll_delta(
    y: f32,
    top: f32,
    bottom: f32,
    pad_y: f32,
    line_h: f32,
    drag_start_y: Option<f32>,
) -> i32 {
    let line_h = line_h.max(1.0);
    if y <= top + pad_y {
        (((top + pad_y - y) / line_h).ceil() as i32).clamp(1, 8)
    } else if y >= bottom - pad_y {
        -((((y - (bottom - pad_y)) / line_h).ceil() as i32).clamp(1, 8))
    } else if y < top + pad_y + INNER_EDGE_BAND_PX
        && drag_start_y.is_some_and(|sy| y < sy - line_h * 0.5)
    {
        1
    } else if y > bottom - pad_y - INNER_EDGE_BAND_PX
        && drag_start_y.is_some_and(|sy| y > sy + line_h * 0.5)
    {
        -1
    } else {
        0
    }
}

fn is_link_modifier_active_for_os(is_macos: bool, modifiers: &Modifiers) -> bool {
    if is_macos {
        modifiers.platform && !modifiers.control && !modifiers.alt
    } else {
        modifiers.control && !modifiers.alt && !modifiers.platform
    }
}

fn is_link_modifier_active(modifiers: &Modifiers) -> bool {
    is_link_modifier_active_for_os(cfg!(target_os = "macos"), modifiers)
}

fn is_table_sep(ch: char) -> bool {
    matches!(ch, '│' | '┃' | '|' | '║')
}

fn is_url_token_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !is_table_sep(ch)
        && !matches!(
            ch,
            '<' | '>'
                | '"'
                | '`'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '、'
                | '。'
                | '，'
                | '；'
                | '：'
        )
}

fn is_token_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !is_table_sep(ch)
        && !matches!(
            ch,
            '(' | ')'
                | '['
                | ']'
                | '<'
                | '>'
                | '"'
                | '\''
                | '`'
                | ','
                | ';'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '、'
                | '。'
                | '，'
                | '；'
                | '：'
        )
}

fn chars_match_ascii(chars: &[char], pat: &[u8]) -> bool {
    chars.len() >= pat.len()
        && chars[..pat.len()]
            .iter()
            .zip(pat.iter())
            .all(|(&c, &b)| c == b as char)
}

fn find_http_scheme_start(chars: &[char]) -> Option<usize> {
    (0..chars.len()).find(|&i| {
        chars_match_ascii(&chars[i..], b"https://")
            || chars_match_ascii(&chars[i..], b"http://")
    })
}

fn has_valid_http_host(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if host_port.starts_with('[') {
        host_port.find(']').is_some_and(|idx| idx > 1)
    } else {
        let host = host_port.split(':').next().unwrap_or("");
        !host.is_empty() && host.chars().any(|c| c.is_ascii_alphanumeric())
    }
}

fn extract_url_at(chars: &[char], hit_idx: usize) -> Option<(String, usize, usize)> {
    if hit_idx >= chars.len() || !is_url_token_char(chars[hit_idx]) {
        return None;
    }
    let mut s = hit_idx;
    while s > 0 && is_url_token_char(chars[s - 1]) {
        s -= 1;
    }
    let mut e = hit_idx + 1;
    while e < chars.len() && is_url_token_char(chars[e]) {
        e += 1;
    }

    while s < e && matches!(chars[s], '(' | '[' | '<' | '"' | '\'' | '`') {
        s += 1;
    }
    if !chars_match_ascii(&chars[s..e], b"https://")
        && !chars_match_ascii(&chars[s..e], b"http://")
        && let Some(rel) = find_http_scheme_start(&chars[s..e])
    {
        let scheme_start = s + rel;
        if hit_idx >= scheme_start {
            s = scheme_start;
        }
    }

    while e > s {
        let last = chars[e - 1];
        if matches!(
            last,
            '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'' | '`' | '>'
        ) {
            e -= 1;
            continue;
        }
        if last == ')' {
            let open = chars[s..e].iter().filter(|&&c| c == '(').count();
            let close = chars[s..e].iter().filter(|&&c| c == ')').count();
            if close > open {
                e -= 1;
                continue;
            }
        }
        if last == ']' {
            let open = chars[s..e].iter().filter(|&&c| c == '[').count();
            let close = chars[s..e].iter().filter(|&&c| c == ']').count();
            if close > open {
                e -= 1;
                continue;
            }
        }
        break;
    }

    if hit_idx < s || hit_idx >= e || s >= e {
        return None;
    }
    let url: String = chars[s..e].iter().collect();
    if !has_valid_http_host(&url) {
        return None;
    }
    Some((url, s, e))
}

fn extract_path_token_at(chars: &[char], hit_idx: usize) -> Option<(String, usize, usize)> {
    if hit_idx >= chars.len() || !is_token_char(chars[hit_idx]) {
        return None;
    }
    let mut s = hit_idx;
    while s > 0 && is_token_char(chars[s - 1]) {
        s -= 1;
    }
    let mut e = hit_idx + 1;
    while e < chars.len() && is_token_char(chars[e]) {
        e += 1;
    }
    while e > s && matches!(chars[e - 1], '.' | ':' | '?' | '!') {
        e -= 1;
    }
    if hit_idx < s || hit_idx >= e || s >= e {
        return None;
    }
    let token: String = chars[s..e].iter().collect();
    if token.starts_with("http://") || token.starts_with("https://") {
        return None;
    }
    Some((token, s, e))
}

fn build_link_segments(slice: &[(usize, usize)]) -> Vec<(usize, Range<usize>)> {
    let mut segments: Vec<(usize, Range<usize>)> = Vec::new();
    for &(r, c) in slice {
        if let Some(last) = segments.last_mut()
            && last.0 == r
            && c >= last.1.end
            && c <= last.1.end + 1
        {
            last.1.end = c + 1;
        } else {
            segments.push((r, c..(c + 1)));
        }
    }
    segments
}

fn utf16_slice(s: &str, range_utf16: Range<usize>) -> (String, Range<usize>) {
    let total_u16: usize = s.chars().map(char::len_utf16).sum();
    let req_start = range_utf16.start.min(total_u16);
    let req_end = range_utf16.end.clamp(req_start, total_u16);
    if req_start == req_end {
        return (String::new(), req_start..req_start);
    }
    let mut u16_pos = 0usize;
    let mut byte_start = s.len();
    let mut byte_end = s.len();
    let mut actual_start = req_start;
    let mut actual_end = req_end;
    let mut found_start = false;
    for (idx, ch) in s.char_indices() {
        let len16 = ch.len_utf16();
        if !found_start && u16_pos + len16 > req_start {
            byte_start = idx;
            actual_start = u16_pos;
            found_start = true;
        }
        u16_pos += len16;
        if found_start && u16_pos >= req_end {
            byte_end = idx + ch.len_utf8();
            actual_end = u16_pos;
            break;
        }
    }
    if !found_start || byte_start >= byte_end {
        (String::new(), actual_start..actual_start)
    } else {
        (
            s[byte_start..byte_end].to_string(),
            actual_start..actual_end,
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DetectedLinkCandidate {
    Url {
        url: String,
        segments: Vec<(usize, Range<usize>)>,
    },
    Path {
        raw_path: String,
        line: Option<u32>,
        col: Option<u32>,
        segments: Vec<(usize, Range<usize>)>,
    },
}

fn can_join_adjacent_link_rows(
    prev_e: usize,
    prev_r_end: usize,
    prev_txt: &str,
    next_s: usize,
    next_txt: &str,
    col_min: usize,
    is_non_table: bool,
) -> bool {
    if next_txt.starts_with("http://") || next_txt.starts_with("https://") {
        return false;
    }
    let wrap_ok = if is_non_table {
        prev_e + 2 >= prev_r_end && next_s == 0
    } else {
        prev_e + 3 >= prev_r_end && next_s <= col_min + 2
    };
    if !wrap_ok {
        return false;
    }
    match (prev_txt.chars().last(), next_txt.chars().next()) {
        (Some(a), Some(b)) => is_url_token_char(a) && is_url_token_char(b),
        _ => false,
    }
}

fn detect_link_candidate_in_snapshot(
    row: usize,
    col: usize,
    snap: &TerminalSnapshot,
) -> Option<DetectedLinkCandidate> {
    if row >= snap.lines.len() {
        return None;
    }
    let target_cells = &snap.lines[row].cells;
    if target_cells.is_empty() || col >= target_cells.len() {
        return None;
    }

    let is_table_sep = |ch: char| matches!(ch, '│' | '┃' | '|' | '║');
    let (clicked_ch, clicked_w) = target_cells[col];
    if (clicked_ch == ' ' && clicked_w > 0) || is_table_sep(clicked_ch) {
        return None;
    }

    // 若该行存在表格竖线分隔符，限定列边界 [col_min, col_max)，防止把邻列文本拼进来
    let initial_col_max = snap.cols.max(target_cells.len());
    let mut col_min = 0usize;
    let mut col_max = initial_col_max;
    for c in (0..col).rev() {
        if c < target_cells.len() && is_table_sep(target_cells[c].0) {
            col_min = c + 1;
            break;
        }
    }
    for c in (col + 1)..target_cells.len() {
        if is_table_sep(target_cells[c].0) {
            col_max = c;
            break;
        }
    }
    let is_non_table = col_min == 0 && col_max == initial_col_max;

    let slice_row = |r: usize| -> Option<(usize, usize, usize, String, Vec<(usize, usize)>)> {
        let line = snap.lines.get(r)?;
        if line.cells.is_empty() || col_min >= line.cells.len() {
            return None;
        }
        let r_end = col_max.min(line.cells.len());
        // 找到该区间内去掉首尾空格的有效列范围
        let mut first_non_space = None;
        let mut last_non_space = None;
        for c in col_min..r_end {
            let (ch, w) = line.cells[c];
            if w > 0 && ch != ' ' && !is_table_sep(ch) {
                if first_non_space.is_none() {
                    first_non_space = Some(c);
                }
                last_non_space = Some(c);
            }
        }
        let (s, e) = (first_non_space?, last_non_space?);
        let mut text = String::new();
        let mut coords = Vec::new();
        for c in s..=e {
            let (ch, w) = line.cells[c];
            if w > 0 {
                text.push(ch);
                coords.push((r, c));
            }
        }
        Some((s, e, r_end, text, coords))
    };

    let (cur_s, cur_e, cur_r_end, cur_txt, cur_coords) = slice_row(row)?;
    let mut collected_rows: Vec<(usize, usize, usize, usize, String, Vec<(usize, usize)>)> =
        Vec::new();
    collected_rows.push((row, cur_s, cur_e, cur_r_end, cur_txt, cur_coords));

    let mut prev_r = row;
    for _ in 0..6 {
        if prev_r == 0 {
            break;
        }
        let up_r = prev_r - 1;
        let Some((up_s, up_e, up_r_end, up_txt, up_coords)) = slice_row(up_r) else {
            break;
        };
        if col_min > 0
            && !snap.lines[up_r]
                .cells
                .get(col_min - 1)
                .is_some_and(|(ch, _)| is_table_sep(*ch))
        {
            break;
        }
        let joined = {
            let (_, cur_s, _, _, cur_txt, _) = collected_rows.first()?;
            can_join_adjacent_link_rows(
                up_e,
                up_r_end,
                &up_txt,
                *cur_s,
                cur_txt,
                col_min,
                is_non_table,
            )
        };
        if !joined {
            break;
        }
        collected_rows.insert(0, (up_r, up_s, up_e, up_r_end, up_txt, up_coords));
        prev_r = up_r;
    }

    let mut next_r = row;
    for _ in 0..6 {
        let dn_r = next_r + 1;
        if dn_r >= snap.lines.len() {
            break;
        }
        let Some((dn_s, dn_e, dn_r_end, dn_txt, dn_coords)) = slice_row(dn_r) else {
            break;
        };
        if col_min > 0
            && !snap.lines[dn_r]
                .cells
                .get(col_min - 1)
                .is_some_and(|(ch, _)| is_table_sep(*ch))
        {
            break;
        }
        let joined = {
            let (_, _, cur_e, cur_r_end, cur_txt, _) = collected_rows.last()?;
            can_join_adjacent_link_rows(
                *cur_e,
                *cur_r_end,
                cur_txt,
                dn_s,
                &dn_txt,
                col_min,
                is_non_table,
            )
        };
        if !joined {
            break;
        }
        collected_rows.push((dn_r, dn_s, dn_e, dn_r_end, dn_txt, dn_coords));
        next_r = dn_r;
    }

    // 展平逻辑字符流，同时建立 char -> (row, col) 坐标数组
    let mut chars: Vec<char> = Vec::new();
    let mut coords: Vec<(usize, usize)> = Vec::new();
    let mut hit_idx: Option<usize> = None;
    for (_, _, _, _, txt, row_coords) in collected_rows {
        for (ch, (r, c)) in txt.chars().zip(row_coords.into_iter()) {
            if r == row && c == col {
                hit_idx = Some(chars.len());
            }
            chars.push(ch);
            coords.push((r, c));
        }
    }
    let hit_idx = hit_idx?;

    // 阶段 1：优先提取 HTTP/HTTPS URL
    if let Some((url, s, e)) = extract_url_at(&chars, hit_idx) {
        let segments = build_link_segments(&coords[s..e]);
        if segments.is_empty() {
            return None;
        }
        return Some(DetectedLinkCandidate::Url { url, segments });
    }

    // 阶段 2：回退严格路径 token 提取
    let (trimmed, s, e) = extract_path_token_at(&chars, hit_idx)?;
    let (raw_path, line, col_num) = split_path_and_location(&trimmed);
    if !raw_path.contains('/') && !raw_path.contains('\\') {
        return None;
    }
    let segments = build_link_segments(&coords[s..e]);
    if segments.is_empty() {
        return None;
    }
    Some(DetectedLinkCandidate::Path {
        raw_path: raw_path.to_string(),
        line,
        col: col_num,
        segments,
    })
}

fn split_path_and_location(raw: &str) -> (&str, Option<u32>, Option<u32>) {
    // 处理 path#L123 或 path#L123C4
    if let Some((p, frag)) = raw.split_once("#L") {
        let mut parts = frag.split(['C', ':']);
        let ln = parts.next().and_then(|s| s.parse::<u32>().ok());
        let col = parts.next().and_then(|s| s.parse::<u32>().ok());
        if ln.is_some() {
            return (p, ln, col);
        }
    }
    // 处理 path:line:col 或 path:line（Windows 盘符前缀 C:\... 不误切分第一个冒号）
    let min_colon = if raw.as_bytes().get(1) == Some(&b':') {
        2
    } else {
        0
    };
    if let Some(last_colon) = raw[min_colon..].rfind(':').map(|i| min_colon + i) {
        let tail = &raw[(last_colon + 1)..];
        if let Ok(num1) = tail.parse::<u32>() {
            let head = &raw[..last_colon];
            if let Some(prev_colon) = head[min_colon..].rfind(':').map(|i| min_colon + i)
                && let Ok(ln) = head[(prev_colon + 1)..].parse::<u32>()
            {
                return (&head[..prev_colon], Some(ln), Some(num1));
            }
            return (head, Some(num1), None);
        }
    }
    (raw, None, None)
}

fn resolve_terminal_path(raw: &str, search_roots: &[PathBuf]) -> Option<PathBuf> {
    let normalized = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        PathBuf::from(home).join(rest)
    } else if raw == "~" {
        return None;
    } else {
        PathBuf::from(raw)
    };

    if normalized.is_absolute() {
        return normalized.is_file().then_some(normalized);
    }

    for root in search_roots {
        let candidate = root.join(&normalized);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn format_paths_for_terminal(paths: &[PathBuf]) -> String {
    let mut parts = Vec::with_capacity(paths.len());
    for p in paths {
        let s = p.to_string_lossy();
        if s.is_empty() {
            continue;
        }
        let needs_quote = s.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '('
                        | ')'
                        | '&'
                        | ';'
                        | '|'
                        | '$'
                        | '`'
                        | '<'
                        | '>'
                        | '*'
                        | '?'
                        | '['
                        | ']'
                )
                || (!cfg!(target_os = "windows") && c == '\\')
        });
        if !needs_quote {
            parts.push(s.into_owned());
        } else if cfg!(target_os = "windows") {
            parts.push(format!("\"{s}\""));
        } else {
            let escaped = s.replace('\'', "'\\''");
            parts.push(format!("'{escaped}'"));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{} ", parts.join(" "))
    }
}

pub(crate) fn save_clipboard_image_to_disk(img: &Image) -> Option<PathBuf> {
    let dir = arbiter_home().join("clipboard");
    fs::create_dir_all(&dir).ok()?;
    cleanup_old_clipboard_files(&dir);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let raw_path = dir.join(format!(
        "paste-{ts}-{:08x}.{}",
        img.id as u32,
        img.format.extension()
    ));
    fs::write(&raw_path, &img.bytes).ok()?;

    if cfg!(target_os = "macos")
        && matches!(
            img.format,
            ImageFormat::Tiff | ImageFormat::Bmp | ImageFormat::Ico | ImageFormat::Pnm
        )
    {
        let png_path = dir.join(format!("paste-{ts}-{:08x}.png", img.id as u32));
        if let Ok(out) = Command::new("/usr/bin/sips")
            .args(["-s", "format", "png"])
            .arg(&raw_path)
            .arg("--out")
            .arg(&png_path)
            .output()
            && out.status.success()
            && png_path.is_file()
        {
            let _ = fs::remove_file(&raw_path);
            return Some(png_path);
        }
    }

    Some(raw_path)
}

fn cleanup_old_clipboard_files(dir: &Path) {
    let max_age = Duration::from_secs(7 * 86_400);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.starts_with("paste-") {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && let Ok(age) = now.duration_since(modified)
            && age > max_age
        {
            let _ = fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn auto_scroll_prevents_accidental_scroll_on_horizontal_first_last_line_drag() {
        let top = 100.0;
        let bottom = 500.0;
        let pad_y = 10.0;
        let line_h = 19.0;

        // 首行水平拖拽（进入内侧 8px 带，但 y 与 drag_start_y 相同）
        assert_eq!(
            compute_auto_scroll_delta(112.0, top, bottom, pad_y, line_h, Some(112.0)),
            0
        );
        // 末行水平拖拽（进入底部内侧 8px 带，但 y 与 drag_start_y 相同）
        assert_eq!(
            compute_auto_scroll_delta(488.0, top, bottom, pad_y, line_h, Some(488.0)),
            0
        );
        // 拖出上外侧 padding 带 / 越界
        assert_eq!(
            compute_auto_scroll_delta(110.0, top, bottom, pad_y, line_h, Some(112.0)),
            1
        );
        assert_eq!(
            compute_auto_scroll_delta(110.0 - 2.5 * line_h, top, bottom, pad_y, line_h, Some(150.0)),
            3
        );
        assert_eq!(
            compute_auto_scroll_delta(-100.0, top, bottom, pad_y, line_h, Some(150.0)),
            8
        );
        // 拖出下外侧 padding 带 / 越界
        assert_eq!(
            compute_auto_scroll_delta(490.0, top, bottom, pad_y, line_h, Some(488.0)),
            -1
        );
        assert_eq!(
            compute_auto_scroll_delta(490.0 + 2.5 * line_h, top, bottom, pad_y, line_h, Some(400.0)),
            -3
        );
        assert_eq!(
            compute_auto_scroll_delta(800.0, top, bottom, pad_y, line_h, Some(400.0)),
            -8
        );
        // 垂直推进进入顶部/底部内侧 8px 带
        assert_eq!(
            compute_auto_scroll_delta(114.0, top, bottom, pad_y, line_h, Some(130.0)),
            1
        );
        assert_eq!(
            compute_auto_scroll_delta(486.0, top, bottom, pad_y, line_h, Some(470.0)),
            -1
        );
    }

    #[::core::prelude::v1::test]
    fn selection_active_distinguishes_single_cell_selection_from_click() {
        assert_eq!(
            normalize_selection_coords(Some((5, 3)), Some((5, 3)), false),
            None
        );
        assert_eq!(
            normalize_selection_coords(Some((5, 3)), Some((5, 3)), true),
            Some(((5, 3), (5, 3)))
        );
        assert_eq!(
            normalize_selection_coords(Some((8, 4)), Some((6, 2)), true),
            Some(((6, 2), (8, 4)))
        );
    }

    #[::core::prelude::v1::test]
    fn two_stage_url_and_path_extraction_has_zero_offset() {
        let wiki = "See https://en.wikipedia.org/wiki/Rust_(programming_language) today";
        let chars: Vec<char> = wiki.chars().collect();
        let hit = wiki.chars().position(|c| c == 'W').unwrap_or(10);
        let (url, s, e) = extract_url_at(&chars, hit).expect("wiki url should match");
        assert_eq!(
            url,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(chars[s..e].iter().collect::<String>(), url);

        let wrapped = "see (https://en.wikipedia.org/wiki/Rust_(programming_language)).";
        let wchars: Vec<char> = wrapped.chars().collect();
        let whit = wrapped.find("wiki").unwrap();
        let (wurl, ws, we) = extract_url_at(&wchars, whit).expect("wrapped wiki url");
        assert_eq!(
            wurl,
            "https://en.wikipedia.org/wiki/Rust_(programming_language)"
        );
        assert_eq!(wchars[ws..we].iter().collect::<String>(), wurl);

        let md = "link [docs](http://[::1]:8080/a,b;c). end";
        let mchars: Vec<char> = md.chars().collect();
        let mhit_url = md.find("8080").unwrap();
        let (murl, ms, me) = extract_url_at(&mchars, mhit_url).expect("markdown ipv6 url");
        assert_eq!(murl, "http://[::1]:8080/a,b;c");
        assert_eq!(mchars[ms..me].iter().collect::<String>(), murl);
        let mhit_label = md.find("docs").unwrap();
        assert_eq!(extract_url_at(&mchars, mhit_label), None);

        let p = "error at (src/main.rs:12) here";
        let pchars: Vec<char> = p.chars().collect();
        let phit = p.find("main").unwrap();
        assert_eq!(extract_url_at(&pchars, phit), None);
        let (ptok, ps, pe) = extract_path_token_at(&pchars, phit).expect("path token");
        assert_eq!(ptok, "src/main.rs:12");
        assert_eq!(pchars[ps..pe].iter().collect::<String>(), "src/main.rs:12");

        let coords: Vec<(usize, usize)> = (0..pchars.len()).map(|c| (3, c)).collect();
        assert_eq!(build_link_segments(&coords[ps..pe]), vec![(3, ps..pe)]);

        let js = "javascript:alert(1)";
        let jchars: Vec<char> = js.chars().collect();
        assert_eq!(extract_url_at(&jchars, 5), None);
    }

    #[::core::prelude::v1::test]
    fn link_modifier_active_respects_os_rules() {
        let mut mods = Modifiers::default();
        mods.platform = true;
        assert!(is_link_modifier_active_for_os(true, &mods));
        assert!(!is_link_modifier_active_for_os(false, &mods));

        mods.control = true;
        assert!(!is_link_modifier_active_for_os(true, &mods));
        assert!(!is_link_modifier_active_for_os(false, &mods));

        let mut linux_mods = Modifiers::default();
        linux_mods.control = true;
        assert!(is_link_modifier_active_for_os(false, &linux_mods));
        assert!(!is_link_modifier_active_for_os(true, &linux_mods));

        linux_mods.alt = true;
        assert!(!is_link_modifier_active_for_os(false, &linux_mods));
    }

    #[::core::prelude::v1::test]
    fn non_macos_ctrl_shortcut_passthrough_rules() {
        let make_ks = |key: &str, ctrl: bool, shift: bool, alt: bool, platform: bool| Keystroke {
            modifiers: Modifiers {
                control: ctrl,
                shift,
                alt,
                platform,
                function: false,
            },
            key: key.to_string(),
            key_char: None,
        };

        assert!(should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "f", true, true, false, false
        )));
        assert!(should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "=", true, false, false, false
        )));
        assert!(should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "+", true, true, false, false
        )));
        assert!(should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "-", true, false, false, false
        )));
        assert!(should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "0", true, false, false, false
        )));

        assert!(!should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "/", true, false, false, false
        )));
        assert!(!should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "c", true, false, false, false
        )));
        assert!(!should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "f", true, false, false, false
        )));
        assert!(!should_passthrough_non_macos_ctrl_shortcut(&make_ks(
            "=", true, false, true, false
        )));
    }

    #[::core::prelude::v1::test]
    fn terminal_font_size_clamp_and_line_height() {
        assert_eq!(clamp_terminal_font_size(f32::NAN), 13.0);
        assert_eq!(clamp_terminal_font_size(f32::INFINITY), 13.0);
        assert_eq!(clamp_terminal_font_size(4.0), 9.0);
        assert_eq!(clamp_terminal_font_size(40.0), 28.0);
        assert_eq!(clamp_terminal_font_size(16.0), 16.0);

        assert_eq!(compute_terminal_line_height(13.0), 19.0);
        assert_eq!(compute_terminal_line_height(9.0), 13.0);
        assert_eq!(compute_terminal_line_height(28.0), 41.0);
        assert_eq!(compute_terminal_line_height(f32::NAN), 19.0);
    }

    fn make_link_test_snapshot(cols: usize, row_texts: &[&str]) -> TerminalSnapshot {
        use arbiter_swarm::{AgentState, TerminalCursorShape, TerminalRow};

        let lines = row_texts
            .iter()
            .map(|text| {
                let mut cells: Vec<(char, u8)> = Vec::with_capacity(cols);
                for ch in text.chars() {
                    if cells.len() >= cols {
                        break;
                    }
                    cells.push((ch, 1));
                }
                while cells.len() < cols {
                    cells.push((' ', 1));
                }
                TerminalRow {
                    spans: Vec::new(),
                    cells,
                }
            })
            .collect();

        TerminalSnapshot {
            revision: 1,
            cols,
            rows: row_texts.len(),
            lines,
            cursor_col: 0,
            cursor_row: 0,
            cursor_shape: TerminalCursorShape::Block,
            display_offset: 0,
            history_size: 0,
            evicted_lines: 0,
            layout_epoch: 1,
            app_cursor: false,
            bracketed_paste: false,
            alt_screen: false,
            mouse_mode: false,
            sgr_mouse: false,
            alternate_scroll: false,
            state: AgentState::Idle,
            is_focused: true,
            waiting_user_cooldown: false,
        }
    }

    #[::core::prelude::v1::test]
    fn multiline_link_detection_respects_soft_wrap_boundaries() {
        // 1. 普通换行输出：行尾 URL 不得吞并下一行首个单词
        let snap1 = make_link_test_snapshot(80, &["Listening on http://localhost:3000", "Press Ctrl+C"]);
        let hit_col1 = "Listening on http://loc".len();
        assert_eq!(
            detect_link_candidate_in_snapshot(0, hit_col1, &snap1),
            Some(DetectedLinkCandidate::Url {
                url: "http://localhost:3000".to_string(),
                segments: vec![(0, 13..34)],
            })
        );

        // 2. 连续两行 URL（即使首行刚好到达右边缘）：下一行以 https:// 开头禁止向上拼接
        let snap2 = make_link_test_snapshot(13, &["https://a.com", "https://b.com"]);
        assert_eq!(
            detect_link_candidate_in_snapshot(0, 4, &snap2),
            Some(DetectedLinkCandidate::Url {
                url: "https://a.com".to_string(),
                segments: vec![(0, 0..13)],
            })
        );
        assert_eq!(
            detect_link_candidate_in_snapshot(1, 4, &snap2),
            Some(DetectedLinkCandidate::Url {
                url: "https://b.com".to_string(),
                segments: vec![(1, 0..13)],
            })
        );

        // 3. 普通换行连续文件路径：互相独立，不粘连成 src/main.rssrc/state.rs
        let snap3 = make_link_test_snapshot(80, &["src/main.rs:12", "src/state.rs:34"]);
        assert_eq!(
            detect_link_candidate_in_snapshot(0, 4, &snap3),
            Some(DetectedLinkCandidate::Path {
                raw_path: "src/main.rs".to_string(),
                line: Some(12),
                col: None,
                segments: vec![(0, 0..14)],
            })
        );
        assert_eq!(
            detect_link_candidate_in_snapshot(1, 4, &snap3),
            Some(DetectedLinkCandidate::Path {
                raw_path: "src/state.rs".to_string(),
                line: Some(34),
                col: None,
                segments: vec![(1, 0..15)],
            })
        );

        // 4. 真软换行（上一行到达右边缘，下一行从第 0 列继续）：正常跨行拼接完整 URL 与两行下划线
        let snap4 = make_link_test_snapshot(
            32,
            &["See https://example.com/very/lon", "g/path?a=1&b=2 done"],
        );
        let url4 = "https://example.com/very/long/path?a=1&b=2".to_string();
        assert_eq!(
            detect_link_candidate_in_snapshot(0, 10, &snap4),
            Some(DetectedLinkCandidate::Url {
                url: url4.clone(),
                segments: vec![(0, 4..32), (1, 0..14)],
            })
        );
        assert_eq!(
            detect_link_candidate_in_snapshot(1, 5, &snap4),
            Some(DetectedLinkCandidate::Url {
                url: url4,
                segments: vec![(0, 4..32), (1, 0..14)],
            })
        );

        // 5. 表格列模式真软换行折行（带 1 格左右内边距）正常跨列内行拼接
        let snap5 = make_link_test_snapshot(
            32,
            &[
                "│ https://example.com/alpha/be │",
                "│ ta/gamma                     │",
            ],
        );
        assert_eq!(
            detect_link_candidate_in_snapshot(0, 10, &snap5),
            Some(DetectedLinkCandidate::Url {
                url: "https://example.com/alpha/beta/gamma".to_string(),
                segments: vec![(0, 2..30), (1, 2..10)],
            })
        );
    }
}
