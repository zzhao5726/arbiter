use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arbiter_swarm::{ManagedTerminal, SwarmHub, TerminalCursorShape, TerminalSnapshot};
use arbiter_workspace::{WorkspaceId, arbiter_home};
use gpui_kit::component::ActiveTheme as _;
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
const TERMINAL_LINE_HEIGHT: f32 = 19.0;
const TERMINAL_PAD_X: f32 = 12.0;
const TERMINAL_PAD_Y: f32 = 10.0;

struct TerminalPrepaint {
    snap: Arc<TerminalSnapshot>,
    cell_w: f32,
    line_h: f32,
    pad_x: f32,
    pad_y: f32,
    base_font: Font,
    font_size: Pixels,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HoveredTermLink {
    path: PathBuf,
    line: Option<u32>,
    col: Option<u32>,
    segments: Vec<(usize, Range<usize>)>,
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
    is_selecting: bool,
    last_drag_pos: Option<Point<Pixels>>,
    auto_scroll_task: Option<Task<()>>,
    hovered_link: Option<HoveredTermLink>,
    last_hover_probe: Option<(usize, usize, u64)>,
    scroll_pixel_remainder: f32,
}

impl TerminalView {
    pub fn new(
        ws_id: WorkspaceId,
        term: Arc<ManagedTerminal>,
        hub: Arc<SwarmHub>,
        focus_handle: FocusHandle,
        app: WeakEntity<ArbiterApp>,
    ) -> Self {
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
            last_pty_size: (120, 36),
            cell_metrics: (7.8, TERMINAL_LINE_HEIGHT, TERMINAL_PAD_X, TERMINAL_PAD_Y),
            last_bounds: None,
            sel_anchor: None,
            sel_head: None,
            is_selecting: false,
            last_drag_pos: None,
            auto_scroll_task: None,
            hovered_link: None,
            last_hover_probe: None,
            scroll_pixel_remainder: 0.0,
        }
    }

    pub fn clear_selection(&mut self) {
        self.sel_anchor = None;
        self.sel_head = None;
        self.is_selecting = false;
        self.last_drag_pos = None;
        self.auto_scroll_task = None;
    }

    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    pub fn handle_window_mouse_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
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
            changed = true;
        }
        self.sync_auto_scroll(pos, cx);
        if changed {
            cx.notify();
        }
    }

    pub fn handle_window_mouse_up(&mut self, cx: &mut Context<Self>) {
        if !self.is_selecting {
            return;
        }
        self.is_selecting = false;
        self.last_drag_pos = None;
        self.auto_scroll_task = None;
        cx.notify();
    }

    fn normalized_selection(&self) -> Option<((isize, usize), (isize, usize))> {
        let a = self.sel_anchor?;
        let b = self.sel_head?;
        if a == b {
            return None;
        }
        if a <= b { Some((a, b)) } else { Some((b, a)) }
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
        let vp_top_abs = snap.history_size as isize - snap.display_offset as isize;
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
        let y = f32::from(pos.y);
        let line_h = self.cell_metrics.1.max(1.0);
        if y < top {
            (((top - y) / line_h).ceil() as i32).clamp(1, 8)
        } else if y > bottom {
            -((((y - bottom) / line_h).ceil() as i32).clamp(1, 8))
        } else {
            0
        }
    }

    fn sync_auto_scroll(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.is_selecting || self.auto_scroll_delta(pos) == 0 {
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
                    let before = view.term.snapshot_arc();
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
            self.sel_anchor = Some((0, 0));
            self.sel_head = Some((
                (snap.history_size + snap.rows).saturating_sub(1) as isize,
                snap.cols.saturating_sub(1),
            ));
            self.is_selecting = false;
            self.last_drag_pos = None;
            self.auto_scroll_task = None;
            cx.notify();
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
        let mut col_min = 0usize;
        let mut col_max = snap.cols.max(target_cells.len());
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

        let slice_row = |r: usize| -> Option<(usize, usize, String, Vec<(usize, usize)>)> {
            let line = snap.lines.get(r)?;
            if line.cells.is_empty() || col_min >= line.cells.len() {
                return None;
            }
            let r_end = col_max.min(line.cells.len());
            if col_min > 0
                && line
                    .cells
                    .get(col_min - 1)
                    .is_some_and(|(ch, _)| !is_table_sep(*ch))
            {
                // 非同一表格结构行时放宽或中止拼接
            }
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
            Some((s, e, text, coords))
        };

        let (_, _, _, _) = slice_row(row)?;
        let is_path_cont_char = |ch: char| {
            ch.is_ascii_alphanumeric()
                || matches!(ch, '_' | '-' | '.' | '/' | '~' | ':' | '#' | '@')
        };

        // 向上最多回溯 6 行、向下最多延伸 6 行，收集同一列连续折行文本
        let mut collected_rows: Vec<(usize, String, Vec<(usize, usize)>)> = Vec::new();
        let (_, _, cur_txt, cur_coords) = slice_row(row)?;
        collected_rows.push((row, cur_txt, cur_coords));

        let mut prev_r = row;
        for _ in 0..6 {
            if prev_r == 0 {
                break;
            }
            let up_r = prev_r - 1;
            let Some((_, _, up_txt, up_coords)) = slice_row(up_r) else {
                break;
            };
            // 若上一行是同表格行（当存在左侧竖线分隔符时验证其左侧仍为分隔符），否则允许自然软换行
            if col_min > 0
                && !snap.lines[up_r]
                    .cells
                    .get(col_min - 1)
                    .is_some_and(|(ch, _)| is_table_sep(*ch))
            {
                break;
            }
            let up_last = up_txt.chars().last();
            let cur_first = collected_rows
                .first()
                .and_then(|(_, t, _)| t.chars().next());
            let joined = match (up_last, cur_first) {
                (Some(a), Some(b)) => is_path_cont_char(a) && is_path_cont_char(b),
                _ => false,
            };
            if !joined {
                break;
            }
            collected_rows.insert(0, (up_r, up_txt, up_coords));
            prev_r = up_r;
        }

        let mut next_r = row;
        for _ in 0..6 {
            let dn_r = next_r + 1;
            if dn_r >= snap.lines.len() {
                break;
            }
            let Some((_, _, dn_txt, dn_coords)) = slice_row(dn_r) else {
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
            let cur_last = collected_rows.last().and_then(|(_, t, _)| t.chars().last());
            let dn_first = dn_txt.chars().next();
            let joined = match (cur_last, dn_first) {
                (Some(a), Some(b)) => is_path_cont_char(a) && is_path_cont_char(b),
                _ => false,
            };
            if !joined {
                break;
            }
            collected_rows.push((dn_r, dn_txt, dn_coords));
            next_r = dn_r;
        }

        // 展平逻辑字符流，同时建立 char -> (row, col) 坐标数组（相邻两行之间若尾部非'/'且下一行首字符非'/'或'.'等也仅按紧邻无空格拼接）
        let mut chars: Vec<char> = Vec::new();
        let mut coords: Vec<(usize, usize)> = Vec::new();
        let mut hit_idx: Option<usize> = None;
        for (_, txt, row_coords) in collected_rows {
            for (ch, (r, c)) in txt.chars().zip(row_coords.into_iter()) {
                if r == row && c == col {
                    hit_idx = Some(chars.len());
                }
                chars.push(ch);
                coords.push((r, c));
            }
        }
        let hit_idx = hit_idx?;

        let is_token_char = |ch: char| {
            !ch.is_whitespace()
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
                        | '│'
                        | '┃'
                        | '|'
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
        };
        if !is_token_char(chars[hit_idx]) {
            return None;
        }
        let mut start = hit_idx;
        while start > 0 && is_token_char(chars[start - 1]) {
            start -= 1;
        }
        let mut end = hit_idx + 1;
        while end < chars.len() && is_token_char(chars[end]) {
            end += 1;
        }

        // 剥离首尾常见包裹符及句末标点
        let raw_token: String = chars[start..end].iter().collect();
        let trimmed = raw_token.trim_end_matches(|c| matches!(c, '.' | ':' | '?' | '!'));
        if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return None;
        }

        let (raw_path, line, col_num) = split_path_and_location(trimmed);
        if !raw_path.contains('/') && !raw_path.contains('\\') {
            return None;
        }

        let search_roots = self
            .app
            .upgrade()
            .map(|ent| ent.read(cx).terminal_link_search_roots(&self.term.cwd))
            .unwrap_or_else(|| vec![self.term.cwd.clone()]);
        let resolved = resolve_terminal_path(raw_path, &search_roots)?;

        let trim_len = trimmed.chars().count();
        let mut segments: Vec<(usize, Range<usize>)> = Vec::new();
        for &(r, c) in coords[start..(start + trim_len).min(end)].iter() {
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
        if segments.is_empty() {
            return None;
        }

        Some(HoveredTermLink {
            path: resolved,
            line,
            col: col_num,
            segments,
        })
    }

    fn paste_from_clipboard(&mut self, cx: &mut Context<Self>) {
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

    fn send_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        let is_submit = bytes == b"\r" || bytes == b"\n";
        self.send_bytes_with_submit(bytes, is_submit, cx);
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

        // 复制快捷键始终由终端界面处理，避免无选区时误发中断。
        let is_copy = (ks.modifiers.platform && ks.key.eq_ignore_ascii_case("c"))
            || (ks.modifiers.control && ks.modifiers.shift && ks.key.eq_ignore_ascii_case("c"));
        if is_copy {
            if let Some(text) = self.selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.clear_selection();
                cx.notify();
            }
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

        // Cmd+K 清屏
        if ks.modifiers.platform && ks.key.eq_ignore_ascii_case("k") {
            self.send_bytes(b"\x0c", cx);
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
    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        true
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
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // 必须始终返回 Some，macOS NSTextInputClient 才能稳定开启候选词窗口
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view_entity = cx.entity();
        let focus_handle = self.focus_handle.clone();
        let focused = focus_handle.is_focused(window);
        let tokens = ui_tokens::UiTokens::from_theme(cx.theme());
        let term_pal = tokens.terminal;
        let primary_color: Hsla = term_pal.cursor_bg;
        let link_color: Hsla = tokens.info.fg;
        let ime_preedit = self.ime_preedit.clone();
        let selection = self.normalized_selection();
        let hovered_link = self.hovered_link.clone();
        let is_hovering_link = hovered_link.is_some();
        let term_prepaint = self.term.clone();
        let view_prepaint = view_entity.clone();
        let view_paint = view_entity.clone();
        let fh_paint = focus_handle.clone();
        let fh_mouse = focus_handle.clone();
        let fh_drop = focus_handle.clone();

        div()
            .id(SharedString::from(format!(
                "native-term-{}",
                self.agent_name
            )))
            .key_context(TERMINAL_KEY_CONTEXT)
            .track_focus(&focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(term_pal.canvas_bg)
            .when(is_hovering_link, |s| s.cursor_pointer())
            .when(!is_hovering_link, |s| s.cursor_text())
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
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
                    if let Some(text) = this.selected_text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        this.clear_selection();
                        cx.notify();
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
                    this.select_all(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    fh_mouse.focus(window, cx);
                    let snap = this.term.snapshot_arc();
                    if let Some(cell) = this.point_to_abs_cell(ev.position, &snap) {
                        this.sel_anchor = Some(cell);
                        this.sel_head = Some(cell);
                        this.is_selecting = true;
                        this.last_drag_pos = Some(ev.position);
                        this.auto_scroll_task = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.is_selecting {
                    if ev.dragging() {
                        this.handle_window_mouse_move(ev.position, cx);
                    } else {
                        this.handle_window_mouse_up(cx);
                    }
                } else {
                    match this.point_to_cell(ev.position) {
                        Some((r, c)) => {
                            let rev = this.term.revision();
                            if this.last_hover_probe != Some((r, c, rev)) {
                                this.last_hover_probe = Some((r, c, rev));
                                let snap = this.term.snapshot_arc();
                                let next = this.detect_link_at_cell(r, c, &snap, cx);
                                if this.hovered_link != next {
                                    this.hovered_link = next;
                                    cx.notify();
                                }
                            }
                        }
                        None => {
                            this.last_hover_probe = None;
                            if this.hovered_link.take().is_some() {
                                cx.notify();
                            }
                        }
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    if this.is_selecting {
                        let snap = this.term.snapshot_arc();
                        if let Some(cell) = this.point_to_abs_cell(ev.position, &snap) {
                            this.sel_head = Some(cell);
                        }
                        let is_click = this.sel_anchor == this.sel_head;
                        this.is_selecting = false;
                        this.last_drag_pos = None;
                        this.auto_scroll_task = None;
                        if is_click {
                            let link = this.hovered_link.clone().or_else(|| {
                                this.point_to_cell(ev.position)
                                    .and_then(|(r, c)| this.detect_link_at_cell(r, c, &snap, cx))
                            });
                            if let Some(link) = link
                                && let Some(app_ent) = this.app.upgrade()
                            {
                                this.clear_selection();
                                let path = link.path;
                                let line = link.line;
                                let col = link.col;
                                window.defer(cx, move |window, cx| {
                                    app_ent.update(cx, |app, cx| {
                                        app.open_terminal_file_link(path, line, col, window, cx);
                                    });
                                });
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
                let lines = match event.delta {
                    ScrollDelta::Lines(p) => p.y.round() as i32,
                    ScrollDelta::Pixels(p) => {
                        let dy = f32::from(p.y);
                        if event.touch_phase == TouchPhase::Started
                            || (dy != 0.0
                                && this.scroll_pixel_remainder != 0.0
                                && dy.signum() != this.scroll_pixel_remainder.signum())
                        {
                            this.scroll_pixel_remainder = 0.0;
                        }
                        this.scroll_pixel_remainder += dy;
                        let step = (this.scroll_pixel_remainder / TERMINAL_LINE_HEIGHT).trunc()
                            as i32;
                        this.scroll_pixel_remainder -= step as f32 * TERMINAL_LINE_HEIGHT;
                        step
                    }
                };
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
                    }
                }
                cx.notify();
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let base_font = font(TERMINAL_FONT_FAMILY);
                        let font_size = px(TERMINAL_FONT_SIZE);
                        let text_sys = window.text_system();
                        let font_id = text_sys.resolve_font(&base_font);
                        let cell_w =
                            f32::from(text_sys.layout_width(font_id, font_size, 'M')).max(6.0);
                        let line_h = TERMINAL_LINE_HEIGHT;
                        let pad_x = TERMINAL_PAD_X;
                        let pad_y = TERMINAL_PAD_Y;

                        let inner_w =
                            (f32::from(bounds.size.width) - pad_x * 2.0).max(cell_w * 20.0);
                        let inner_h =
                            (f32::from(bounds.size.height) - pad_y * 2.0).max(line_h * 6.0);
                        let target_cols = (inner_w / cell_w).floor().clamp(20.0, 400.0) as u16;
                        let target_rows = (inner_h / line_h).floor().clamp(6.0, 160.0) as u16;

                        let need_resize = view_prepaint.update(cx, |this, _| {
                            this.cell_metrics = (cell_w, line_h, pad_x, pad_y);
                            this.last_bounds = Some(bounds);
                            if this.last_pty_size != (target_cols, target_rows) {
                                this.last_pty_size = (target_cols, target_rows);
                                true
                            } else {
                                false
                            }
                        });
                        if need_resize {
                            let _ = term_prepaint.resize(target_cols, target_rows);
                        }

                        TerminalPrepaint {
                            snap: term_prepaint.snapshot_arc(),
                            cell_w,
                            line_h,
                            pad_x,
                            pad_y,
                            base_font,
                            font_size,
                        }
                    },
                    move |bounds, prepaint, window, cx| {
                        window.handle_input(
                            &fh_paint,
                            ElementInputHandler::new(bounds, view_paint.clone()),
                            cx,
                        );

                        let snap = &prepaint.snap;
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
                        let vp_top_abs = snap.history_size as isize - snap.display_offset as isize;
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

                        // 5. 若正在回看滚轮历史，在右上角绘制轻量提示角标
                        if snap.display_offset > 0 {
                            let badge_text = format!("↑ 历史 +{} 行", snap.display_offset);
                            let badge_font = prepaint.base_font.clone();
                            let run = TextRun {
                                len: badge_text.len(),
                                font: badge_font,
                                color: term_pal.scrollback_badge_fg,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let shaped = window.text_system().shape_line(
                                SharedString::from(badge_text),
                                px(11.0),
                                &[run],
                                None,
                            );
                            let bw = f32::from(shaped.width()) + 14.0;
                            let bx = bounds.origin.x + bounds.size.width - px(bw + 10.0);
                            let by = bounds.origin.y + px(8.0);
                            let badge_bounds = Bounds::new(point(bx, by), size(px(bw), px(20.0)));
                            window.paint_quad(fill(badge_bounds, term_pal.scrollback_badge_bg));
                            let _ = shaped.paint(
                                point(bx + px(7.0), by + px(1.0)),
                                px(18.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    },
                )
                .size_full(),
            )
    }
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
