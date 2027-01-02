//! Cross-frame power-of-two LoD tile cache with sync fast path for small lanes
//! and coarser-tile fallback when a tile is still computing.

use std::collections::VecDeque;
use std::sync::Arc;

use insights_model::{DepthLane, SampleLane, Track};
use insights_query::{
    DrawPrimitive, TileKey, query_lane_tile_lod, query_sample_lane_tile_lod,
    tile_level_for_ns_per_px, tile_span_ns, visible_tile_range,
};
use rustc_hash::{FxHashMap, FxHashSet};

const DEFAULT_MAX_TILES: usize = 2_048;
/// Lanes with fewer slices than this compute synchronously with zero latency.
pub(super) const SYNC_FAST_PATH_SLICES: usize = 4_096;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct FullTileKey {
    session_gen: u64,
    tile: TileKey,
}

/// Bounded LRU tile cache indexed by `(session_gen, TileKey)`.
pub(super) struct TileCache {
    max_tiles: usize,
    entries: FxHashMap<FullTileKey, Arc<Vec<DrawPrimitive>>>,
    order: VecDeque<FullTileKey>,
    in_flight: FxHashSet<FullTileKey>,
    pending_tiles: Vec<(u64, TileKey)>,
}

impl Default for TileCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_TILES)
    }
}

impl TileCache {
    pub(super) fn new(max_tiles: usize) -> Self {
        Self {
            max_tiles: max_tiles.max(16),
            entries: FxHashMap::default(),
            order: VecDeque::new(),
            in_flight: FxHashSet::default(),
            pending_tiles: Vec::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.in_flight.clear();
        self.pending_tiles.clear();
    }

    pub(super) fn take_pending_tiles(&mut self) -> Vec<(u64, TileKey)> {
        std::mem::take(&mut self.pending_tiles)
    }

    pub(super) fn release_in_flight(&mut self, session_gen: u64, tile: TileKey) {
        self.in_flight.remove(&FullTileKey { session_gen, tile });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn get(&self, session_gen: u64, tile: TileKey) -> Option<&Arc<Vec<DrawPrimitive>>> {
        self.entries.get(&FullTileKey { session_gen, tile })
    }

    pub(super) fn insert(
        &mut self,
        session_gen: u64,
        tile: TileKey,
        primitives: Arc<Vec<DrawPrimitive>>,
    ) {
        let key = FullTileKey { session_gen, tile };
        self.in_flight.remove(&key);
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.entries.entry(key) {
            e.insert(primitives);
            return;
        }
        while self.entries.len() >= self.max_tiles {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key);
        self.entries.insert(key, primitives);
    }

    /// Queries visible tiles for a timed [`DepthLane`], projecting cached or freshly
    /// computed tile-local coordinates into viewport space `[0, viewport_px]`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn query_lane(
        &mut self,
        session_gen: u64,
        track: &Track,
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
        let ns_per_px = (t_end - t_start) as f64 / viewport_px as f64;
        let level = tile_level_for_ns_per_px(ns_per_px);
        let span = tile_span_ns(level);
        let scale = (viewport_px as f64) / (t_end - t_start) as f64;
        let allow_sync = lane.len() <= SYNC_FAST_PATH_SLICES;

        for tile_index in visible_tile_range(t_start, t_end, level) {
            let key = TileKey {
                track_id: track.id,
                depth,
                level,
                tile_index,
            };
            let tile_start = tile_index.saturating_mul(span);
            let tile_end = tile_start.saturating_add(span);
            let clip_start = t_start.max(tile_start);
            let clip_end = t_end.min(tile_end);

            if let Some(prims) = self.get(session_gen, key) {
                project_primitives(prims, clip_start, clip_end, t_start, scale, out);
                continue;
            }
            if allow_sync {
                let prims = Arc::new(query_lane_tile_lod(lane, depth, level, tile_index));
                self.insert(session_gen, key, prims.clone());
                project_primitives(&prims, clip_start, clip_end, t_start, scale, out);
                continue;
            }
            // Coarser cached-tile fallback while scheduling the fine tile off-thread.
            if let Some((_fb_start, _fb_span, fb_prims)) =
                self.find_coarser_fallback(session_gen, key)
            {
                project_primitives(&fb_prims, clip_start, clip_end, t_start, scale, out);
                let full_key = FullTileKey {
                    session_gen,
                    tile: key,
                };
                if self.in_flight.insert(full_key) {
                    self.pending_tiles.push((session_gen, key));
                }
            } else {
                let prims = Arc::new(query_lane_tile_lod(lane, depth, level, tile_index));
                self.insert(session_gen, key, prims.clone());
                project_primitives(&prims, clip_start, clip_end, t_start, scale, out);
            }
        }
    }

    /// Queries visible tiles for a [`SampleLane`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn query_sample_lane(
        &mut self,
        session_gen: u64,
        track: &Track,
        lane: &SampleLane,
        t_start: u64,
        t_end: u64,
        viewport_px: u32,
        out: &mut Vec<DrawPrimitive>,
    ) {
        if t_start >= t_end || viewport_px == 0 || lane.is_empty() {
            return;
        }
        let ns_per_px = (t_end - t_start) as f64 / viewport_px as f64;
        let level = tile_level_for_ns_per_px(ns_per_px);
        let visible = lane.interval_range(t_start, t_end);
        if visible.is_empty() {
            return;
        }
        let scale = (viewport_px as f64) / (t_end - t_start) as f64;

        for tile_index in visible_tile_range(t_start, t_end, level) {
            let key = TileKey {
                track_id: track.id,
                depth: 0,
                level,
                tile_index,
            };
            let prims = if let Some(prims) = self.get(session_gen, key) {
                prims.clone()
            } else {
                let prims = Arc::new(query_sample_lane_tile_lod(lane, level, tile_index));
                self.insert(session_gen, key, prims.clone());
                prims
            };
            // A sample bucket ends at its last point, inclusively. Clip by
            // index so coincident samples and partial buckets keep exact hits.
            for primitive in prims.iter() {
                let DrawPrimitive::Aggregate {
                    first_slice_index,
                    count,
                    pixel_bucket,
                    ..
                } = *primitive
                else {
                    continue;
                };
                let first = first_slice_index.max(visible.start);
                let end = (first_slice_index + count).min(visible.end);
                if first >= end {
                    continue;
                }
                let start_ns = lane.timestamp_ns(first);
                let end_ns = lane.timestamp_ns(end - 1);
                out.push(DrawPrimitive::Aggregate {
                    depth: 0,
                    first_slice_index: first,
                    start_ns,
                    end_ns,
                    active_duration_ns: 0,
                    count: end - first,
                    name_id: None,
                    pixel_bucket,
                    x_start: ((start_ns - t_start) as f64 * scale) as f32,
                    x_end: ((end_ns - t_start) as f64 * scale) as f32,
                });
            }
        }
    }

    fn find_coarser_fallback(
        &self,
        session_gen: u64,
        key: TileKey,
    ) -> Option<(u64, u64, Arc<Vec<DrawPrimitive>>)> {
        let mut parent_index = key.tile_index;
        for delta in 1..=3_u8 {
            let level = key.level.saturating_add(delta);
            parent_index >>= 1;
            let parent_key = TileKey {
                level,
                tile_index: parent_index,
                ..key
            };
            if let Some(prims) = self.get(session_gen, parent_key) {
                let span = tile_span_ns(level);
                return Some((parent_index.saturating_mul(span), span, prims.clone()));
            }
        }
        None
    }
}

fn project_primitives(
    prims: &[DrawPrimitive],
    clip_start: u64,
    clip_end: u64,
    vis_start: u64,
    scale: f64,
    out: &mut Vec<DrawPrimitive>,
) {
    if clip_start >= clip_end {
        return;
    }
    for p in prims {
        match *p {
            DrawPrimitive::Slice {
                depth,
                slice_index,
                start_ns,
                end_ns,
                name_id,
                ..
            } => {
                if start_ns >= clip_end || (end_ns <= clip_start && start_ns < clip_start) {
                    continue;
                }
                let s = start_ns.max(clip_start);
                let e = end_ns.min(clip_end);
                let x_start = ((s - vis_start) as f64 * scale) as f32;
                let x_end = ((e - vis_start) as f64 * scale) as f32;
                // Coalesce a single slice spanning adjacent 512px tile boundaries.
                if let Some(DrawPrimitive::Slice {
                    depth: prev_depth,
                    slice_index: prev_idx,
                    end_ns: prev_end,
                    x_end: prev_x_end,
                    ..
                }) = out.last_mut()
                    && *prev_depth == depth
                    && *prev_idx == slice_index
                {
                    *prev_end = (*prev_end).max(e);
                    *prev_x_end = prev_x_end.max(x_end);
                    continue;
                }
                out.push(DrawPrimitive::Slice {
                    depth,
                    slice_index,
                    start_ns: s,
                    end_ns: e,
                    name_id,
                    x_start,
                    x_end,
                });
            }
            DrawPrimitive::Aggregate {
                depth,
                first_slice_index,
                start_ns,
                end_ns,
                active_duration_ns,
                count,
                name_id,
                pixel_bucket,
                ..
            } => {
                if start_ns >= clip_end || (end_ns <= clip_start && start_ns < clip_start) {
                    continue;
                }
                let s = start_ns.max(clip_start);
                let e = end_ns.min(clip_end);
                out.push(DrawPrimitive::Aggregate {
                    depth,
                    first_slice_index,
                    start_ns: s,
                    end_ns: e,
                    active_duration_ns,
                    count,
                    name_id,
                    pixel_bucket,
                    x_start: ((s - vis_start) as f64 * scale) as f32,
                    x_end: ((e - vis_start) as f64 * scale) as f32,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{RawSlice, StringPool, Track, TrackKind};

    #[test]
    fn tile_cache_reuses_entries_and_falls_back_to_coarser_tile() {
        let mut strings = StringPool::default();
        let tname = strings.intern("Main");
        let cat = strings.intern("cpu");
        let work = strings.intern("Work");
        let track = Track::from_raw_slices(
            7,
            tname,
            TrackKind::Thread { tid: 1 },
            None,
            vec![RawSlice {
                start_ns: 0,
                dur_ns: 10_000,
                depth: 0,
                name_id: work,
                category_id: cat,
                correlation_key: None,
            }],
        );
        let lane = &track.lanes()[0];
        let mut cache = TileCache::new(32);
        let mut out = Vec::new();
        cache.query_lane(1, &track, lane, 0, 0, 10_000, 1000, &mut out);
        assert_eq!(out.len(), 1);
        assert!(cache.len() >= 1);

        // Coarser fallback probe
        let coarse_key = TileKey {
            track_id: 7,
            depth: 0,
            level: 5,
            tile_index: 0,
        };
        cache.insert(1, coarse_key, Arc::new(out.clone()));
        let child_key = TileKey {
            track_id: 7,
            depth: 0,
            level: 4,
            tile_index: 1,
        };
        assert!(cache.find_coarser_fallback(1, child_key).is_some());
    }

    #[test]
    fn coarser_fallback_clips_to_child_tile_without_duplicating_primitives() {
        let mut strings = StringPool::default();
        let tname = strings.intern("Main");
        let cat = strings.intern("cpu");
        let work = strings.intern("Work");
        let raw_slices: Vec<RawSlice> = (0..5_000_u64)
            .map(|i| RawSlice {
                start_ns: i * 1_024,
                dur_ns: 512,
                depth: 0,
                name_id: work,
                category_id: cat,
                correlation_key: None,
            })
            .collect();
        let track =
            Track::from_raw_slices(1, tname, TrackKind::Thread { tid: 1 }, None, raw_slices);
        let lane = &track.lanes()[0];
        let mut cache = TileCache::new(64);
        let parent_level = 14_u8;
        let parent_prims = Arc::new(query_lane_tile_lod(lane, 0, parent_level, 0));
        cache.insert(
            1,
            TileKey {
                track_id: 1,
                depth: 0,
                level: parent_level,
                tile_index: 0,
            },
            parent_prims.clone(),
        );

        let vis_start = 0_u64;
        let vis_end = 5_120_000_u64;
        let viewport_px = 1_000_u32;
        assert_eq!(
            tile_level_for_ns_per_px((vis_end - vis_start) as f64 / viewport_px as f64),
            13
        );
        assert_eq!(visible_tile_range(vis_start, vis_end, 13), 0..2);

        let mut out = Vec::new();
        cache.query_lane(
            1,
            &track,
            lane,
            0,
            vis_start,
            vis_end,
            viewport_px,
            &mut out,
        );

        let mut expected = Vec::new();
        let scale = viewport_px as f64 / (vis_end - vis_start) as f64;
        project_primitives(
            &parent_prims,
            vis_start,
            vis_end,
            vis_start,
            scale,
            &mut expected,
        );
        assert_eq!(out.len(), expected.len());
    }

    #[test]
    fn sample_lane_query_uses_half_open_boundaries() {
        use insights_model::{CallStackTable, RawSample, SampleKind};

        let mut strings = StringPool::default();
        let mut stacks = CallStackTable::default();
        let tname = strings.intern("Main · CPU samples/1");
        let f = strings.intern("App.tick");
        let stack_id = stacks.intern_frame(None, f);
        let lane = SampleLane::from_raw(
            vec![
                RawSample {
                    timestamp_ns: 0,
                    stack_id,
                    weight: 1,
                },
                RawSample {
                    timestamp_ns: 50,
                    stack_id,
                    weight: 1,
                },
                RawSample {
                    timestamp_ns: 100,
                    stack_id,
                    weight: 1,
                },
            ],
            Vec::new(),
        );
        let track = Track::from_samples(
            2,
            tname,
            TrackKind::Thread { tid: 1 },
            None,
            SampleKind::Cpu,
            lane,
        );
        let (_, sample_lane) = track.as_samples().unwrap();
        let mut cache = TileCache::new(32);

        let mut out = Vec::new();
        cache.query_sample_lane(1, &track, sample_lane, 0, 100, 100, &mut out);
        assert_eq!(out.len(), 2);
        let starts: Vec<u64> = out
            .iter()
            .map(|p| match p {
                DrawPrimitive::Aggregate { start_ns, .. }
                | DrawPrimitive::Slice { start_ns, .. } => *start_ns,
            })
            .collect();
        assert_eq!(starts, vec![0, 50]);

        let mut left_boundary = Vec::new();
        cache.query_sample_lane(1, &track, sample_lane, 50, 100, 100, &mut left_boundary);
        assert_eq!(left_boundary.len(), 1);
        match left_boundary[0] {
            DrawPrimitive::Aggregate { start_ns, .. } | DrawPrimitive::Slice { start_ns, .. } => {
                assert_eq!(start_ns, 50);
            }
        }
    }

    #[test]
    fn live_sample_bucket_at_left_edge() {
        use insights_model::{CallStackTable, RawSample, SampleKind, TrackKind};
        let mut stacks = CallStackTable::default();
        let stack_id = stacks.intern_frame(None, 1);
        let lane = SampleLane::from_raw(
            [0, 50]
                .into_iter()
                .map(|timestamp_ns| RawSample {
                    timestamp_ns,
                    stack_id,
                    weight: 1,
                })
                .collect(),
            vec![],
        );
        let track = Track::from_samples(
            0,
            0,
            TrackKind::Thread { tid: 42 },
            None,
            SampleKind::Cpu,
            lane,
        );
        let lane = track.as_samples().unwrap().1;
        let mut cache = TileCache::new(32);
        let mut out = Vec::new();
        cache.query_sample_lane(1, &track, lane, 50, 100_050, 1000, &mut out);
        assert_eq!(
            out.len(),
            1,
            "the sample at 50 belongs in the half-open window"
        );
        assert!(matches!(
            out[0],
            DrawPrimitive::Aggregate {
                first_slice_index: 1,
                count: 1,
                ..
            }
        ));
    }
    #[test]
    fn live_sample_cache_clips_indices_on_both_sides_of_coincident_points() {
        use insights_model::{RawSample, SampleKind};
        let lane = SampleLane::from_raw(
            [0, 10, 10, 20, 30, 30, 40]
                .into_iter()
                .map(|timestamp_ns| RawSample {
                    timestamp_ns,
                    stack_id: 0,
                    weight: 1,
                })
                .collect(),
            Vec::new(),
        );
        let track = Track::from_samples(
            1,
            0,
            TrackKind::Thread { tid: 1 },
            None,
            SampleKind::Cpu,
            lane,
        );
        let lane = track.as_samples().unwrap().1;
        let mut cache = TileCache::default();
        let mut out = Vec::new();
        for (lo, hi, first, count, last) in
            [(0, 60, 0, 7, 40), (10, 30, 1, 3, 20), (30, 40, 4, 2, 30)]
        {
            out.clear();
            // Warm the same tile at each scale before clipping it.
            let level = tile_level_for_ns_per_px((hi - lo) as f64);
            let key = TileKey {
                track_id: 1,
                depth: 0,
                level,
                tile_index: 0,
            };
            cache.insert(1, key, Arc::new(query_sample_lane_tile_lod(lane, level, 0)));
            cache.query_sample_lane(1, &track, lane, lo, hi, 1, &mut out);
            let mut indices = Vec::new();
            for bucket in &out {
                let DrawPrimitive::Aggregate {
                    first_slice_index,
                    count,
                    start_ns,
                    end_ns,
                    x_start,
                    x_end,
                    ..
                } = *bucket
                else {
                    panic!("expected a point bucket");
                };
                assert_eq!(start_ns, lane.timestamp_ns(first_slice_index));
                assert_eq!(end_ns, lane.timestamp_ns(first_slice_index + count - 1));
                assert!(x_start >= 0. && x_end < 1.);
                indices.extend(first_slice_index..first_slice_index + count);
            }
            assert_eq!(indices, (first..first + count).collect::<Vec<_>>());
            assert_eq!(lane.timestamp_ns(*indices.last().unwrap()), last);
        }
    }
}
