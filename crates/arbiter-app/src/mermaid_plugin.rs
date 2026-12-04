use std::collections::HashMap;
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
const MAX_SVG_CACHE_ENTRIES: usize = 128;
const MAX_RASTER_CACHE_ENTRIES: usize = 256;
const MAX_VIEW_STATE_ENTRIES: usize = 512;
const MAX_RASTER_PIXEL_SIDE: f32 = 4096.0;
const ZOOM_MIN_PCT: u16 = 25;
const ZOOM_MAX_PCT: u16 = 400;
const ZOOM_STEPS: &[u16] = &[25, 33, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400];
const RASTER_BUCKETS: &[u16] = &[
    25, 33, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400, 500, 600, 800,
];
const CJK_FONT_STACK: &str = "\"PingFang SC\", \"Hiragino Sans GB\", \"Microsoft YaHei\", \"Noto Sans CJK SC\", Inter, system-ui, sans-serif";

#[derive(Debug, Clone, PartialEq)]
struct MermaidDiagramData {
    source: String,
}

#[derive(Clone)]
struct CachedMermaidSvg {
    raw_svg: String,
    logical_width: f32,
    logical_height: f32,
}

/// Mermaid 预览卡片缩放模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidViewMode {
    Fit,
    Scale(u16),
}

static MERMAID_SVG_CACHE: OnceLock<Mutex<HashMap<(u64, bool), Option<CachedMermaidSvg>>>> =
    OnceLock::new();
static MERMAID_RASTER_CACHE: OnceLock<Mutex<HashMap<(u64, bool, u16), Arc<Image>>>> =
    OnceLock::new();
static MERMAID_VIEW_STATES: OnceLock<Mutex<HashMap<u64, MermaidViewMode>>> = OnceLock::new();
static MERMAID_CONTAINER_WIDTHS: OnceLock<Mutex<HashMap<u64, f32>>> = OnceLock::new();

fn hash_source(source: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

fn step_zoom_in(current_pct: u16) -> u16 {
    ZOOM_STEPS
        .iter()
        .copied()
        .find(|&step| step > current_pct)
        .unwrap_or(ZOOM_MAX_PCT)
}

fn step_zoom_out(current_pct: u16) -> u16 {
    ZOOM_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&step| step < current_pct)
        .unwrap_or(ZOOM_MIN_PCT)
}

fn compute_zoom_pct_from_scroll(current_pct: u16, delta_y: f32) -> u16 {
    let factor = 1.0 + (delta_y * 0.005).clamp(-0.30, 0.30);
    let raw = (current_pct as f32) * factor;
    let next = if delta_y > 0.0 {
        raw.ceil().max((current_pct as f32) + 1.0)
    } else {
        raw.floor().min((current_pct as f32) - 1.0)
    };
    next.clamp(ZOOM_MIN_PCT as f32, ZOOM_MAX_PCT as f32) as u16
}

fn scroll_delta_y(event: &ScrollEvent) -> f32 {
    match event.delta {
        ScrollDelta::Lines(p) => p.y * 24.0,
        ScrollDelta::Pixels(p) => f32::from(p.y),
    }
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

/// 仅修改根 `<svg ...>` 开标签内的 width/height 属性（保留 viewBox）实现按目标倍率高清矢量栅格化
fn scale_root_svg_dimensions(svg: &str, width: f32, height: f32) -> String {
    let Some(svg_pos) = svg.find("<svg") else {
        return svg.to_string();
    };
    let Some(rel_end) = svg[svg_pos..].find('>') else {
        return svg.to_string();
    };
    let tag_end = svg_pos + rel_end;
    let mut open_tag = svg[svg_pos..tag_end].to_string();
    open_tag = replace_svg_attr(&open_tag, "width", &format!("{width:.1}"));
    open_tag = replace_svg_attr(&open_tag, "height", &format!("{height:.1}"));

    let mut out = String::with_capacity(svg.len() + 32);
    out.push_str(&svg[..svg_pos]);
    out.push_str(&open_tag);
    out.push_str(&svg[tag_end..]);
    out
}

fn replace_svg_attr(tag: &str, attr_name: &str, new_val: &str) -> String {
    let needle = format!(" {attr_name}=\"");
    if let Some(start) = tag.find(&needle) {
        let val_start = start + needle.len();
        if let Some(rel_quote) = tag[val_start..].find('"') {
            let val_end = val_start + rel_quote;
            let mut out = String::with_capacity(tag.len());
            out.push_str(&tag[..val_start]);
            out.push_str(new_val);
            out.push_str(&tag[val_end..]);
            return out;
        }
    }
    format!("{tag} {attr_name}=\"{new_val}\"")
}

fn render_mermaid_svg_cached(source: &str, is_dark: bool) -> Option<CachedMermaidSvg> {
    let key = (hash_source(source), is_dark);
    let cache = MERMAID_SVG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }

    let rendered = render_mermaid_to_svg(source, is_dark);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_SVG_CACHE_ENTRIES {
            guard.clear();
        }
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

    Some(CachedMermaidSvg {
        raw_svg: svg,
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
    let raw_pct = (safe_display * safe_hidpi * 100.0).clamp(25.0, 800.0).ceil() as u16;
    RASTER_BUCKETS
        .iter()
        .copied()
        .find(|&bucket| bucket >= raw_pct)
        .unwrap_or(800)
}

/// 按显示缩放倍率与 HiDPI 倍率分档重栅格化 Mermaid SVG（单边严格夹紧 4096px 防 OOM）
pub fn render_mermaid_raster(
    source: &str,
    is_dark: bool,
    display_scale: f32,
    hidpi_scale: f32,
) -> Option<(Arc<Image>, f32, f32)> {
    let svg_entry = render_mermaid_svg_cached(source, is_dark)?;
    let source_hash = hash_source(source);
    let scale_bucket_pct = quantize_raster_bucket(display_scale, hidpi_scale);
    let key = (source_hash, is_dark, scale_bucket_pct);

    let cache = MERMAID_RASTER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Some((
            hit.clone(),
            svg_entry.logical_width,
            svg_entry.logical_height,
        ));
    }

    let bucket_scale = (scale_bucket_pct as f32) / 100.0;
    let mut raster_w = svg_entry.logical_width * bucket_scale;
    let mut raster_h = svg_entry.logical_height * bucket_scale;
    let max_side = raster_w.max(raster_h);
    if max_side > MAX_RASTER_PIXEL_SIDE {
        let clamp_ratio = MAX_RASTER_PIXEL_SIDE / max_side;
        raster_w *= clamp_ratio;
        raster_h *= clamp_ratio;
    }
    raster_w = raster_w.max(1.0);
    raster_h = raster_h.max(1.0);

    let scaled_svg = scale_root_svg_dimensions(&svg_entry.raw_svg, raster_w, raster_h);
    let image = Arc::new(Image::from_bytes(ImageFormat::Svg, scaled_svg.into_bytes()));

    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_RASTER_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, image.clone());
    }

    Some((image, svg_entry.logical_width, svg_entry.logical_height))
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
    pub scale_pct: u16,
    pub pan_x: f32,
    pub pan_y: f32,
    pub dragging: bool,
    pub drag_last_pos: Option<Point<Pixels>>,
}

#[allow(dead_code)]
impl MermaidLightboxState {
    pub fn new(source: String) -> Self {
        Self {
            source,
            fit_mode: true,
            scale_pct: 100,
            pan_x: 0.0,
            pan_y: 0.0,
            dragging: false,
            drag_last_pos: None,
        }
    }

    pub fn zoom_in(&mut self) {
        self.fit_mode = false;
        self.scale_pct = step_zoom_in(self.scale_pct);
    }

    pub fn zoom_out(&mut self) {
        self.fit_mode = false;
        self.scale_pct = step_zoom_out(self.scale_pct);
    }

    pub fn zoom_in_from(&mut self, current_pct: u16) {
        let base = if self.fit_mode {
            current_pct
        } else {
            self.scale_pct
        };
        self.fit_mode = false;
        self.scale_pct = step_zoom_in(base);
    }

    pub fn zoom_out_from(&mut self, current_pct: u16) {
        let base = if self.fit_mode {
            current_pct
        } else {
            self.scale_pct
        };
        self.fit_mode = false;
        self.scale_pct = step_zoom_out(base);
    }

    pub fn zoom_by_scroll(&mut self, current_pct: u16, delta_y: f32) {
        let base = if self.fit_mode {
            current_pct
        } else {
            self.scale_pct
        };
        self.fit_mode = false;
        self.scale_pct = compute_zoom_pct_from_scroll(base, delta_y);
    }

    pub fn set_fit(&mut self) {
        self.fit_mode = true;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.dragging = false;
        self.drag_last_pos = None;
    }

    pub fn set_one_to_one(&mut self) {
        self.fit_mode = false;
        self.scale_pct = 100;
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
        if !self.fit_mode {
            return (self.scale_pct.clamp(ZOOM_MIN_PCT, ZOOM_MAX_PCT) as f32) / 100.0;
        }
        if viewport_w <= 0.0 || viewport_h <= 0.0 || logical_w <= 0.0 || logical_h <= 0.0 {
            return 1.0;
        }
        let sx = viewport_w / logical_w;
        let sy = viewport_h / logical_h;
        sx.min(sy).clamp(0.25, 4.0)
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
    let tokens = UiTokens::from_theme(theme);
    let is_dark = theme.mode.is_dark();
    let hidpi_scale = window.scale_factor();
    let vp = window.viewport_size();
    let card_w = (f32::from(vp.width) * 0.92).max(480.0);
    let card_h = (f32::from(vp.height) * 0.90).max(360.0);
    let canvas_vp_w = (card_w - 32.0).max(200.0);
    let canvas_vp_h = (card_h - 80.0).max(200.0);

    let effective_dark = if render_mermaid_svg_cached(&lightbox.source, is_dark).is_some() {
        is_dark
    } else {
        !is_dark
    };
    let svg_opt = render_mermaid_svg_cached(&lightbox.source, effective_dark);

    let on_update: Arc<dyn Fn(Box<dyn FnOnce(&mut MermaidLightboxState)>, &mut Window, &mut App)> =
        Arc::new(on_update);
    let on_close: Arc<dyn Fn(&mut Window, &mut App)> = Arc::new(on_close);

    let (eff_pct, dim_text, body_el): (u16, String, AnyElement) = if let Some(svg_entry) = svg_opt {
        let logical_w = svg_entry.logical_width;
        let logical_h = svg_entry.logical_height;
        let eff_scale = lightbox.effective_scale(canvas_vp_w, canvas_vp_h, logical_w, logical_h);
        let eff_pct = (eff_scale * 100.0)
            .round()
            .clamp(ZOOM_MIN_PCT as f32, ZOOM_MAX_PCT as f32) as u16;
        let dim_text = format!("{logical_w:.0}×{logical_h:.0}");

        if let Some((image, _, _)) =
            render_mermaid_raster(&lightbox.source, effective_dark, eff_scale, hidpi_scale)
        {
            let disp_w = (logical_w * eff_scale).max(1.0);
            let disp_h = (logical_h * eff_scale).max(1.0);
            let pan_x = lightbox.pan_x;
            let pan_y = lightbox.pan_y;
            let cursor = if lightbox.dragging {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            };
            let upd_down = on_update.clone();
            let upd_scroll = on_update.clone();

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
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let pos = event.position;
                    upd_down(
                        Box::new(move |lb| {
                            lb.dragging = true;
                            lb.drag_last_pos = Some(pos);
                        }),
                        window,
                        cx,
                    );
                })
                .on_scroll(move |event: &ScrollEvent, window, cx| {
                    if event.modifiers.platform || event.modifiers.control {
                        let dy = scroll_delta_y(event);
                        if dy.abs() > 0.01 {
                            upd_scroll(
                                Box::new(move |lb| {
                                    lb.zoom_by_scroll(eff_pct, dy);
                                }),
                                window,
                                cx,
                            );
                        }
                    }
                    cx.stop_propagation();
                })
                .child(
                    img(image)
                        .relative()
                        .left(px(pan_x))
                        .top(px(pan_y))
                        .w(px(disp_w))
                        .h(px(disp_h))
                        .flex_shrink_0(),
                )
                .into_any_element();

            (eff_pct, dim_text, canvas_el)
        } else {
            let fallback = div()
                .id("mermaid-lightbox-fallback-raster")
                .flex_1()
                .w_full()
                .p_4()
                .overflow_scroll()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(lightbox.source.clone())
                .into_any_element();
            (eff_pct, dim_text, fallback)
        }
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
        (100, String::new(), fallback)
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
    let cls_btn = on_close.clone();
    let cls_backdrop = on_close;

    let is_fit = lightbox.fit_mode;
    let is_one_to_one = !lightbox.fit_mode && lightbox.scale_pct == 100;

    let card = v_flex()
        .id("mermaid-lightbox-card")
        .relative()
        .occlude()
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
                                .child("左键拖拽平移 · ⌘/Ctrl + 滚轮缩放 · Esc 关闭"),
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
                                .disabled(eff_pct <= ZOOM_MIN_PCT)
                                .tooltip("缩小 (⌘/Ctrl + 滚轮向下)")
                                .on_click(move |_, window, cx| {
                                    upd_out(
                                        Box::new(move |lb| lb.zoom_out_from(eff_pct)),
                                        window,
                                        cx,
                                    );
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
                                .disabled(eff_pct >= ZOOM_MAX_PCT)
                                .tooltip("放大 (⌘/Ctrl + 滚轮向上)")
                                .on_click(move |_, window, cx| {
                                    upd_in(
                                        Box::new(move |lb| lb.zoom_in_from(eff_pct)),
                                        window,
                                        cx,
                                    );
                                }),
                        )
                        .child({
                            let btn = Button::new("mermaid-lightbox-fit")
                                .compact()
                                .with_size(Size::XSmall)
                                .label("Fit")
                                .tooltip("适应窗口并复位平移");
                            if is_fit {
                                btn.secondary()
                            } else {
                                btn.ghost()
                            }
                            .on_click(move |_, window, cx| {
                                upd_fit(Box::new(|lb| lb.set_fit()), window, cx);
                            })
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
                                upd_one(Box::new(|lb| lb.set_one_to_one()), window, cx);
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
            cls_backdrop(window, cx);
        })
        .when(lightbox.dragging, |el| {
            let upd_move = on_update.clone();
            let upd_up = on_update.clone();
            el.on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                if !event.dragging() {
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
                                lb.pan_x += f32::from(pos.x - last.x);
                                lb.pan_y += f32::from(pos.y - last.y);
                            }
                            lb.drag_last_pos = Some(pos);
                        }
                    }),
                    window,
                    cx,
                );
            })
            .on_mouse_up(MouseButton::Left, move |_, window, cx| {
                upd_up(
                    Box::new(|lb| {
                        lb.dragging = false;
                        lb.drag_last_pos = None;
                    }),
                    window,
                    cx,
                );
            })
        })
        .child(card);

    deferred(backdrop).with_priority(12).into_any_element()
}

/// 纯 Rust 离线 Mermaid 块级渲染插件（解析失败自动回退为原始代码块）
pub struct MermaidPlugin {
    is_dark: bool,
}

impl MermaidPlugin {
    pub fn new(is_dark: bool) -> Self {
        Self { is_dark }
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

        Some(
            MarkdownNode::new(
                NODE_NAME,
                MermaidDiagramData {
                    source: code.value.clone(),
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

        let effective_dark = if render_mermaid_svg_cached(&data.source, is_dark).is_some() {
            is_dark
        } else {
            self.is_dark
        };
        let svg_entry = render_mermaid_svg_cached(&data.source, effective_dark);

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
        let id_hash = hash_source(&data.source);
        let mode = get_view_mode(id_hash);
        let container_w = get_container_width(id_hash);

        let display_scale = match mode {
            MermaidViewMode::Fit => match container_w {
                Some(cw) if cw > 1.0 && logical_w > cw => (cw / logical_w).clamp(0.25, 1.0),
                _ => 1.0,
            },
            MermaidViewMode::Scale(pct) => (pct.clamp(ZOOM_MIN_PCT, ZOOM_MAX_PCT) as f32) / 100.0,
        };
        let display_pct = (display_scale * 100.0)
            .round()
            .clamp(ZOOM_MIN_PCT as f32, ZOOM_MAX_PCT as f32) as u16;

        let Some((image, _, _)) =
            render_mermaid_raster(&data.source, effective_dark, display_scale, hidpi_scale)
        else {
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
        let is_one_to_one = matches!(mode, MermaidViewMode::Scale(100));
        let src_for_lightbox = data.source.clone();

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
                                    "mermaid-zoom-out-{id_hash:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Minus)
                                .disabled(display_pct <= ZOOM_MIN_PCT)
                                .tooltip("缩小 (⌘/Ctrl + 滚轮向下)")
                                .on_click(move |_, window, _| {
                                    let next = step_zoom_out(display_pct);
                                    set_view_mode(id_hash, MermaidViewMode::Scale(next));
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
                                    "mermaid-zoom-in-{id_hash:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Plus)
                                .disabled(display_pct >= ZOOM_MAX_PCT)
                                .tooltip("放大 (⌘/Ctrl + 滚轮向上)")
                                .on_click(move |_, window, _| {
                                    let next = step_zoom_in(display_pct);
                                    set_view_mode(id_hash, MermaidViewMode::Scale(next));
                                    window.refresh();
                                }),
                            )
                            .child({
                                let btn = Button::new(SharedString::from(format!(
                                    "mermaid-fit-{id_hash:x}"
                                )))
                                .compact()
                                .with_size(Size::XSmall)
                                .label("Fit")
                                .tooltip("适应容器宽度");
                                if is_fit {
                                    btn.secondary()
                                } else {
                                    btn.ghost()
                                }
                                .on_click(move |_, window, _| {
                                    set_view_mode(id_hash, MermaidViewMode::Fit);
                                    window.refresh();
                                })
                            })
                            .child({
                                let btn = Button::new(SharedString::from(format!(
                                    "mermaid-one-to-one-{id_hash:x}"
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
                                    set_view_mode(id_hash, MermaidViewMode::Scale(100));
                                    window.refresh();
                                })
                            })
                            .child(
                                Button::new(SharedString::from(format!(
                                    "mermaid-fullscreen-{id_hash:x}"
                                )))
                                .ghost()
                                .compact()
                                .with_size(Size::XSmall)
                                .icon(LucideIcon::Maximize2)
                                .label("全屏查看")
                                .tooltip("在全屏 Lightbox 中查看大图")
                                .on_click(move |_, window, cx| {
                                    let cb = cx
                                        .try_global::<MermaidLightboxTrigger>()
                                        .map(|t| t.0.clone());
                                    if let Some(cb) = cb {
                                        cb(src_for_lightbox.clone(), window, cx);
                                    }
                                }),
                            ),
                    ),
            )
            .child(
                div().w_full().px_3().child(
                    canvas(
                        move |bounds, window, _| {
                            let measured_w = f32::from(bounds.size.width);
                            if measured_w > 1.0
                                && update_container_width_if_changed(id_hash, measured_w)
                            {
                                window.refresh();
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
                    .id(SharedString::from(format!("mermaid-view-{id_hash:x}")))
                    .w_full()
                    .max_h(px(560.))
                    .overflow_scroll()
                    .p_3()
                    .on_scroll(move |event: &ScrollEvent, window, cx| {
                        if event.modifiers.platform || event.modifiers.control {
                            let dy = scroll_delta_y(event);
                            if dy.abs() > 0.01 {
                                let next_pct = compute_zoom_pct_from_scroll(display_pct, dy);
                                set_view_mode(id_hash, MermaidViewMode::Scale(next_pct));
                                window.refresh();
                            }
                            cx.stop_propagation();
                        }
                    })
                    .child(img(image).w(px(disp_w)).h(px(disp_h)).flex_shrink_0()),
            )
            .into_any_element()
    }
}
