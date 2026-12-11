use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::ui_tokens::UiTokens;

const NODE_NAME: &str = "mermaid";
const MAX_SVG_CACHE_ENTRIES: usize = 64;
const MAX_VIEW_STATE_ENTRIES: usize = 512;
const MAX_MERMAID_OUTPUT_PIXEL_SIDE: f32 = 3072.0;
const MAX_MERMAID_OUTPUT_PIXELS: f32 = 4_000_000.0;
const MERMAID_BASE_FONT_SIZE: f32 = 14.0;
const ZOOM_MIN_SCALE: f32 = 0.25;
const ZOOM_MAX_SCALE: f32 = 4.0;
const LIGHTBOX_FIT_MIN_SCALE: f32 = 0.01;
const INLINE_FIT_MIN_SCALE: f32 = 0.60;
const ZOOM_MAX_PCT: u16 = 400;
const ZOOM_STEPS: &[u16] = &[25, 33, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400];
const RASTER_BUCKETS: &[u16] = &[25, 50, 100, 150, 200, 300, 400, 800];
const CJK_FONT_STACK: &str = "\"PingFang SC\", \"Hiragino Sans GB\", \"Microsoft YaHei\", \"Noto Sans CJK SC\", Inter, system-ui, sans-serif";

#[derive(Debug, Clone, PartialEq)]
struct MermaidDiagramData {
    source: String,
    doc_byte_offset: usize,
}

#[derive(Clone)]
struct CachedMermaidSvg {
    svg_bytes: Arc<[u8]>,
    logical_width: f32,
    logical_height: f32,
}

#[derive(Default)]
struct SvgLruCache {
    map: HashMap<(u64, bool), Option<CachedMermaidSvg>>,
    order: VecDeque<(u64, bool)>,
}

impl SvgLruCache {
    fn touch(&mut self, key: (u64, bool)) {
        if let Some(pos) = self.order.iter().position(|k| *k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key);
    }

    fn get(&mut self, key: &(u64, bool)) -> Option<Option<CachedMermaidSvg>> {
        let val = self.map.get(key).cloned()?;
        self.touch(*key);
        Some(val)
    }

    fn insert(&mut self, key: (u64, bool), value: Option<CachedMermaidSvg>) {
        if self.map.contains_key(&key) {
            self.map.insert(key, value);
            self.touch(key);
            return;
        }
        while self.map.len() >= MAX_SVG_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.map.insert(key, value);
        self.order.push_back(key);
    }
}

#[derive(Default)]
struct MermaidHostIndexEntry {
    instance_keys: HashSet<u64>,
    width_keys: HashSet<u64>,
    source_hashes: HashSet<u64>,
}

/// Mermaid 预览卡片缩放模式
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MermaidViewMode {
    Fit,
    Scale(f32),
}

#[derive(Clone)]
struct InlineMermaidDrag {
    instance_key: u64,
    scroll_handle: ScrollHandle,
    last_pos: Point<Pixels>,
}

thread_local! {
    static MERMAID_INLINE_SCROLL_HANDLES: RefCell<HashMap<u64, ScrollHandle>> =
        RefCell::new(HashMap::new());
    static MERMAID_INLINE_DRAG_STATE: RefCell<Option<InlineMermaidDrag>> =
        const { RefCell::new(None) };
    static LIGHTBOX_DRAGGING_HINT: Cell<bool> = const { Cell::new(false) };
}

static MERMAID_SVG_CACHE: OnceLock<Mutex<SvgLruCache>> = OnceLock::new();
static MERMAID_HOST_INDEX: OnceLock<Mutex<HashMap<String, MermaidHostIndexEntry>>> =
    OnceLock::new();
static MERMAID_VIEW_STATES: OnceLock<Mutex<HashMap<u64, MermaidViewMode>>> = OnceLock::new();
static MERMAID_CONTAINER_WIDTHS: OnceLock<Mutex<HashMap<u64, f32>>> = OnceLock::new();

fn hash_source(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

fn hash_instance_key(
    window_id: WindowId,
    host_id: &str,
    doc_byte_offset: usize,
    source_hash: u64,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    window_id.as_u64().hash(&mut hasher);
    host_id.hash(&mut hasher);
    doc_byte_offset.hash(&mut hasher);
    source_hash.hash(&mut hasher);
    hasher.finish()
}

fn hash_host_width_key(window_id: WindowId, host_id: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    window_id.as_u64().hash(&mut hasher);
    host_id.hash(&mut hasher);
    hasher.finish()
}

fn step_zoom_in_scale(current_scale: f32) -> f32 {
    ZOOM_STEPS
        .iter()
        .map(|&step| (step as f32) / 100.0)
        .find(|&step_scale| step_scale > current_scale + 0.005)
        .unwrap_or(ZOOM_MAX_SCALE)
}

fn step_zoom_out_scale(current_scale: f32, min_scale: f32) -> f32 {
    let min_s = min_scale.clamp(LIGHTBOX_FIT_MIN_SCALE, ZOOM_MAX_SCALE);
    ZOOM_STEPS
        .iter()
        .rev()
        .map(|&step| (step as f32) / 100.0)
        .find(|&step_scale| step_scale < current_scale - 0.005 && step_scale >= min_s)
        .unwrap_or(min_s)
        .max(min_s)
}

fn compute_zoom_scale_from_scroll(current_scale: f32, delta_y: f32, min_scale: f32) -> f32 {
    let min_s = min_scale.clamp(LIGHTBOX_FIT_MIN_SCALE, ZOOM_MAX_SCALE);
    let cur = current_scale.clamp(min_s, ZOOM_MAX_SCALE);
    (cur * (delta_y * 0.0025).clamp(-0.25, 0.25).exp()).clamp(min_s, ZOOM_MAX_SCALE)
}

fn scroll_delta_xy(event: &ScrollEvent) -> (f32, f32) {
    match event.delta {
        ScrollDelta::Lines(p) => (p.x * 24.0, p.y * 24.0),
        ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
    }
}

fn get_or_create_inline_scroll_handle(instance_key: u64) -> ScrollHandle {
    let active_drag_key =
        MERMAID_INLINE_DRAG_STATE.with(|cell| cell.borrow().as_ref().map(|d| d.instance_key));
    MERMAID_INLINE_SCROLL_HANDLES.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(handle) = map.get(&instance_key) {
            return handle.clone();
        }
        if map.len() >= MAX_VIEW_STATE_ENTRIES {
            map.retain(|&k, _| Some(k) == active_drag_key);
        }
        let handle = ScrollHandle::new();
        map.insert(instance_key, handle.clone());
        handle
    })
}

/// 窗口级兜底更新内联 Mermaid 卡片左键拖拽平移
pub fn handle_inline_mermaid_mouse_move(ev: &MouseMoveEvent, window: &mut Window) -> bool {
    if !ev.dragging() {
        return end_inline_mermaid_drag(window);
    }
    MERMAID_INLINE_DRAG_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(drag) = guard.as_mut() else {
            return false;
        };
        let dx = f32::from(ev.position.x - drag.last_pos.x);
        let dy = f32::from(ev.position.y - drag.last_pos.y);
        drag.last_pos = ev.position;
        let max = drag.scroll_handle.max_offset();
        let cur = drag.scroll_handle.offset();
        let max_x = f32::from(max.x).max(0.0);
        let max_y = f32::from(max.y).max(0.0);
        let new_x = (f32::from(cur.x) + dx).clamp(-max_x, 0.0);
        let new_y = (f32::from(cur.y) + dy).clamp(-max_y, 0.0);
        drag.scroll_handle.set_offset(point(px(new_x), px(new_y)));
        window.refresh();
        true
    })
}

/// 窗口级兜底结束内联 Mermaid 卡片左键拖拽
pub fn end_inline_mermaid_drag(window: &mut Window) -> bool {
    let ended = MERMAID_INLINE_DRAG_STATE.with(|cell| cell.borrow_mut().take().is_some());
    if ended {
        window.refresh();
    }
    ended
}

fn get_view_mode(id_hash: u64) -> MermaidViewMode {
    let states = MERMAID_VIEW_STATES.get_or_init(|| Mutex::new(HashMap::new()));
    states
        .lock()
        .ok()
        .and_then(|guard| guard.get(&id_hash).copied())
        .unwrap_or(MermaidViewMode::Fit)
}

fn set_view_mode(id_hash: u64, mode: MermaidViewMode) {
    let states = MERMAID_VIEW_STATES.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = states.lock() {
        if guard.len() >= MAX_VIEW_STATE_ENTRIES && !guard.contains_key(&id_hash) {
            guard.clear();
        }
        guard.insert(id_hash, mode);
    }
}

fn get_container_width(id_hash: u64) -> Option<f32> {
    let widths = MERMAID_CONTAINER_WIDTHS.get_or_init(|| Mutex::new(HashMap::new()));
    widths
        .lock()
        .ok()
        .and_then(|guard| guard.get(&id_hash).copied())
}

fn update_container_width_if_changed(id_hash: u64, measured_w: f32) -> bool {
    let widths = MERMAID_CONTAINER_WIDTHS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = widths.lock() {
        if let Some(&prev) = guard.get(&id_hash)
            && (prev - measured_w).abs() <= 2.0
        {
            return false;
        }
        if guard.len() >= MAX_VIEW_STATE_ENTRIES && !guard.contains_key(&id_hash) {
            guard.clear();
        }
        guard.insert(id_hash, measured_w);
        return true;
    }
    false
}

/// 剥离根 `<svg ...>` 开标签 `style` 中的 `max-width` 约束
fn strip_root_svg_max_width(svg: &str) -> String {
    let Some(svg_pos) = svg.find("<svg") else {
        return svg.to_string();
    };
    let Some(rel_end) = svg[svg_pos..].find('>') else {
        return svg.to_string();
    };
    let tag_end = svg_pos + rel_end;
    let open_tag = strip_max_width_from_svg_style(&svg[svg_pos..tag_end]);

    let mut out = String::with_capacity(svg.len());
    out.push_str(&svg[..svg_pos]);
    out.push_str(&open_tag);
    out.push_str(&svg[tag_end..]);
    out
}

fn strip_max_width_from_svg_style(tag: &str) -> String {
    let mut search_from = 0;
    let Some((attr_start, val_start, val_end)) = (loop {
        let Some(rel) = tag[search_from..].find("style=\"") else {
            break None;
        };
        let style_pos = search_from + rel;
        let prev_is_ws = style_pos > 0
            && tag[..style_pos]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if prev_is_ws {
            let val_start = style_pos + "style=\"".len();
            if let Some(rel_quote) = tag[val_start..].find('"') {
                let attr_start = style_pos
                    - tag[..style_pos]
                        .chars()
                        .next_back()
                        .map_or(0, char::len_utf8);
                break Some((attr_start, val_start, val_start + rel_quote));
            }
            break None;
        }
        search_from = style_pos + "style=\"".len();
    }) else {
        return tag.to_string();
    };

    let kept: Vec<&str> = tag[val_start..val_end]
        .split(';')
        .map(str::trim)
        .filter(|decl| !decl.is_empty())
        .filter(|decl| {
            decl.split_once(':')
                .is_none_or(|(prop, _)| !prop.trim().eq_ignore_ascii_case("max-width"))
        })
        .collect();

    if kept.is_empty() {
        let mut out = String::with_capacity(tag.len());
        out.push_str(&tag[..attr_start]);
        out.push_str(&tag[val_end + 1..]);
        out
    } else {
        let cleaned = kept.join("; ");
        let mut out = String::with_capacity(tag.len());
        out.push_str(&tag[..val_start]);
        out.push_str(&cleaned);
        out.push_str(&tag[val_end..]);
        out
    }
}

fn render_mermaid_svg_cached(source: &str, is_dark: bool) -> Option<CachedMermaidSvg> {
    let key = (hash_source(source), is_dark);
    let cache = MERMAID_SVG_CACHE.get_or_init(|| Mutex::new(SvgLruCache::default()));
    if let Ok(mut guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit;
    }

    let rendered = render_mermaid_to_svg(source, is_dark);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, rendered.clone());
    }
    rendered
}

fn render_mermaid_to_svg(source: &str, is_dark: bool) -> Option<CachedMermaidSvg> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut theme = if is_dark {
        mermaid_rs_renderer::Theme::dark()
    } else {
        mermaid_rs_renderer::Theme::modern()
    };
    theme.font_family = CJK_FONT_STACK.to_string();
    theme.font_size = MERMAID_BASE_FONT_SIZE;

    let config = mermaid_rs_renderer::LayoutConfig::default();
    let parsed = mermaid_rs_renderer::parse_mermaid(trimmed).ok()?;
    let layout = mermaid_rs_renderer::compute_layout(&parsed.graph, &theme, &config);
    if matches!(
        layout.diagram,
        mermaid_rs_renderer::layout::DiagramData::Error(_)
    ) {
        return None;
    }
    let dims = mermaid_rs_renderer::measure_svg_dimensions(&layout, &config, None);
    if dims.width <= 0.0
        || dims.height <= 0.0
        || !dims.width.is_finite()
        || !dims.height.is_finite()
    {
        return None;
    }

    let svg = mermaid_rs_renderer::render_svg(&layout, &theme, &config);
    if !svg.contains("<svg") {
        return None;
    }

    let clean_svg = strip_root_svg_max_width(&svg);
    Some(CachedMermaidSvg {
        svg_bytes: Arc::from(clean_svg.into_bytes()),
        logical_width: dims.width,
        logical_height: dims.height,
    })
}

fn quantize_raster_bucket(display_scale: f32, hidpi_scale: f32) -> u16 {
    let safe_display = if display_scale.is_finite() && display_scale > 0.0 {
        display_scale
    } else {
        1.0
    };
    let safe_hidpi = if hidpi_scale.is_finite() && hidpi_scale > 0.0 {
        hidpi_scale
    } else {
        1.0
    };
    let raw_pct = (safe_display * safe_hidpi * 100.0)
        .clamp(25.0, 800.0)
        .ceil() as u16;
    RASTER_BUCKETS
        .iter()
        .copied()
        .find(|&bucket| bucket >= raw_pct)
        .unwrap_or(800)
}

fn compute_mermaid_target_pixels(
    logical_w: f32,
    logical_h: f32,
    display_scale: f32,
    hidpi_scale: f32,
) -> (u32, u32) {
    let bucket = quantize_raster_bucket(display_scale, hidpi_scale);
    let bucket_scale = (bucket as f32) / 100.0;
    let raw_w = (logical_w * bucket_scale).max(1.0);
    let raw_h = (logical_h * bucket_scale).max(1.0);
    let clamp_ratio = (MAX_MERMAID_OUTPUT_PIXEL_SIDE / raw_w.max(raw_h))
        .min((MAX_MERMAID_OUTPUT_PIXELS / (raw_w * raw_h)).sqrt())
        .min(1.0);
    let out_w = (raw_w * clamp_ratio)
        .floor()
        .clamp(1.0, MAX_MERMAID_OUTPUT_PIXEL_SIDE) as u32;
    let out_h = (raw_h * clamp_ratio)
        .floor()
        .clamp(1.0, MAX_MERMAID_OUTPUT_PIXEL_SIDE) as u32;
    (out_w, out_h)
}

fn register_mermaid_host_index(
    host_id: &str,
    instance_key: u64,
    host_width_key: u64,
    source_hash: u64,
) {
    let index = MERMAID_HOST_INDEX.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = index.lock() {
        let entry = guard.entry(host_id.to_string()).or_default();
        entry.instance_keys.insert(instance_key);
        entry.width_keys.insert(host_width_key);
        entry.source_hashes.insert(source_hash);
    }
}

/// 按宿主 ID 清理内联 Mermaid 视图状态，并驱逐不再被任何活跃宿主或 Lightbox 引用的渲染纹理
#[allow(dead_code)]
pub fn cleanup_mermaid_host(host_id: &str, active_lightbox_source: Option<&str>) {
    let Some(index) = MERMAID_HOST_INDEX.get() else {
        return;
    };
    let (removed, dead_hashes) = {
        let Ok(mut guard) = index.lock() else {
            return;
        };
        let Some(removed) = guard.remove(host_id) else {
            return;
        };
        let mut live_hashes: HashSet<u64> = guard
            .values()
            .flat_map(|entry| entry.source_hashes.iter().copied())
            .collect();
        if let Some(src) = active_lightbox_source {
            live_hashes.insert(hash_source(src));
        }
        let dead_hashes: Vec<u64> = removed
            .source_hashes
            .iter()
            .copied()
            .filter(|h| !live_hashes.contains(h))
            .collect();
        (removed, dead_hashes)
    };

    if let Some(states) = MERMAID_VIEW_STATES.get()
        && let Ok(mut guard) = states.lock()
    {
        for key in &removed.instance_keys {
            guard.remove(key);
        }
    }
    if let Some(widths) = MERMAID_CONTAINER_WIDTHS.get()
        && let Ok(mut guard) = widths.lock()
    {
        for key in &removed.instance_keys {
            guard.remove(key);
        }
        for key in &removed.width_keys {
            guard.remove(key);
        }
    }
    MERMAID_INLINE_SCROLL_HANDLES.with(|cell| {
        let mut map = cell.borrow_mut();
        for key in &removed.instance_keys {
            map.remove(key);
        }
    });
    MERMAID_INLINE_DRAG_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard
            .as_ref()
            .is_some_and(|drag| removed.instance_keys.contains(&drag.instance_key))
        {
            *guard = None;
        }
    });
    if !dead_hashes.is_empty() {
        crate::image_cache::evict_mermaid_source_hashes(&dead_hashes);
    }
}

/// 清理全屏 Mermaid Lightbox 专属渲染纹理缓存
#[allow(dead_code)]
pub fn clear_mermaid_lightbox_cache() {
    LIGHTBOX_DRAGGING_HINT.set(false);
    crate::image_cache::clear_mermaid_lightbox_render_cache();
}

/// 清空全部内联 Mermaid 宿主索引、视图状态及共享渲染缓存
#[allow(dead_code)]
pub fn clear_all_mermaid_inline_and_render_caches() {
    LIGHTBOX_DRAGGING_HINT.set(false);
    if let Some(index) = MERMAID_HOST_INDEX.get()
        && let Ok(mut guard) = index.lock()
    {
        guard.clear();
    }
    if let Some(states) = MERMAID_VIEW_STATES.get()
        && let Ok(mut guard) = states.lock()
    {
        guard.clear();
    }
    if let Some(widths) = MERMAID_CONTAINER_WIDTHS.get()
        && let Ok(mut guard) = widths.lock()
    {
        guard.clear();
    }
    MERMAID_INLINE_SCROLL_HANDLES.with(|cell| {
        cell.borrow_mut().clear();
    });
    MERMAID_INLINE_DRAG_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    crate::image_cache::clear_all_mermaid_render_cache();
}

fn compute_lightbox_fit_scale(
    viewport_w: f32,
    viewport_h: f32,
    logical_w: f32,
    logical_h: f32,
) -> f32 {
    if viewport_w <= 0.0 || viewport_h <= 0.0 || logical_w <= 0.0 || logical_h <= 0.0 {
        return 1.0;
    }
    let sx = viewport_w / logical_w;
    let sy = viewport_h / logical_h;
    sx.min(sy).clamp(LIGHTBOX_FIT_MIN_SCALE, 1.0)
}

fn clamp_pan(pan_x: f32, pan_y: f32, disp_w: f32, disp_h: f32, vp_w: f32, vp_h: f32) -> (f32, f32) {
    let margin_x = 80.0_f32.min(disp_w * 0.5).min(vp_w * 0.5);
    let margin_y = 80.0_f32.min(disp_h * 0.5).min(vp_h * 0.5);
    let limit_x = ((disp_w + vp_w) * 0.5 - margin_x).max(0.0);
    let limit_y = ((disp_h + vp_h) * 0.5 - margin_y).max(0.0);
    (
        pan_x.clamp(-limit_x, limit_x),
        pan_y.clamp(-limit_y, limit_y),
    )
}

fn lightbox_viewport_dims(
    lb: &MermaidLightboxState,
    fallback_w: f32,
    fallback_h: f32,
) -> (f32, f32) {
    if let Some(b) = lb.canvas_bounds {
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        if w > 1.0 && h > 1.0 {
            return (w, h);
        }
    }
    (fallback_w, fallback_h)
}

fn lightbox_canvas_center(
    lb: &MermaidLightboxState,
    fallback_cx: f32,
    fallback_cy: f32,
) -> (f32, f32) {
    if let Some(b) = lb.canvas_bounds {
        let w = f32::from(b.size.width);
        let h = f32::from(b.size.height);
        if w > 1.0 && h > 1.0 {
            return (
                f32::from(b.origin.x) + w * 0.5,
                f32::from(b.origin.y) + h * 0.5,
            );
        }
    }
    (fallback_cx, fallback_cy)
}

enum LightboxZoomOp {
    Scroll(f32),
    StepIn,
    StepOut,
}

fn apply_lightbox_zoom(
    lb: &mut MermaidLightboxState,
    op: LightboxZoomOp,
    anchor_pos: Option<Point<Pixels>>,
    fallback_vp_w: f32,
    fallback_vp_h: f32,
    fallback_cx: f32,
    fallback_cy: f32,
    logical_w: f32,
    logical_h: f32,
) {
    let (vp_w, vp_h) = lightbox_viewport_dims(lb, fallback_vp_w, fallback_vp_h);
    let fit_scale = compute_lightbox_fit_scale(vp_w, vp_h, logical_w, logical_h);
    let old_scale = lb.effective_scale(vp_w, vp_h, logical_w, logical_h);
    let eff_min = lb.effective_manual_min_scale(fit_scale);
    if lb.fit_mode {
        lb.manual_min_scale = fit_scale.min(ZOOM_MIN_SCALE);
        lb.fit_mode = false;
    }

    let new_scale = match op {
        LightboxZoomOp::Scroll(dy) => compute_zoom_scale_from_scroll(old_scale, dy, eff_min),
        LightboxZoomOp::StepIn => step_zoom_in_scale(old_scale),
        LightboxZoomOp::StepOut => step_zoom_out_scale(old_scale, eff_min),
    };
    lb.scale = new_scale;

    let old_disp_w = (logical_w * old_scale).max(1.0);
    let old_disp_h = (logical_h * old_scale).max(1.0);
    let (old_pan_x, old_pan_y) = clamp_pan(lb.pan_x, lb.pan_y, old_disp_w, old_disp_h, vp_w, vp_h);
    let (rel_x, rel_y) = match anchor_pos {
        Some(pos) => {
            let (cx_vp, cy_vp) = lightbox_canvas_center(lb, fallback_cx, fallback_cy);
            (f32::from(pos.x) - cx_vp, f32::from(pos.y) - cy_vp)
        }
        None => (0.0, 0.0),
    };
    let ratio = if old_scale > 0.0 {
        new_scale / old_scale
    } else {
        1.0
    };
    let raw_pan_x = rel_x - (rel_x - old_pan_x) * ratio;
    let raw_pan_y = rel_y - (rel_y - old_pan_y) * ratio;
    let new_disp_w = (logical_w * new_scale).max(1.0);
    let new_disp_h = (logical_h * new_scale).max(1.0);
    let (nx, ny) = clamp_pan(raw_pan_x, raw_pan_y, new_disp_w, new_disp_h, vp_w, vp_h);
    lb.pan_x = nx;
    lb.pan_y = ny;
}

/// 全局触发桥：Mermaid 卡片点击「全屏查看」时通知宿主视图打开 Lightbox 弹层
pub struct MermaidLightboxTrigger(pub Arc<dyn Fn(String, &mut Window, &mut App) + Send + Sync>);

impl Global for MermaidLightboxTrigger {}

/// 全屏 Mermaid Lightbox 弹层交互状态
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct MermaidLightboxState {
    pub source: String,
    pub fit_mode: bool,
    pub scale: f32,
    pub manual_min_scale: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub dragging: bool,
    pub drag_last_pos: Option<Point<Pixels>>,
    pub canvas_bounds: Option<Bounds<Pixels>>,
}

#[allow(dead_code)]
impl MermaidLightboxState {
    pub fn new(source: String) -> Self {
        Self {
            source,
            fit_mode: true,
            scale: 1.0,
            manual_min_scale: ZOOM_MIN_SCALE,
            pan_x: 0.0,
            pan_y: 0.0,
            dragging: false,
            drag_last_pos: None,
            canvas_bounds: None,
        }
    }

    pub fn effective_manual_min_scale(&self, current_fit_scale: f32) -> f32 {
        if self.fit_mode {
            current_fit_scale.min(ZOOM_MIN_SCALE)
        } else {
            self.manual_min_scale
                .min(current_fit_scale)
                .min(ZOOM_MIN_SCALE)
        }
    }

    pub fn set_fit(&mut self) {
        self.fit_mode = true;
        self.manual_min_scale = ZOOM_MIN_SCALE;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.dragging = false;
        self.drag_last_pos = None;
    }

    pub fn set_one_to_one(&mut self) {
        self.fit_mode = false;
        self.scale = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    pub fn set_one_to_one_with_fit(&mut self, current_fit_scale: f32) {
        if self.fit_mode {
            self.manual_min_scale = current_fit_scale.min(ZOOM_MIN_SCALE);
        }
        self.fit_mode = false;
        self.scale = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    pub fn effective_scale(
        &self,
        viewport_w: f32,
        viewport_h: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> f32 {
        let fit_scale = compute_lightbox_fit_scale(viewport_w, viewport_h, logical_w, logical_h);
        if self.fit_mode {
            fit_scale
        } else {
            let min_s = self.effective_manual_min_scale(fit_scale);
            self.scale.clamp(min_s, ZOOM_MAX_SCALE)
        }
    }
}

/// 渲染全屏 Mermaid Lightbox 弹层（支持背景遮罩关闭、拖拽平移、⌘/Ctrl + 滚轮缩放与 Fit / 1:1 切换）
#[allow(dead_code)]
pub fn render_mermaid_lightbox_overlay(
    lightbox: &MermaidLightboxState,
    window: &Window,
    theme: &Theme,
    on_update: impl Fn(Box<dyn FnOnce(&mut MermaidLightboxState)>, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    LIGHTBOX_DRAGGING_HINT.set(lightbox.dragging);

    let tokens = UiTokens::from_theme(theme);
    let is_dark = theme.mode.is_dark();
    let hidpi_scale = window.scale_factor();
    let vp = window.viewport_size();
    let card_w = (f32::from(vp.width) * 0.92).max(480.0);
    let card_h = (f32::from(vp.height) * 0.90).max(360.0);
    let est_vp_w = (card_w - 32.0).max(200.0);
    let est_vp_h = (card_h - 80.0).max(200.0);
    let est_cx = f32::from(vp.width) * 0.5;
    let est_cy = f32::from(vp.height) * 0.5 + 20.0;
    let (canvas_vp_w, canvas_vp_h, canvas_center_x, canvas_center_y) =
        if let Some(b) = lightbox.canvas_bounds {
            let bw = f32::from(b.size.width);
            let bh = f32::from(b.size.height);
            if bw > 1.0 && bh > 1.0 {
                (
                    bw,
                    bh,
                    f32::from(b.origin.x) + bw * 0.5,
                    f32::from(b.origin.y) + bh * 0.5,
                )
            } else {
                (est_vp_w, est_vp_h, est_cx, est_cy)
            }
        } else {
            (est_vp_w, est_vp_h, est_cx, est_cy)
        };

    let (effective_dark, svg_opt) =
        if let Some(entry) = render_mermaid_svg_cached(&lightbox.source, is_dark) {
            (is_dark, Some(entry))
        } else if let Some(entry) = render_mermaid_svg_cached(&lightbox.source, !is_dark) {
            (!is_dark, Some(entry))
        } else {
            (is_dark, None)
        };

    let on_update: Arc<dyn Fn(Box<dyn FnOnce(&mut MermaidLightboxState)>, &mut Window, &mut App)> =
        Arc::new(on_update);
    let on_close: Arc<dyn Fn(&mut Window, &mut App)> = Arc::new(on_close);

    let (eff_scale, manual_min, eff_pct, dim_text, svg_dims, body_el): (
        f32,
        f32,
        u16,
        String,
        Option<(f32, f32)>,
        AnyElement,
    ) = if let Some(svg_entry) = svg_opt {
        let logical_w = svg_entry.logical_width;
        let logical_h = svg_entry.logical_height;
        let fit_scale = compute_lightbox_fit_scale(canvas_vp_w, canvas_vp_h, logical_w, logical_h);
        let eff_scale = lightbox.effective_scale(canvas_vp_w, canvas_vp_h, logical_w, logical_h);
        let manual_min = lightbox.effective_manual_min_scale(fit_scale);
        let eff_pct = (eff_scale * 100.0).round().clamp(1.0, ZOOM_MAX_PCT as f32) as u16;
        let dim_text = format!("{logical_w:.0}×{logical_h:.0}");

        let source_hash = hash_source(&lightbox.source);
        let (out_w, out_h) =
            compute_mermaid_target_pixels(logical_w, logical_h, eff_scale, hidpi_scale);
        let render_key = crate::image_cache::MermaidRenderKey {
            source_hash,
            is_dark: effective_dark,
            out_w,
            out_h,
        };
        let image_source =
            crate::image_cache::mermaid_image_source(render_key, svg_entry.svg_bytes.clone(), true);

        let disp_w = (logical_w * eff_scale).max(1.0);
        let disp_h = (logical_h * eff_scale).max(1.0);
        let (clamped_pan_x, clamped_pan_y) = clamp_pan(
            lightbox.pan_x,
            lightbox.pan_y,
            disp_w,
            disp_h,
            canvas_vp_w,
            canvas_vp_h,
        );
        let cursor = if lightbox.dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        };
        let upd_down = on_update.clone();
        let upd_scroll = on_update.clone();
        let upd_bounds = on_update.clone();
        let prev_bounds = lightbox.canvas_bounds;

        let canvas_el = div()
            .id("mermaid-lightbox-canvas")
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .cursor(cursor)
            .bg(if is_dark {
                theme.secondary.opacity(0.25)
            } else {
                theme.background
            })
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    LIGHTBOX_DRAGGING_HINT.set(true);
                    let pos = event.position;
                    upd_down(
                        Box::new(move |lb| {
                            let (vp_w, vp_h) = lightbox_viewport_dims(lb, est_vp_w, est_vp_h);
                            let s = lb.effective_scale(vp_w, vp_h, logical_w, logical_h);
                            let dw = (logical_w * s).max(1.0);
                            let dh = (logical_h * s).max(1.0);
                            let (bx, by) = clamp_pan(lb.pan_x, lb.pan_y, dw, dh, vp_w, vp_h);
                            lb.pan_x = bx;
                            lb.pan_y = by;
                            lb.dragging = true;
                            lb.drag_last_pos = Some(pos);
                        }),
                        window,
                        cx,
                    );
                },
            )
            .on_scroll(move |event: &ScrollEvent, window, cx| {
                if event.modifiers.platform || event.modifiers.control {
                    let (_, dy) = scroll_delta_xy(event);
                    if dy.abs() > 0.01 {
                        let pos = event.position;
                        upd_scroll(
                            Box::new(move |lb| {
                                apply_lightbox_zoom(
                                    lb,
                                    LightboxZoomOp::Scroll(dy),
                                    Some(pos),
                                    est_vp_w,
                                    est_vp_h,
                                    est_cx,
                                    est_cy,
                                    logical_w,
                                    logical_h,
                                );
                            }),
                            window,
                            cx,
                        );
                    }
                } else {
                    let (dx, dy) = scroll_delta_xy(event);
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        upd_scroll(
                            Box::new(move |lb| {
                                let (vp_w, vp_h) =
                                    lightbox_viewport_dims(lb, est_vp_w, est_vp_h);
                                let s = lb.effective_scale(vp_w, vp_h, logical_w, logical_h);
                                let dw = (logical_w * s).max(1.0);
                                let dh = (logical_h * s).max(1.0);
                                let (bx, by) =
                                    clamp_pan(lb.pan_x, lb.pan_y, dw, dh, vp_w, vp_h);
                                let (nx, ny) = clamp_pan(bx + dx, by + dy, dw, dh, vp_w, vp_h);
                                lb.pan_x = nx;
                                lb.pan_y = ny;
                            }),
                            window,
                            cx,
                        );
                    }
                }
                cx.stop_propagation();
            })
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let bw = f32::from(bounds.size.width);
                        let bh = f32::from(bounds.size.height);
                        if bw <= 1.0 || bh <= 1.0 {
                            return;
                        }
                        let changed = match prev_bounds {
                            None => true,
                            Some(prev) => {
                                (f32::from(prev.origin.x) - f32::from(bounds.origin.x)).abs()
                                    > 1.0
                                    || (f32::from(prev.origin.y) - f32::from(bounds.origin.y))
                                        .abs()
                                        > 1.0
                                    || (f32::from(prev.size.width) - bw).abs() > 1.0
                                    || (f32::from(prev.size.height) - bh).abs() > 1.0
                            }
                        };
                        if changed {
                            let upd = upd_bounds.clone();
                            window.defer(cx, move |window, cx| {
                                upd(
                                    Box::new(move |lb| {
                                        lb.canvas_bounds = Some(bounds);
                                        let new_scale =
                                            lb.effective_scale(bw, bh, logical_w, logical_h);
                                        let dw = (logical_w * new_scale).max(1.0);
                                        let dh = (logical_h * new_scale).max(1.0);
                                        let (nx, ny) =
                                            clamp_pan(lb.pan_x, lb.pan_y, dw, dh, bw, bh);
                                        lb.pan_x = nx;
                                        lb.pan_y = ny;
                                    }),
                                    window,
                                    cx,
                                );
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .child(
                img(image_source)
                    .relative()
                    .left(px(clamped_pan_x))
                    .top(px(clamped_pan_y))
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .flex_shrink_0(),
            )
            .into_any_element();

        (
            eff_scale,
            manual_min,
            eff_pct,
            dim_text,
            Some((logical_w, logical_h)),
            canvas_el,
        )
    } else {
        let fallback = div()
            .id("mermaid-lightbox-fallback-svg")
            .flex_1()
            .w_full()
            .p_4()
            .overflow_scroll()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(lightbox.source.clone())
            .into_any_element();
        (1.0, ZOOM_MIN_SCALE, 100, String::new(), None, fallback)
    };

    let scale_readout = if lightbox.fit_mode {
        format!("Fit · {eff_pct}%")
    } else {
        format!("{eff_pct}%")
    };

    let upd_out = on_update.clone();
    let upd_in = on_update.clone();
    let upd_fit = on_update.clone();
    let upd_one = on_update.clone();
    let upd_move = on_update.clone();
    let upd_up = on_update.clone();
    let upd_up_out = on_update;
    let cls_btn = on_close.clone();
    let cls_backdrop = on_close;

    let is_fit = lightbox.fit_mode;
    let is_one_to_one = !lightbox.fit_mode && (eff_scale - 1.0).abs() <= 0.005;

    let card = v_flex()
        .id("mermaid-lightbox-card")
        .relative()
        .w(px(card_w))
        .h(px(card_h))
        .rounded(px(crate::ui_tokens::RADIUS_XL))
        .bg(tokens.surface_overlay)
        .border_1()
        .border_color(tokens.border_default)
        .shadow_xl()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            h_flex()
                .flex_shrink_0()
                .px_3()
                .py_2()
                .gap_2()
                .justify_between()
                .items_center()
                .border_b_1()
                .border_color(tokens.border_subtle)
                .bg(theme.muted.opacity(0.45))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tokens.text_primary)
                                .child("Mermaid 图表预览"),
                        )
                        .when(!dim_text.is_empty(), |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(tokens.text_muted)
                                    .child(dim_text),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(tokens.text_muted)
                                .child("左键拖拽/滚轮平移 · ⌘/Ctrl + 滚轮缩放 · Esc 关闭"),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Button::new("mermaid-lightbox-zoom-out")
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Minus)
                                .disabled(eff_scale <= manual_min + 0.001)
                                .tooltip("缩小 (⌘/Ctrl + 滚轮向下)")
                                .on_click(move |_, window, cx| {
                                    if let Some((lw, lh)) = svg_dims {
                                        upd_out(
                                            Box::new(move |lb| {
                                                apply_lightbox_zoom(
                                                    lb,
                                                    LightboxZoomOp::StepOut,
                                                    None,
                                                    canvas_vp_w,
                                                    canvas_vp_h,
                                                    canvas_center_x,
                                                    canvas_center_y,
                                                    lw,
                                                    lh,
                                                );
                                            }),
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .text_xs()
                                .text_color(tokens.text_secondary)
                                .child(scale_readout),
                        )
                        .child(
                            Button::new("mermaid-lightbox-zoom-in")
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .disabled(eff_scale >= ZOOM_MAX_SCALE - 0.001)
                                .tooltip("放大 (⌘/Ctrl + 滚轮向上)")
                                .on_click(move |_, window, cx| {
                                    if let Some((lw, lh)) = svg_dims {
                                        upd_in(
                                            Box::new(move |lb| {
                                                apply_lightbox_zoom(
                                                    lb,
                                                    LightboxZoomOp::StepIn,
                                                    None,
                                                    canvas_vp_w,
                                                    canvas_vp_h,
                                                    canvas_center_x,
                                                    canvas_center_y,
                                                    lw,
                                                    lh,
                                                );
                                            }),
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                        )
                        .child({
                            let btn = Button::new("mermaid-lightbox-fit")
                                .compact()
                                .with_size(Size::XSmall)
                                .label("Fit")
                                .tooltip("适应窗口并复位平移");
                            if is_fit { btn.secondary() } else { btn.ghost() }.on_click(
                                move |_, window, cx| {
                                    LIGHTBOX_DRAGGING_HINT.set(false);
                                    upd_fit(Box::new(|lb| lb.set_fit()), window, cx);
                                },
                            )
                        })
                        .child({
                            let btn = Button::new("mermaid-lightbox-one-to-one")
                                .compact()
                                .with_size(Size::XSmall)
                                .label("1:1")
                                .tooltip("原始 1:1 尺寸 (100%)");
                            if is_one_to_one {
                                btn.secondary()
                            } else {
                                btn.ghost()
                            }
                            .on_click(move |_, window, cx| {
                                upd_one(
                                    Box::new(move |lb| {
                                        let cur_fit = if let Some((lw, lh)) = svg_dims {
                                            let (vp_w, vp_h) = lightbox_viewport_dims(
                                                lb,
                                                canvas_vp_w,
                                                canvas_vp_h,
                                            );
                                            compute_lightbox_fit_scale(vp_w, vp_h, lw, lh)
                                        } else {
                                            1.0
                                        };
                                        lb.set_one_to_one_with_fit(cur_fit);
                                    }),
                                    window,
                                    cx,
                                );
                            })
                        })
                        .child(
                            Button::new("mermaid-lightbox-close")
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::X)
                                .tooltip("关闭大图预览 (Esc)")
                                .on_click(move |_, window, cx| {
                                    LIGHTBOX_DRAGGING_HINT.set(false);
                                    cls_btn(window, cx);
                                }),
                        ),
                ),
        )
        .child(body_el);

    let backdrop = div()
        .id("mermaid-lightbox-backdrop")
        .occlude()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(tokens.modal_backdrop)
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            LIGHTBOX_DRAGGING_HINT.set(false);
            cls_backdrop(window, cx);
        })
        .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
            if !LIGHTBOX_DRAGGING_HINT.get() {
                return;
            }
            if !event.dragging() {
                LIGHTBOX_DRAGGING_HINT.set(false);
                upd_move(
                    Box::new(|lb| {
                        lb.dragging = false;
                        lb.drag_last_pos = None;
                    }),
                    window,
                    cx,
                );
                return;
            }
            let pos = event.position;
            upd_move(
                Box::new(move |lb| {
                    if lb.dragging {
                        if let Some(last) = lb.drag_last_pos {
                            let dx = f32::from(pos.x - last.x);
                            let dy = f32::from(pos.y - last.y);
                            if let Some((lw, lh)) = svg_dims {
                                let (vp_w, vp_h) = lightbox_viewport_dims(lb, est_vp_w, est_vp_h);
                                let s = lb.effective_scale(vp_w, vp_h, lw, lh);
                                let dw = (lw * s).max(1.0);
                                let dh = (lh * s).max(1.0);
                                let (bx, by) = clamp_pan(lb.pan_x, lb.pan_y, dw, dh, vp_w, vp_h);
                                let (nx, ny) = clamp_pan(bx + dx, by + dy, dw, dh, vp_w, vp_h);
                                lb.pan_x = nx;
                                lb.pan_y = ny;
                            } else {
                                lb.pan_x += dx;
                                lb.pan_y += dy;
                            }
                        }
                        lb.drag_last_pos = Some(pos);
                    }
                }),
                window,
                cx,
            );
        })
        .on_mouse_up(MouseButton::Left, move |_, window, cx| {
            if !LIGHTBOX_DRAGGING_HINT.get() {
                return;
            }
            LIGHTBOX_DRAGGING_HINT.set(false);
            upd_up(
                Box::new(|lb| {
                    lb.dragging = false;
                    lb.drag_last_pos = None;
                }),
                window,
                cx,
            );
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            if !LIGHTBOX_DRAGGING_HINT.get() {
                return;
            }
            LIGHTBOX_DRAGGING_HINT.set(false);
            upd_up_out(
                Box::new(|lb| {
                    lb.dragging = false;
                    lb.drag_last_pos = None;
                }),
                window,
                cx,
            );
        })
        .child(card);

    deferred(backdrop).with_priority(12).into_any_element()
}

/// 纯 Rust 离线 Mermaid 块级渲染插件（解析失败自动回退为原始代码块）
pub struct MermaidPlugin {
    is_dark: bool,
    host_id: SharedString,
}

impl MermaidPlugin {
    #[allow(dead_code)]
    pub fn new(is_dark: bool) -> Self {
        Self {
            is_dark,
            host_id: SharedString::from("default"),
        }
    }

    pub fn new_for_host(is_dark: bool, host_id: impl Into<SharedString>) -> Self {
        Self {
            is_dark,
            host_id: host_id.into(),
        }
    }
}

impl MarkdownPlugin for MermaidPlugin {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        NODE_NAME
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Code(code) = node else {
            return None;
        };
        let is_mermaid = code
            .lang
            .as_deref()
            .is_some_and(|l| l.trim().eq_ignore_ascii_case("mermaid"));
        if !is_mermaid {
            return None;
        }
        render_mermaid_svg_cached(&code.value, self.is_dark)?;
        let doc_byte_offset =
            cx.offset() + code.position.as_ref().map(|p| p.start.offset).unwrap_or(0);

        Some(
            MarkdownNode::new(
                NODE_NAME,
                MermaidDiagramData {
                    source: code.value.clone(),
                    doc_byte_offset,
                },
            )
            .text(code.value.clone())
            .markdown(cx.node_source(node).unwrap_or(code.value.as_str())),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let data = node
            .data::<MermaidDiagramData>()
            .expect("mermaid node data");
        let theme = cx.theme();
        let is_dark = theme.mode.is_dark();
        let hidpi_scale = window.scale_factor();

        let (effective_dark, svg_entry) =
            if let Some(entry) = render_mermaid_svg_cached(&data.source, is_dark) {
                (is_dark, Some(entry))
            } else if self.is_dark != is_dark {
                (
                    self.is_dark,
                    render_mermaid_svg_cached(&data.source, self.is_dark),
                )
            } else {
                (is_dark, None)
            };

        let Some(svg_entry) = svg_entry else {
            return v_flex()
                .w_full()
                .my_2()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(data.source.clone())
                .into_any_element();
        };

        let logical_w = svg_entry.logical_width;
        let logical_h = svg_entry.logical_height;
        let source_hash = hash_source(&data.source);
        let window_id = window.window_handle().window_id();
        let instance_key = hash_instance_key(
            window_id,
            self.host_id.as_ref(),
            data.doc_byte_offset,
            source_hash,
        );
        let host_width_key = hash_host_width_key(window_id, self.host_id.as_ref());
        register_mermaid_host_index(
            self.host_id.as_ref(),
            instance_key,
            host_width_key,
            source_hash,
        );

        let mode = get_view_mode(instance_key);
        let est_container_w = (f32::from(window.viewport_size().width) * 0.45).max(320.0);
        let container_w = get_container_width(instance_key)
            .or_else(|| get_container_width(host_width_key))
            .unwrap_or(est_container_w);

        let display_scale = match mode {
            MermaidViewMode::Fit => {
                if container_w > 1.0 && logical_w > container_w {
                    (container_w / logical_w).clamp(INLINE_FIT_MIN_SCALE, 1.0)
                } else {
                    1.0
                }
            }
            MermaidViewMode::Scale(scale) => scale.clamp(ZOOM_MIN_SCALE, ZOOM_MAX_SCALE),
        };
        let display_pct = (display_scale * 100.0)
            .round()
            .clamp(1.0, ZOOM_MAX_PCT as f32) as u16;

        let (out_w, out_h) =
            compute_mermaid_target_pixels(logical_w, logical_h, display_scale, hidpi_scale);
        let render_key = crate::image_cache::MermaidRenderKey {
            source_hash,
            is_dark: effective_dark,
            out_w,
            out_h,
        };
        let image_source = crate::image_cache::mermaid_image_source(
            render_key,
            svg_entry.svg_bytes.clone(),
            false,
        );

        let disp_w = (logical_w * display_scale).max(1.0);
        let disp_h = (logical_h * display_scale).max(1.0);

        let card_bg = if is_dark {
            theme.secondary.opacity(0.35)
        } else {
            theme.background
        };

        let scale_readout = match mode {
            MermaidViewMode::Fit => format!("Fit · {display_pct}%"),
            MermaidViewMode::Scale(_) => format!("{display_pct}%"),
        };

        let is_fit = matches!(mode, MermaidViewMode::Fit);
        let is_one_to_one = matches!(mode, MermaidViewMode::Scale(s) if (s - 1.0).abs() <= 0.005);
        let src_for_lightbox = data.source.clone();

        let scroll_handle = get_or_create_inline_scroll_handle(instance_key);
        let max_off = scroll_handle.max_offset();
        let can_pan = max_off.x > px(0.5) || max_off.y > px(0.5);
        let is_dragging = MERMAID_INLINE_DRAG_STATE.with(|cell| {
            cell.borrow()
                .as_ref()
                .is_some_and(|d| d.instance_key == instance_key)
        });
        let drag_handle = scroll_handle.clone();

        v_flex()
            .w_full()
            .my_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(card_bg)
            .overflow_hidden()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.6))
                    .bg(theme.muted.opacity(0.45))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.muted_foreground)
                                    .child("Mermaid 图表"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground.opacity(0.8))
                                    .child(format!("{logical_w:.0}×{logical_h:.0}")),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .flex_wrap()
                            .child(
                                Button::new(SharedString::from(format!(
                                    "mermaid-zoom-out-{instance_key:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Minus)
                                .disabled(display_scale <= ZOOM_MIN_SCALE + 0.001)
                                .tooltip("缩小 (⌘/Ctrl + 滚轮向下)")
                                .on_click(move |_, window, _| {
                                    let next = step_zoom_out_scale(display_scale, ZOOM_MIN_SCALE);
                                    set_view_mode(instance_key, MermaidViewMode::Scale(next));
                                    window.refresh();
                                }),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(scale_readout),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "mermaid-zoom-in-{instance_key:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .disabled(display_scale >= ZOOM_MAX_SCALE - 0.001)
                                .tooltip("放大 (⌘/Ctrl + 滚轮向上)")
                                .on_click(move |_, window, _| {
                                    let next = step_zoom_in_scale(display_scale);
                                    set_view_mode(instance_key, MermaidViewMode::Scale(next));
                                    window.refresh();
                                }),
                            )
                            .child({
                                let btn = Button::new(SharedString::from(format!(
                                    "mermaid-fit-{instance_key:x}"
                                )))
                                .compact()
                                .with_size(Size::XSmall)
                                .label("Fit")
                                .tooltip("适应容器宽度");
                                if is_fit { btn.secondary() } else { btn.ghost() }.on_click(
                                    move |_, window, _| {
                                        set_view_mode(instance_key, MermaidViewMode::Fit);
                                        window.refresh();
                                    },
                                )
                            })
                            .child({
                                let btn = Button::new(SharedString::from(format!(
                                    "mermaid-one-to-one-{instance_key:x}"
                                )))
                                .compact()
                                .with_size(Size::XSmall)
                                .label("1:1")
                                .tooltip("原始 1:1 尺寸 (100%)");
                                if is_one_to_one {
                                    btn.secondary()
                                } else {
                                    btn.ghost()
                                }
                                .on_click(move |_, window, _| {
                                    set_view_mode(instance_key, MermaidViewMode::Scale(1.0));
                                    window.refresh();
                                })
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "mermaid-fullscreen-{instance_key:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Maximize2)
                                .label("全屏查看")
                                .tooltip("在全屏 Lightbox 中查看大图")
                                .on_click(
                                    move |_, window, cx| {
                                        let cb = cx
                                            .try_global::<MermaidLightboxTrigger>()
                                            .map(|t| t.0.clone());
                                        if let Some(cb) = cb {
                                            cb(src_for_lightbox.clone(), window, cx);
                                        }
                                    },
                                ),
                            ),
                    ),
            )
            .child(
                div().w_full().px_3().child(
                    canvas(
                        move |bounds, window, _| {
                            let measured_w = f32::from(bounds.size.width);
                            if measured_w > 1.0 {
                                let _ =
                                    update_container_width_if_changed(host_width_key, measured_w);
                                if update_container_width_if_changed(instance_key, measured_w) {
                                    window.refresh();
                                }
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .w_full()
                    .h(px(0.)),
                ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("mermaid-view-{instance_key:x}")))
                    .w_full()
                    .max_h(px(560.))
                    .overflow_scroll()
                    .track_scroll(&scroll_handle)
                    .when(can_pan, |el| {
                        el.cursor(if is_dragging {
                            CursorStyle::ClosedHand
                        } else {
                            CursorStyle::OpenHand
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                MERMAID_INLINE_DRAG_STATE.with(|cell| {
                                    *cell.borrow_mut() = Some(InlineMermaidDrag {
                                        instance_key,
                                        scroll_handle: drag_handle.clone(),
                                        last_pos: event.position,
                                    });
                                });
                                window.refresh();
                            },
                        )
                    })
                    .on_mouse_move(|event: &MouseMoveEvent, window, cx| {
                        if handle_inline_mermaid_mouse_move(event, window) {
                            cx.stop_propagation();
                        }
                    })
                    .on_mouse_up(MouseButton::Left, |_, window, cx| {
                        if end_inline_mermaid_drag(window) {
                            cx.stop_propagation();
                        }
                    })
                    .on_mouse_up_out(MouseButton::Left, |_, window, cx| {
                        if end_inline_mermaid_drag(window) {
                            cx.stop_propagation();
                        }
                    })
                    .p_3()
                    .on_scroll(move |event: &ScrollEvent, window, cx| {
                        if event.modifiers.platform || event.modifiers.control {
                            let (_, dy) = scroll_delta_xy(event);
                            if dy.abs() > 0.01 {
                                let cur_scale = match get_view_mode(instance_key) {
                                    MermaidViewMode::Fit => display_scale,
                                    MermaidViewMode::Scale(s) => s,
                                };
                                let next_scale =
                                    compute_zoom_scale_from_scroll(cur_scale, dy, ZOOM_MIN_SCALE);
                                set_view_mode(instance_key, MermaidViewMode::Scale(next_scale));
                                window.refresh();
                            }
                            cx.stop_propagation();
                        }
                    })
                    .child(img(image_source).w(px(disp_w)).h(px(disp_h)).flex_shrink_0()),
            )
            .into_any_element()
    }
}
