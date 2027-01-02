use std::ops::Range;

use insights_model::{DepthLane, SampleLane, StringId, Track, TrackId, TrackPayload};
use serde::Serialize;

/// Fixed pixel width of each power-of-two time tile for cross-frame LoD caching.
pub const TILE_WIDTH_PX: u32 = 512;

/// Unique key identifying a cached LoD tile for a single lane, zoom level, and tile index.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TileKey {
    pub track_id: TrackId,
    pub depth: u16,
    pub level: u8,
    pub tile_index: u64,
}

/// Maps a viewport resolution (`ns_per_px`) to a power-of-two zoom level.
#[inline]
pub fn tile_level_for_ns_per_px(ns_per_px: f64) -> u8 {
    let clamped = ns_per_px.max(1.0);
    clamped.log2().ceil().clamp(0.0, 52.0) as u8
}

/// Duration in nanoseconds covered by one tile at `level`.
#[inline]
pub fn tile_span_ns(level: u8) -> u64 {
    let ns_per_px = 1_u64.checked_shl(u32::from(level)).unwrap_or(u64::MAX);
    ns_per_px.saturating_mul(u64::from(TILE_WIDTH_PX))
}

/// Half-open range of tile indices overlapping `[t_start, t_end)` at `level`.
#[inline]
pub fn visible_tile_range(t_start: u64, t_end: u64, level: u8) -> Range<u64> {
    if t_start >= t_end {
        return 0..0;
    }
    let span = tile_span_ns(level).max(1);
    let first = t_start / span;
    let last = t_end.saturating_sub(1) / span;
    first..last.saturating_add(1)
}

/// Computes tile-local LoD primitives (`x` in `[0, TILE_WIDTH_PX]`) for a timed [`DepthLane`].
pub fn query_lane_tile_lod(
    lane: &DepthLane,
    depth: u16,
    level: u8,
    tile_index: u64,
) -> Vec<DrawPrimitive> {
    let span = tile_span_ns(level);
    let Some(t_start) = tile_index.checked_mul(span) else {
        return Vec::new();
    };
    let t_end = t_start.saturating_add(span);
    if t_start >= t_end {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(TILE_WIDTH_PX as usize);
    query_lane_lod(lane, depth, t_start, t_end, TILE_WIDTH_PX, &mut out);
    out
}

/// Computes tile-local LoD primitives (`x` in `[0, TILE_WIDTH_PX]`) for a [`SampleLane`].
pub fn query_sample_lane_tile_lod(
    lane: &SampleLane,
    level: u8,
    tile_index: u64,
) -> Vec<DrawPrimitive> {
    let span = tile_span_ns(level);
    let Some(t_start) = tile_index.checked_mul(span) else {
        return Vec::new();
    };
    let t_end = t_start.saturating_add(span);
    if t_start >= t_end {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(TILE_WIDTH_PX as usize);
    query_sample_lane_lod(lane, t_start, t_end, TILE_WIDTH_PX, &mut out);
    out
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DrawPrimitive {
    Slice {
        depth: u16,
        slice_index: usize,
        start_ns: u64,
        end_ns: u64,
        name_id: StringId,
        x_start: f32,
        x_end: f32,
    },
    Aggregate {
        depth: u16,
        /// The original lane indices are contiguous, even for clipped spans
        /// or coincident samples with different names and stacks.
        first_slice_index: usize,
        start_ns: u64,
        end_ns: u64,
        active_duration_ns: u64,
        count: usize,
        name_id: Option<StringId>,
        pixel_bucket: u32,
        x_start: f32,
        x_end: f32,
    },
}

impl DrawPrimitive {
    pub fn depth(&self) -> u16 {
        match self {
            Self::Slice { depth, .. } | Self::Aggregate { depth, .. } => *depth,
        }
    }
}

/// Returns visible depth-aware slices and aggregates sub-1.5-pixel slices per pixel bucket
/// independently for each [`DepthLane`].
pub fn query_lod(track: &Track, t_start: u64, t_end: u64, viewport_px: u32) -> Vec<DrawPrimitive> {
    if t_start >= t_end || viewport_px == 0 {
        return Vec::new();
    }

    match &track.payload {
        TrackPayload::Timed(timed) => {
            if timed.lanes.is_empty() {
                return Vec::new();
            }
            let capacity = ((viewport_px as usize) * timed.lanes.len()).min(16_384);
            let mut primitives = Vec::with_capacity(capacity);
            for (depth, lane) in timed.lanes.iter().enumerate() {
                let Ok(depth) = u16::try_from(depth) else {
                    break;
                };
                query_lane_lod(lane, depth, t_start, t_end, viewport_px, &mut primitives);
            }
            primitives
        }
        TrackPayload::Samples { lane, .. } => {
            let mut primitives = Vec::with_capacity((viewport_px as usize).min(lane.len()));
            query_sample_lane_lod(lane, t_start, t_end, viewport_px, &mut primitives);
            primitives
        }
    }
}

/// Buckets point observations from a [`SampleLane`] into at most one aggregate marker per pixel.
pub fn query_sample_lane_lod(
    lane: &SampleLane,
    t_start: u64,
    t_end: u64,
    viewport_px: u32,
    out: &mut Vec<DrawPrimitive>,
) {
    if t_start >= t_end || viewport_px == 0 || lane.is_empty() {
        return;
    }
    let duration = (t_end - t_start) as f64;
    let inv_duration = viewport_px as f64 / duration;
    let max_bucket = viewport_px - 1;
    let range = lane.interval_range(t_start, t_end);
    let mut aggregate: Option<AggregateSpan> = None;

    for sample_index in range {
        let ts = lane.timestamp_ns(sample_index);
        let x = ((ts - t_start) as f64 * inv_duration) as f32;
        let bucket = pixel_bucket(ts, t_start, inv_duration, max_bucket);
        append_aggregate(
            &mut aggregate,
            out,
            AggregateSpan {
                depth: 0,
                first_slice_index: sample_index,
                start_ns: ts,
                end_ns: ts,
                active_duration_ns: 0,
                count: 1,
                name_id: None,
                pixel_bucket: bucket,
                x_start: x,
                x_end: x,
            },
        );
    }

    if let Some(pending) = aggregate {
        out.push(pending.finish());
    }
}

/// Queries a single non-overlapping [`DepthLane`] and appends visible primitives into `out`.
pub fn query_lane_lod(
    lane: &DepthLane,
    depth: u16,
    t_start: u64,
    t_end: u64,
    viewport_px: u32,
    out: &mut Vec<DrawPrimitive>,
) {
    if t_start >= t_end || viewport_px == 0 || lane.is_empty() {
        return;
    }

    let duration = (t_end - t_start) as f64;
    let inv_duration = viewport_px as f64 / duration;
    let min_visible_ns = 1.5 / inv_duration;
    let max_bucket = viewport_px - 1;
    let max_level = lane.max_lod_level();
    let starts = lane.starts();
    let ends = lane.ends();
    let name_ids = lane.name_ids();
    let range = lane.interval_range(t_start, t_end);
    let mut aggregate: Option<AggregateSpan> = None;

    let mut slice_index = range.start;
    while slice_index < range.end {
        let mut accepted_block = None;
        if max_level > 0 {
            // Only power-of-two levels dividing `slice_index` can start here; odd indices
            // immediately skip the LoD probe.
            let max_aligned = if slice_index == 0 {
                max_level
            } else {
                (slice_index.trailing_zeros() as usize).min(max_level)
            };
            let remaining = range.end - slice_index;
            let max_fit = (usize::BITS - 1 - remaining.leading_zeros()) as usize;
            let top_level = max_aligned.min(max_fit);

            for level in (1..=top_level).rev() {
                let width = 1_usize << level;
                let Some(block) = lane.lod_block(level, slice_index >> level) else {
                    continue;
                };
                if (block.max_duration_ns as f64) >= min_visible_ns {
                    continue;
                }
                let first_start = starts[slice_index];
                let block_end_ns = ends[slice_index + width - 1];
                if first_start < t_start || block_end_ns > t_end {
                    continue;
                }
                let first_bucket = pixel_bucket(first_start, t_start, inv_duration, max_bucket);
                let last_bucket = pixel_bucket(
                    starts[slice_index + width - 1],
                    t_start,
                    inv_duration,
                    max_bucket,
                );
                let block_span_ns = block_end_ns.saturating_sub(first_start) as f64;
                if first_bucket == last_bucket || block_span_ns < min_visible_ns {
                    accepted_block = Some((width, block, first_start, block_end_ns, first_bucket));
                    break;
                }
            }
        }

        if let Some((width, block, start_ns, block_end_ns, bucket)) = accepted_block {
            let x_start = ((start_ns - t_start) as f64 * inv_duration) as f32;
            let end_ns = block_end_ns.min(t_end);
            let x_end = ((end_ns - t_start) as f64 * inv_duration) as f32;
            append_aggregate(
                &mut aggregate,
                out,
                AggregateSpan {
                    depth,
                    first_slice_index: slice_index,
                    start_ns,
                    end_ns,
                    active_duration_ns: block.total_duration_ns,
                    count: width,
                    name_id: block.name_id,
                    pixel_bucket: bucket,
                    x_start,
                    x_end,
                },
            );
            slice_index += width;
            continue;
        }

        let slice_start = starts[slice_index];
        let slice_end = ends[slice_index];
        let slice_name_id = name_ids[slice_index];
        if !lane.slice_precedes_time_at(slice_index, t_start) && slice_start < t_end {
            let visible_start = slice_start.max(t_start);
            let visible_end = slice_end.min(t_end);
            let x_start = ((visible_start - t_start) as f64 * inv_duration) as f32;
            let x_end = ((visible_end - t_start) as f64 * inv_duration) as f32;
            if (x_end - x_start).max(0.0) < 1.5 {
                append_aggregate(
                    &mut aggregate,
                    out,
                    AggregateSpan {
                        depth,
                        first_slice_index: slice_index,
                        start_ns: visible_start,
                        end_ns: visible_end,
                        active_duration_ns: visible_end.saturating_sub(visible_start),
                        count: 1,
                        name_id: Some(slice_name_id),
                        pixel_bucket: pixel_bucket(
                            visible_start,
                            t_start,
                            inv_duration,
                            max_bucket,
                        ),
                        x_start,
                        x_end,
                    },
                );
            } else {
                if let Some(pending) = aggregate.take() {
                    out.push(pending.finish());
                }
                out.push(DrawPrimitive::Slice {
                    depth,
                    slice_index,
                    start_ns: visible_start,
                    end_ns: visible_end,
                    name_id: slice_name_id,
                    x_start,
                    x_end,
                });
            }
        }
        slice_index += 1;
    }

    if let Some(pending) = aggregate {
        out.push(pending.finish());
    }
}

#[inline]
pub(crate) fn pixel_bucket(
    timestamp_ns: u64,
    t_start: u64,
    inv_duration: f64,
    max_bucket: u32,
) -> u32 {
    (((timestamp_ns - t_start) as f64 * inv_duration) as u32).min(max_bucket)
}

#[derive(Clone, Copy)]
struct AggregateSpan {
    depth: u16,
    first_slice_index: usize,
    start_ns: u64,
    end_ns: u64,
    active_duration_ns: u64,
    count: usize,
    name_id: Option<StringId>,
    pixel_bucket: u32,
    x_start: f32,
    x_end: f32,
}

#[inline]
fn append_aggregate(
    aggregate: &mut Option<AggregateSpan>,
    primitives: &mut Vec<DrawPrimitive>,
    span: AggregateSpan,
) {
    match aggregate {
        Some(current)
            if current.pixel_bucket == span.pixel_bucket && current.depth == span.depth =>
        {
            debug_assert_eq!(
                current.first_slice_index + current.count,
                span.first_slice_index
            );
            current.end_ns = current.end_ns.max(span.end_ns);
            current.x_end = current.x_end.max(span.x_end);
            current.active_duration_ns = current
                .active_duration_ns
                .saturating_add(span.active_duration_ns);
            current.count += span.count;
            if current.name_id != span.name_id {
                current.name_id = None;
            }
        }
        _ => {
            if let Some(previous) = aggregate.replace(span) {
                primitives.push(previous.finish());
            }
        }
    }
}

impl AggregateSpan {
    #[inline]
    fn finish(self) -> DrawPrimitive {
        DrawPrimitive::Aggregate {
            depth: self.depth,
            first_slice_index: self.first_slice_index,
            start_ns: self.start_ns,
            end_ns: self.end_ns,
            active_duration_ns: self.active_duration_ns,
            count: self.count,
            name_id: self.name_id,
            pixel_bucket: self.pixel_bucket,
            x_start: self.x_start,
            x_end: self.x_end,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{RawSlice, StringPool, Track, TrackKind};

    #[test]
    fn tile_lod_handles_boundaries_and_matches_span_quantization() {
        let level = tile_level_for_ns_per_px(10.0);
        assert_eq!(level, 4); // 2^4 = 16 ns/px
        let span = tile_span_ns(level);
        assert_eq!(span, 16 * u64::from(TILE_WIDTH_PX));
        assert_eq!(visible_tile_range(0, span, level), 0..1);
        assert_eq!(visible_tile_range(span - 1, span + 1, level), 0..2);

        let mut strings = StringPool::default();
        let tname = strings.intern("Main");
        let cat = strings.intern("cpu");
        let work = strings.intern("Work");
        let track = Track::from_raw_slices(
            0,
            tname,
            TrackKind::Thread { tid: 1 },
            None,
            vec![RawSlice {
                start_ns: span - 100,
                dur_ns: 200,
                depth: 0,
                name_id: work,
                category_id: cat,
                correlation_key: None,
            }],
        );
        let lane = &track.lanes()[0];
        let t0 = query_lane_tile_lod(lane, 0, level, 0);
        let t1 = query_lane_tile_lod(lane, 0, level, 1);
        assert_eq!(t0.len(), 1);
        assert_eq!(t1.len(), 1);
        match (&t0[0], &t1[0]) {
            (
                DrawPrimitive::Slice {
                    end_ns: e0,
                    x_end: xe0,
                    ..
                },
                DrawPrimitive::Slice {
                    start_ns: s1,
                    x_start: xs1,
                    ..
                },
            ) => {
                assert_eq!(*e0, span);
                assert_eq!(*s1, span);
                assert!((*xe0 - TILE_WIDTH_PX as f32).abs() < 1e-3);
                assert!(xs1.abs() < 1e-3);
            }
            other => panic!("expected clipped slices across tile boundary, got {other:?}"),
        }
    }
}
