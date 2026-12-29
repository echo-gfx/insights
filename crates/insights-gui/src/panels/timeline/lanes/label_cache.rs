//! LRU cache for GPUI `ShapedLine` instances inside the flamegraph lane canvas.
//!
//! Uses 8 px width bucketing and keys on `scale_factor.to_bits()` so HiDPI
//! display switches, font changes, or theme flips never reuse stale glyphs.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui_kit::{Font, Hsla, Pixels, ShapedLine, SharedString, TextRun, TruncateFrom, Window, px};
use rustc_hash::{FxHashMap, FxHasher};

const DEFAULT_CAPACITY: usize = 4_096;
const WIDTH_BUCKET_PX: f32 = 8.0;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct LabelCacheKey {
    text_hash: u64,
    name_len: usize,
    width_bucket: u32,
    color_bits: [u32; 4],
    font_size_bits: u32,
    scale_bits: u32,
}

impl LabelCacheKey {
    fn new(
        text: &str,
        name_len: usize,
        width_px: f32,
        color: Hsla,
        font_size_px: f32,
        scale_factor: f32,
    ) -> Self {
        let mut hasher = FxHasher::default();
        text.hash(&mut hasher);
        let bucket = (width_px.max(0.0) / WIDTH_BUCKET_PX).floor() as u32;
        Self {
            text_hash: hasher.finish(),
            name_len,
            width_bucket: bucket,
            color_bits: [
                color.h.to_bits(),
                color.s.to_bits(),
                color.l.to_bits(),
                color.a.to_bits(),
            ],
            font_size_bits: font_size_px.to_bits(),
            scale_bits: scale_factor.to_bits(),
        }
    }
}

/// Bounded LRU cache of shaped lane labels invalidated on theme, font, or DPI changes.
pub(in crate::panels::timeline) struct LabelShapeCache {
    capacity: usize,
    font_family: SharedString,
    scale_bits: u32,
    dark: bool,
    entries: FxHashMap<LabelCacheKey, Rc<ShapedLine>>,
    order: VecDeque<LabelCacheKey>,
}

impl Default for LabelShapeCache {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl LabelShapeCache {
    pub(in crate::panels::timeline) fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            font_family: SharedString::default(),
            scale_bits: 0,
            dark: false,
            entries: FxHashMap::default(),
            order: VecDeque::new(),
        }
    }

    pub(super) fn sync_context(
        &mut self,
        font_family: &SharedString,
        scale_factor: f32,
        dark: bool,
    ) {
        let next_scale = scale_factor.to_bits();
        if self.font_family != *font_family || self.scale_bits != next_scale || self.dark != dark {
            self.clear();
            self.font_family = font_family.clone();
            self.scale_bits = next_scale;
            self.dark = dark;
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn get_or_shape(
        &mut self,
        text: &str,
        name_len: usize,
        max_width_px: f32,
        color: Hsla,
        font: &Font,
        font_size: Pixels,
        window: &mut Window,
    ) -> Rc<ShapedLine> {
        let font_size_px = f32::from(font_size);
        let scale_factor = window.scale_factor();
        let key = LabelCacheKey::new(
            text,
            name_len,
            max_width_px,
            color,
            font_size_px,
            scale_factor,
        );
        if let Some(hit) = self.entries.get(&key) {
            return hit.clone();
        }

        let bucket_width_px = (key.width_bucket as f32 * WIDTH_BUCKET_PX).max(1.0);
        let width = px(bucket_width_px);
        let mut display = text.to_owned();
        let mut wrapper = window.text_system().line_wrapper(font.clone(), font_size);
        if let Some(range) = wrapper.truncation_range(&display, width, "…", TruncateFrom::Middle)
        {
            if range.end <= name_len {
                display.replace_range(range, "…");
            } else {
                // Never clip the leading digits off a duration or count.
                let suffix = format!("…{}", &display[name_len..]);
                if wrapper
                    .truncation_range(&suffix, width, "", TruncateFrom::End)
                    .is_some()
                {
                    display.truncate(name_len);
                    if let Some(range) =
                        wrapper.truncation_range(&display, width, "…", TruncateFrom::Middle)
                    {
                        display.replace_range(range, "…");
                    }
                } else if let Some(range) =
                    wrapper.truncation_range(&display, width, &suffix, TruncateFrom::End)
                {
                    display.replace_range(range, &suffix);
                }
            }
        }
        let runs = [TextRun {
            len: display.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let shaped = Rc::new(window.text_system().shape_line(
            SharedString::from(display),
            font_size,
            &runs,
            None,
        ));
        self.insert_entry(key, shaped.clone());
        shaped
    }

    fn insert_entry(&mut self, key: LabelCacheKey, value: Rc<ShapedLine>) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.entries.entry(key.clone())
        {
            e.insert(value);
            return;
        }
        while self.entries.len() >= self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_buckets_width_by_8px_and_tracks_scale_factor() {
        let color = Hsla {
            h: 0.5,
            s: 0.5,
            l: 0.5,
            a: 1.0,
        };
        let a = LabelCacheKey::new("RenderPass", 10, 81.0, color, 11.0, 1.0);
        let b = LabelCacheKey::new("RenderPass", 10, 87.0, color, 11.0, 1.0);
        let c = LabelCacheKey::new("RenderPass", 10, 89.0, color, 11.0, 1.0);
        let hidpi = LabelCacheKey::new("RenderPass", 10, 81.0, color, 11.0, 2.0);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, hidpi);
    }

    #[test]
    fn sync_context_clears_on_dpi_theme_or_font_change() {
        let mut cache = LabelShapeCache::new(16);
        let font = SharedString::from("Inter");
        cache.sync_context(&font, 1.0, true);
        let color = Hsla {
            h: 0.0,
            s: 0.0,
            l: 1.0,
            a: 1.0,
        };
        let key = LabelCacheKey::new("Draw", 4, 64.0, color, 11.0, 1.0);
        cache.insert_entry(key.clone(), Rc::new(ShapedLine::default()));
        assert_eq!(cache.len(), 1);
        cache.sync_context(&font, 1.0, true);
        assert_eq!(cache.len(), 1);
        cache.sync_context(&font, 2.0, true);
        assert_eq!(cache.len(), 0);
        cache.insert_entry(key, Rc::new(ShapedLine::default()));
        cache.sync_context(&font, 2.0, false);
        assert_eq!(cache.len(), 0);
    }
}
