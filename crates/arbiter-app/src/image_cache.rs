use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use gpui_kit::*;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageReader};

pub const MAX_APP_IMAGE_CACHE_ENTRIES: usize = 64;
pub const MAX_APP_IMAGE_CACHE_BYTES: usize = 96 * 1024 * 1024;
pub const MAX_THUMBNAIL_CACHE_ENTRIES: usize = 128;
pub const MAX_THUMBNAIL_CACHE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_MERMAID_CACHE_ENTRIES: usize = 24;
pub const MAX_MERMAID_CACHE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_MERMAID_FAILED_ENTRIES: usize = 32;

static PENDING_DROP_IMAGES: LazyLock<Mutex<Vec<Arc<RenderImage>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

static THUMBNAIL_CACHE: LazyLock<Mutex<ThumbnailCacheState>> =
    LazyLock::new(|| Mutex::new(ThumbnailCacheState::new()));

static MERMAID_RENDER_CACHE: LazyLock<Mutex<MermaidRenderCacheState>> =
    LazyLock::new(|| Mutex::new(MermaidRenderCacheState::new()));

fn render_image_estimated_bytes(img: &RenderImage) -> usize {
    let mut cpu_bytes: usize = 0;
    for frame_idx in 0..img.frame_count() {
        let size = img.size(frame_idx);
        let w = size.width.0.max(0) as usize;
        let h = size.height.0.max(0) as usize;
        cpu_bytes = cpu_bytes.saturating_add(w.saturating_mul(h).saturating_mul(4));
    }
    cpu_bytes.saturating_mul(2)
}

/// 批量将已淘汰或待销毁的 `RenderImage` 压入延迟释放队列。
/// 返回队列是否由空变为非空。
pub fn enqueue_drop_images<I: IntoIterator<Item = Arc<RenderImage>>>(imgs: I) -> bool {
    let mut queue = PENDING_DROP_IMAGES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let was_empty = queue.is_empty();
    queue.extend(imgs);
    was_empty && !queue.is_empty()
}

/// 在下一帧渲染入口持 `Some(window)` 统一释放全部待销毁纹理，避免同帧 `MetalAtlas` 覆写。
pub fn flush_all_pending_image_drops(window: &mut Window, cx: &mut App) {
    let drops = {
        let mut queue = PENDING_DROP_IMAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if queue.is_empty() {
            return;
        }
        std::mem::take(&mut *queue)
    };
    for img in drops {
        cx.drop_image(img, Some(window));
    }
}

/// 在应用根视图释放回调中清理全部全局图片/缩略图/Mermaid 缓存并释放剩余纹理。
pub fn release_all_global_caches_on_app_drop(cx: &mut App) {
    clear_thumbnail_cache();
    crate::mermaid_plugin::clear_all_mermaid_inline_and_render_caches();
    let drops = {
        let mut queue = PENDING_DROP_IMAGES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *queue)
    };
    for img in drops {
        cx.drop_image(img, None);
    }
}

struct BoundedLruEntry {
    item: ImageCacheItem,
    path: Option<PathBuf>,
    estimated_bytes: usize,
    last_used_seq: u64,
}

/// 全应用有界 LRU `ImageCache`（上限 64 条 / 96 MB）。
pub struct BoundedLruImageCache {
    entries: HashMap<u64, BoundedLruEntry>,
    lru_order: VecDeque<(u64, u64)>,
    total_bytes: usize,
    next_seq: u64,
}

impl BoundedLruImageCache {
    /// 创建挂载于根壳层与模态弹层的有界 LRU `ImageCache`。
    pub fn new(cx: &mut App) -> Entity<Self> {
        let entity = cx.new(|_| Self {
            entries: HashMap::new(),
            lru_order: VecDeque::new(),
            total_bytes: 0,
            next_seq: 0,
        });
        cx.observe_release(&entity, |cache, cx| {
            cache.lru_order.clear();
            cache.total_bytes = 0;
            for (_, entry) in cache.entries.drain() {
                if let Some(Ok(img)) = entry.item.get() {
                    cx.drop_image(img, None);
                }
            }
            release_all_global_caches_on_app_drop(cx);
        })
        .detach();
        entity
    }

    /// 按磁盘路径主动淘汰缓存条目，并将已加载的纹理压入延迟释放队列。
    pub fn evict_path(&mut self, path: &Path) {
        let keys_to_remove: Vec<u64> = self
            .entries
            .iter()
            .filter_map(|(k, entry)| (entry.path.as_deref() == Some(path)).then_some(*k))
            .collect();
        if keys_to_remove.is_empty() {
            return;
        }
        let mut evicted = Vec::new();
        for key in keys_to_remove {
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.estimated_bytes);
                if let Some(Ok(img)) = entry.item.get() {
                    evicted.push(img);
                }
            }
        }
        self.lru_order.retain(|(k, seq)| {
            self.entries
                .get(k)
                .is_some_and(|entry| entry.last_used_seq == *seq)
        });
        if !evicted.is_empty() {
            enqueue_drop_images(evicted);
        }
    }

    /// 清空全部缓存条目，并将已加载的纹理压入延迟释放队列。
    pub fn clear(&mut self) {
        self.lru_order.clear();
        self.total_bytes = 0;
        let mut evicted = Vec::new();
        for (_, entry) in self.entries.drain() {
            if let Some(Ok(img)) = entry.item.get() {
                evicted.push(img);
            }
        }
        if !evicted.is_empty() {
            enqueue_drop_images(evicted);
        }
    }

    fn evict_over_budget(&mut self, protect_key: u64) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_APP_IMAGE_CACHE_ENTRIES
            || self.total_bytes > MAX_APP_IMAGE_CACHE_BYTES
        {
            let Some((key, seq)) = self.lru_order.pop_front() else {
                break;
            };
            let Some(is_current) = self.entries.get(&key).map(|e| e.last_used_seq == seq) else {
                continue;
            };
            if !is_current {
                continue;
            }
            if key == protect_key {
                self.lru_order.push_back((key, seq));
                break;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.estimated_bytes);
                if let Some(Ok(img)) = entry.item.get() {
                    evicted.push(img);
                }
            }
        }
        evicted
    }
}

impl ImageCache for BoundedLruImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<std::result::Result<Arc<RenderImage>, ImageCacheError>> {
        let key = hash(resource);
        let path = match resource {
            Resource::Path(p) => Some(p.to_path_buf()),
            _ => None,
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used_seq = seq;
        } else {
            let item = ImageCacheItem::new(resource, cx);
            self.entries.insert(
                key,
                BoundedLruEntry {
                    item,
                    path,
                    estimated_bytes: 0,
                    last_used_seq: seq,
                },
            );
        }
        self.lru_order.push_back((key, seq));
        if self.lru_order.len() > MAX_APP_IMAGE_CACHE_ENTRIES * 8 {
            self.lru_order.retain(|(k, s)| {
                self.entries
                    .get(k)
                    .is_some_and(|entry| entry.last_used_seq == *s)
            });
        }

        let result = self.entries.get(&key)?.item.use_image(window);
        if let Some(Ok(ref img)) = result {
            let bytes = render_image_estimated_bytes(img);
            if let Some(entry) = self.entries.get_mut(&key)
                && entry.estimated_bytes != bytes
            {
                self.total_bytes = self
                    .total_bytes
                    .saturating_sub(entry.estimated_bytes)
                    .saturating_add(bytes);
                entry.estimated_bytes = bytes;
            }
        }

        let evicted = self.evict_over_budget(key);
        if !evicted.is_empty() && enqueue_drop_images(evicted) {
            window.refresh();
            window.defer(cx, |window, _| window.refresh());
        }

        result
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ThumbnailKey {
    path: PathBuf,
    mtime_nanos: u128,
    file_len: u64,
    max_w: u32,
    max_h: u32,
}

enum ThumbnailEntryValue {
    Ready(Arc<RenderImage>),
    Failed(String),
}

struct ThumbnailEntry {
    value: ThumbnailEntryValue,
    bytes: usize,
    last_used_seq: u64,
}

struct ThumbnailCacheState {
    entries: HashMap<ThumbnailKey, ThumbnailEntry>,
    lru_order: VecDeque<(ThumbnailKey, u64)>,
    in_flight: HashSet<ThumbnailKey>,
    total_bytes: usize,
    next_seq: u64,
    generation: u64,
}

impl ThumbnailCacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            lru_order: VecDeque::new(),
            in_flight: HashSet::new(),
            total_bytes: 0,
            next_seq: 0,
            generation: 0,
        }
    }

    fn touch(&mut self, key: &ThumbnailKey) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used_seq = seq;
        }
        self.lru_order.push_back((key.clone(), seq));
        if self.lru_order.len() > MAX_THUMBNAIL_CACHE_ENTRIES * 8 {
            self.lru_order.retain(|(k, s)| {
                self.entries
                    .get(k)
                    .is_some_and(|entry| entry.last_used_seq == *s)
            });
        }
        seq
    }

    fn insert_ready(
        &mut self,
        key: ThumbnailKey,
        img: Arc<RenderImage>,
        bytes: usize,
    ) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(old) = self.entries.insert(
            key.clone(),
            ThumbnailEntry {
                value: ThumbnailEntryValue::Ready(img),
                bytes,
                last_used_seq: seq,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
            if let ThumbnailEntryValue::Ready(old_img) = old.value {
                evicted.push(old_img);
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.lru_order.push_back((key.clone(), seq));
        evicted.extend(self.evict_over_budget(&key));
        evicted
    }

    fn insert_failed(&mut self, key: ThumbnailKey, message: String) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(old) = self.entries.insert(
            key.clone(),
            ThumbnailEntry {
                value: ThumbnailEntryValue::Failed(message),
                bytes: 0,
                last_used_seq: seq,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
            if let ThumbnailEntryValue::Ready(old_img) = old.value {
                evicted.push(old_img);
            }
        }
        self.lru_order.push_back((key.clone(), seq));
        evicted.extend(self.evict_over_budget(&key));
        evicted
    }

    fn evict_over_budget(&mut self, protect_key: &ThumbnailKey) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_THUMBNAIL_CACHE_ENTRIES
            || self.total_bytes > MAX_THUMBNAIL_CACHE_BYTES
        {
            let Some((key, seq)) = self.lru_order.pop_front() else {
                break;
            };
            let Some(is_current) = self.entries.get(&key).map(|e| e.last_used_seq == seq) else {
                continue;
            };
            if !is_current {
                continue;
            }
            if &key == protect_key {
                self.lru_order.push_back((key, seq));
                break;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                if let ThumbnailEntryValue::Ready(img) = entry.value {
                    evicted.push(img);
                }
            }
        }
        evicted
    }
}

/// 返回后台下采样后的缩略图 `ImageSource::Custom`（共享 128 条 / 16 MB 有界 LRU）。
pub fn thumbnail_image_source(path: PathBuf, max_w: u32, max_h: u32) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                return Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                    "读取缩略图文件元数据失败 ({}): {err}",
                    path.display()
                )))));
            }
        };
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let key = ThumbnailKey {
            path: path.clone(),
            mtime_nanos,
            file_len: meta.len(),
            max_w,
            max_h,
        };

        let spawn_generation = {
            let mut cache = THUMBNAIL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if cache.entries.contains_key(&key) {
                cache.touch(&key);
                if let Some(entry) = cache.entries.get(&key) {
                    return match &entry.value {
                        ThumbnailEntryValue::Ready(img) => Some(Ok(img.clone())),
                        ThumbnailEntryValue::Failed(msg) => Some(Err(ImageCacheError::Other(
                            Arc::new(anyhow::anyhow!("{msg}")),
                        ))),
                    };
                }
            }
            if cache.in_flight.contains(&key) {
                return None;
            }
            cache.in_flight.insert(key.clone());
            cache.generation
        };

        let window_handle = window.window_handle();
        let svg_renderer = cx.svg_renderer();
        let spawn_path = path.clone();
        cx.spawn(async move |cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    decode_thumbnail_in_background(&spawn_path, max_w, max_h, &svg_renderer)
                })
                .await;

            let evicted = {
                let mut cache = THUMBNAIL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                if cache.generation != spawn_generation {
                    Vec::new()
                } else {
                    cache.in_flight.remove(&key);
                    match decoded {
                        Ok(img) => {
                            let bytes = render_image_estimated_bytes(&img);
                            cache.insert_ready(key, img, bytes)
                        }
                        Err(err) => cache.insert_failed(key, err.to_string()),
                    }
                }
            };

            if !evicted.is_empty() {
                enqueue_drop_images(evicted);
            }

            let _ = cx.update_window(window_handle, |_, window, _| {
                window.refresh();
            });
        })
        .detach();

        None
    }))
}

/// 按路径（或目录前缀）淘汰缩略图缓存条目并入延迟释放队列。
pub fn evict_thumbnail_path(path: &Path, match_prefix: bool) {
    let evicted = {
        let mut cache = THUMBNAIL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        let keys_to_remove: Vec<ThumbnailKey> = cache
            .entries
            .keys()
            .filter(|k| {
                if match_prefix {
                    k.path == path || k.path.starts_with(path)
                } else {
                    k.path == path
                }
            })
            .cloned()
            .collect();
        if keys_to_remove.is_empty() {
            return;
        }
        let mut evicted = Vec::new();
        for key in keys_to_remove {
            if let Some(entry) = cache.entries.remove(&key) {
                cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
                if let ThumbnailEntryValue::Ready(img) = entry.value {
                    evicted.push(img);
                }
            }
        }
        let cache = &mut *cache;
        cache.lru_order.retain(|(k, s)| {
            cache
                .entries
                .get(k)
                .is_some_and(|entry| entry.last_used_seq == *s)
        });
        evicted
    };
    if !evicted.is_empty() {
        enqueue_drop_images(evicted);
    }
}

/// 清空全量缩略图缓存并入延迟释放队列。
pub fn clear_thumbnail_cache() {
    let evicted = {
        let mut cache = THUMBNAIL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.generation = cache.generation.wrapping_add(1);
        cache.in_flight.clear();
        cache.lru_order.clear();
        cache.total_bytes = 0;
        let mut evicted = Vec::new();
        for (_, entry) in cache.entries.drain() {
            if let ThumbnailEntryValue::Ready(img) = entry.value {
                evicted.push(img);
            }
        }
        evicted
    };
    if !evicted.is_empty() {
        enqueue_drop_images(evicted);
    }
}

fn contains_ascii_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn is_svg_file(path: &Path, bytes: &[u8]) -> bool {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        return true;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    if trimmed
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<svg"))
    {
        return true;
    }
    if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<?xml"))
    {
        return contains_ascii_ignore_case(trimmed.as_bytes(), b"<svg");
    }
    false
}

fn is_gif_file(path: &Path, bytes: &[u8]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gif"))
        || bytes.starts_with(b"GIF8")
}

fn parse_svg_px_length(raw: &str) -> Option<f32> {
    let s = raw.trim();
    if s.is_empty() || s.ends_with('%') {
        return None;
    }
    let num_str = if s
        .get(s.len().saturating_sub(2)..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case("px"))
    {
        s[..s.len() - 2].trim_end()
    } else {
        s
    };
    let val = num_str.parse::<f32>().ok()?;
    (val.is_finite() && val > 0.0).then_some(val)
}

fn parse_svg_viewbox(raw: &str) -> Option<(f32, f32)> {
    let mut parts = raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|part| !part.is_empty());
    let min_x: f32 = parts.next()?.parse().ok()?;
    let min_y: f32 = parts.next()?.parse().ok()?;
    let w: f32 = parts.next()?.parse().ok()?;
    let h: f32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    (min_x.is_finite() && min_y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
        .then_some((w, h))
}

fn extract_svg_root_attrs(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            if let Some(rel_end) = bytes[i + 4..].windows(3).position(|w| w == b"-->") {
                i += 4 + rel_end + 3;
                continue;
            }
            return None;
        }
        if bytes[i..].starts_with(b"<?") {
            if let Some(rel_end) = bytes[i + 2..].windows(2).position(|w| w == b"?>") {
                i += 2 + rel_end + 2;
                continue;
            }
            return None;
        }
        if bytes[i..]
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"<svg"))
            && bytes
                .get(i + 4)
                .is_some_and(|&c| c.is_ascii_whitespace() || c == b'>' || c == b'/')
        {
            let start = i + 4;
            let mut j = start;
            let mut quote: Option<u8> = None;
            while j < bytes.len() {
                let b = bytes[j];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => return text.get(start..j),
                    None => {}
                }
                j += 1;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn parse_svg_root_dimensions(bytes: &[u8]) -> Option<(f32, f32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let attrs = extract_svg_root_attrs(text)?;
    let attr_bytes = attrs.as_bytes();
    let mut i = 0;
    let mut view_box: Option<(f32, f32)> = None;
    let mut width: Option<f32> = None;
    let mut height: Option<f32> = None;

    while i < attr_bytes.len() {
        while i < attr_bytes.len() && (attr_bytes[i].is_ascii_whitespace() || attr_bytes[i] == b'/')
        {
            i += 1;
        }
        if i >= attr_bytes.len() {
            break;
        }
        let name_start = i;
        while i < attr_bytes.len()
            && !attr_bytes[i].is_ascii_whitespace()
            && attr_bytes[i] != b'='
            && attr_bytes[i] != b'/'
        {
            i += 1;
        }
        let Some(name) = attrs.get(name_start..i) else {
            break;
        };
        while i < attr_bytes.len() && attr_bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= attr_bytes.len() || attr_bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < attr_bytes.len() && attr_bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= attr_bytes.len() {
            break;
        }
        let val = if attr_bytes[i] == b'"' || attr_bytes[i] == b'\'' {
            let quote = attr_bytes[i];
            i += 1;
            let val_start = i;
            while i < attr_bytes.len() && attr_bytes[i] != quote {
                i += 1;
            }
            let slice = attrs.get(val_start..i).unwrap_or("");
            if i < attr_bytes.len() {
                i += 1;
            }
            slice
        } else {
            let val_start = i;
            while i < attr_bytes.len() && !attr_bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            attrs.get(val_start..i).unwrap_or("")
        };

        if name.eq_ignore_ascii_case("viewBox") {
            if let Some(vb) = parse_svg_viewbox(val) {
                view_box = Some(vb);
            }
        } else if name.eq_ignore_ascii_case("width") {
            if let Some(w) = parse_svg_px_length(val) {
                width = Some(w);
            }
        } else if name.eq_ignore_ascii_case("height")
            && let Some(h) = parse_svg_px_length(val)
        {
            height = Some(h);
        }
    }

    view_box.or_else(|| width.zip(height))
}

fn decode_thumbnail_in_background(
    path: &Path,
    max_w: u32,
    max_h: u32,
    svg_renderer: &SvgRenderer,
) -> std::result::Result<Arc<RenderImage>, anyhow::Error> {
    let bytes = std::fs::read(path)?;
    let max_w = max_w.max(1);
    let max_h = max_h.max(1);

    if is_svg_file(path, &bytes) {
        let fallback_side = max_w.min(max_h).max(1) as f32;
        let (svg_w, svg_h) =
            parse_svg_root_dimensions(&bytes).unwrap_or((fallback_side, fallback_side));
        let max_w_f = max_w as f32;
        let max_h_f = max_h as f32;
        let scale = (max_w_f / svg_w).min(max_h_f / svg_h).min(1.0);
        let target_w = (svg_w * scale).floor().clamp(1.0, max_w_f) as i32;
        let target_h = (svg_h * scale).floor().clamp(1.0, max_h_f) as i32;
        let parsed = svg_renderer.parse_svg(&bytes)?;
        let rendered = svg_renderer.render_parsed(
            &parsed,
            SvgSize::ExactSize(gpui_kit::size(
                DevicePixels(target_w),
                DevicePixels(target_h),
            )),
        )?;
        return Ok(rendered);
    }

    if is_gif_file(path, &bytes) {
        let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(&bytes))?;
        let first_frame = decoder
            .into_frames()
            .next()
            .ok_or_else(|| anyhow::anyhow!("GIF 不包含任何帧"))??;
        let mut rgba = first_frame.into_buffer();
        let (w, h) = rgba.dimensions();
        if w == 0 || h == 0 {
            anyhow::bail!("GIF 帧尺寸为零");
        }
        if w > max_w || h > max_h {
            rgba = DynamicImage::ImageRgba8(rgba)
                .resize_to_fill(max_w.min(w).max(1), max_h.min(h).max(1), FilterType::Triangle)
                .into_rgba8();
        }
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        return Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])));
    }

    let mut reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    if reader.format().is_none()
        && let Some(ext_format) = path.extension().and_then(image::ImageFormat::from_extension)
    {
        reader.set_format(ext_format);
    }
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);

    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        anyhow::bail!("图片尺寸为零");
    }
    if w > max_w || h > max_h {
        img = img.resize_to_fill(max_w.min(w).max(1), max_h.min(h).max(1), FilterType::Triangle);
    }
    let mut rgba = img.into_rgba8();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MermaidRenderKey {
    pub source_hash: u64,
    pub is_dark: bool,
    pub out_w: u32,
    pub out_h: u32,
}

struct MermaidCacheEntry {
    image: Arc<RenderImage>,
    bytes: usize,
    from_lightbox: bool,
    last_used_seq: u64,
}

struct MermaidFailedEntry {
    error: String,
    last_used_seq: u64,
}

struct MermaidRenderCacheState {
    entries: HashMap<MermaidRenderKey, MermaidCacheEntry>,
    lru_order: VecDeque<(MermaidRenderKey, u64)>,
    failed_keys: HashMap<MermaidRenderKey, MermaidFailedEntry>,
    failed_lru_order: VecDeque<(MermaidRenderKey, u64)>,
    in_flight: HashSet<MermaidRenderKey>,
    total_bytes: usize,
    next_seq: u64,
    generation: u64,
}

impl MermaidRenderCacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            lru_order: VecDeque::new(),
            failed_keys: HashMap::new(),
            failed_lru_order: VecDeque::new(),
            in_flight: HashSet::new(),
            total_bytes: 0,
            next_seq: 0,
            generation: 0,
        }
    }

    fn touch_ready(&mut self, key: MermaidRenderKey, from_lightbox: bool) -> Option<Arc<RenderImage>> {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used_seq = seq;
        if !from_lightbox {
            entry.from_lightbox = false;
        }
        let img = entry.image.clone();
        self.lru_order.push_back((key, seq));
        if self.lru_order.len() > MAX_MERMAID_CACHE_ENTRIES * 8 {
            self.lru_order.retain(|(k, s)| {
                self.entries
                    .get(k)
                    .is_some_and(|e| e.last_used_seq == *s)
            });
        }
        Some(img)
    }

    fn find_transition_image(&self, source_hash: u64, is_dark: bool) -> Option<Arc<RenderImage>> {
        self.entries
            .iter()
            .filter(|(k, _)| k.source_hash == source_hash && k.is_dark == is_dark)
            .max_by_key(|(_, entry)| entry.last_used_seq)
            .map(|(_, entry)| entry.image.clone())
    }

    fn insert_ready(
        &mut self,
        key: MermaidRenderKey,
        image: Arc<RenderImage>,
        bytes: usize,
        from_lightbox: bool,
    ) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        if let Some(old) = self.entries.insert(
            key,
            MermaidCacheEntry {
                image,
                bytes,
                from_lightbox,
                last_used_seq: seq,
            },
        ) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
            evicted.push(old.image);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.lru_order.push_back((key, seq));
        evicted.extend(self.evict_over_budget(key));
        evicted
    }

    fn evict_over_budget(&mut self, protect_key: MermaidRenderKey) -> Vec<Arc<RenderImage>> {
        let mut evicted = Vec::new();
        while self.entries.len() > MAX_MERMAID_CACHE_ENTRIES
            || self.total_bytes > MAX_MERMAID_CACHE_BYTES
        {
            let Some((key, seq)) = self.lru_order.pop_front() else {
                break;
            };
            let Some(is_current) = self.entries.get(&key).map(|e| e.last_used_seq == seq) else {
                continue;
            };
            if !is_current {
                continue;
            }
            if key == protect_key {
                self.lru_order.push_back((key, seq));
                break;
            }
            if let Some(entry) = self.entries.remove(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
                evicted.push(entry.image);
            }
        }
        evicted
    }

    fn insert_failed(&mut self, key: MermaidRenderKey, error: String) {
        self.next_seq = self.next_seq.wrapping_add(1);
        let seq = self.next_seq;
        self.failed_keys
            .insert(key, MermaidFailedEntry { error, last_used_seq: seq });
        self.failed_lru_order.push_back((key, seq));
        if self.failed_lru_order.len() > MAX_MERMAID_FAILED_ENTRIES * 8 {
            self.failed_lru_order.retain(|(k, s)| {
                self.failed_keys
                    .get(k)
                    .is_some_and(|e| e.last_used_seq == *s)
            });
        }
        while self.failed_keys.len() > MAX_MERMAID_FAILED_ENTRIES {
            let Some((old_key, old_seq)) = self.failed_lru_order.pop_front() else {
                break;
            };
            let Some(is_current) = self
                .failed_keys
                .get(&old_key)
                .map(|e| e.last_used_seq == old_seq)
            else {
                continue;
            };
            if !is_current {
                continue;
            }
            if old_key == key {
                self.failed_lru_order.push_back((old_key, old_seq));
                break;
            }
            self.failed_keys.remove(&old_key);
        }
    }
}

/// 返回按最终输出尺寸建键的共享 Mermaid `ImageSource::Custom`（24 条 / 128 MB 有界 LRU）。
pub fn mermaid_image_source(
    key: MermaidRenderKey,
    svg_bytes: Arc<[u8]>,
    from_lightbox: bool,
) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let (fallback, spawn_generation) = {
            let mut cache = MERMAID_RENDER_CACHE
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(img) = cache.touch_ready(key, from_lightbox) {
                return Some(Ok(img));
            }
            if let Some(failed) = cache.failed_keys.get(&key) {
                return Some(Err(ImageCacheError::Other(Arc::new(anyhow::anyhow!(
                    "{}",
                    failed.error
                )))));
            }
            let fallback = cache.find_transition_image(key.source_hash, key.is_dark);
            if cache.in_flight.contains(&key) {
                return fallback.map(Ok);
            }
            cache.in_flight.insert(key);
            (fallback, cache.generation)
        };

        let window_handle = window.window_handle();
        let svg_renderer = cx.svg_renderer();
        let svg_bytes = Arc::clone(&svg_bytes);
        cx.spawn(async move |cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move {
                    let parsed = svg_renderer.parse_svg(&svg_bytes)?;
                    svg_renderer.render_parsed(
                        &parsed,
                        SvgSize::ExactSize(gpui_kit::size(
                            DevicePixels(key.out_w as i32),
                            DevicePixels(key.out_h as i32),
                        )),
                    )
                })
                .await;

            let evicted = {
                let mut cache = MERMAID_RENDER_CACHE
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if cache.generation != spawn_generation {
                    Vec::new()
                } else {
                    cache.in_flight.remove(&key);
                    match rendered {
                        Ok(img) => {
                            let bytes = render_image_estimated_bytes(&img);
                            cache.insert_ready(key, img, bytes, from_lightbox)
                        }
                        Err(err) => {
                            cache.insert_failed(key, err.to_string());
                            Vec::new()
                        }
                    }
                }
            };

            if !evicted.is_empty() {
                enqueue_drop_images(evicted);
            }

            let _ = cx.update_window(window_handle, |_, window, _| {
                window.refresh();
            });
        })
        .detach();

        fallback.map(Ok)
    }))
}

/// 淘汰指定 `source_hash` 列表对应的 Mermaid 渲染缓存，并将纹理压入延迟释放队列。
pub fn evict_mermaid_source_hashes(dead_hashes: &[u64]) {
    if dead_hashes.is_empty() {
        return;
    }
    let evicted = {
        let mut cache = MERMAID_RENDER_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys_to_remove: Vec<MermaidRenderKey> = cache
            .entries
            .keys()
            .filter(|k| dead_hashes.contains(&k.source_hash))
            .copied()
            .collect();
        let failed_to_remove: Vec<MermaidRenderKey> = cache
            .failed_keys
            .keys()
            .filter(|k| dead_hashes.contains(&k.source_hash))
            .copied()
            .collect();
        for key in failed_to_remove {
            cache.failed_keys.remove(&key);
        }
        let cache = &mut *cache;
        cache.failed_lru_order.retain(|(k, s)| {
            cache
                .failed_keys
                .get(k)
                .is_some_and(|e| e.last_used_seq == *s)
        });
        let mut evicted = Vec::new();
        for key in keys_to_remove {
            if let Some(entry) = cache.entries.remove(&key) {
                cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
                evicted.push(entry.image);
            }
        }
        cache.lru_order.retain(|(k, s)| {
            cache
                .entries
                .get(k)
                .is_some_and(|e| e.last_used_seq == *s)
        });
        evicted
    };
    if !evicted.is_empty() {
        enqueue_drop_images(evicted);
    }
}

/// 仅清理来自全屏 Lightbox 的 Mermaid 渲染缓存条目并入延迟释放队列。
pub fn clear_mermaid_lightbox_render_cache() {
    let evicted = {
        let mut cache = MERMAID_RENDER_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let keys_to_remove: Vec<MermaidRenderKey> = cache
            .entries
            .iter()
            .filter_map(|(k, entry)| entry.from_lightbox.then_some(*k))
            .collect();
        if keys_to_remove.is_empty() {
            return;
        }
        let cache = &mut *cache;
        let mut evicted = Vec::new();
        for key in keys_to_remove {
            if let Some(entry) = cache.entries.remove(&key) {
                cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
                evicted.push(entry.image);
            }
        }
        cache.lru_order.retain(|(k, s)| {
            cache
                .entries
                .get(k)
                .is_some_and(|e| e.last_used_seq == *s)
        });
        evicted
    };
    if !evicted.is_empty() {
        enqueue_drop_images(evicted);
    }
}

/// 清空全部 Mermaid 渲染缓存与失败记录并入延迟释放队列。
pub fn clear_all_mermaid_render_cache() {
    let evicted = {
        let mut cache = MERMAID_RENDER_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.generation = cache.generation.wrapping_add(1);
        cache.in_flight.clear();
        cache.lru_order.clear();
        cache.failed_keys.clear();
        cache.failed_lru_order.clear();
        cache.total_bytes = 0;
        let mut evicted = Vec::new();
        for (_, entry) in cache.entries.drain() {
            evicted.push(entry.image);
        }
        evicted
    };
    if !evicted.is_empty() {
        enqueue_drop_images(evicted);
    }
}
