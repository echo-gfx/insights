//! Viewport LoD queries, derived marker summaries, session regression diffs, and counter LoD.
pub mod analysis;
pub mod comparison;

use std::collections::{BTreeMap, HashMap};

use insights_ir::{
    CounterTrack, DepthLane, FlowEdge, FlowKind, StringId, StringInterner, TraceSession, Track,
    TrackDomain, TrackId,
};
use serde::{Deserialize, Serialize};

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
    if t_start >= t_end || viewport_px == 0 || track.lanes.is_empty() {
        return Vec::new();
    }

    let capacity = ((viewport_px as usize) * track.lanes.len()).min(16_384);
    let mut primitives = Vec::with_capacity(capacity);
    for (depth, lane) in track.lanes.iter().enumerate() {
        let Ok(depth) = u16::try_from(depth) else {
            break;
        };
        query_lane_lod(lane, depth, t_start, t_end, viewport_px, &mut primitives);
    }
    primitives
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
    if t_start >= t_end || viewport_px == 0 || lane.slices.is_empty() {
        return;
    }

    let duration = (t_end - t_start) as f64;
    let range = lane.interval_range(t_start, t_end);
    let mut aggregate: Option<PendingAggregate> = None;

    let mut slice_index = range.start;
    while slice_index < range.end {
        let mut accepted_block = None;
        for level in (1..=lane.max_lod_level()).rev() {
            let width = 1_usize.checked_shl(level as u32).unwrap_or(usize::MAX);
            if width == usize::MAX
                || !slice_index.is_multiple_of(width)
                || slice_index.saturating_add(width) > range.end
            {
                continue;
            }
            let Some(block) = lane.lod_block(level, slice_index / width) else {
                continue;
            };
            let first = lane.slices[slice_index];
            let last = lane.slices[slice_index + width - 1];
            let block_end_ns = last.end_ns();
            if first.start_ns < t_start || block_end_ns > t_end {
                continue;
            }
            let first_bucket = pixel_bucket(first.start_ns, t_start, duration, viewport_px);
            let last_bucket = pixel_bucket(last.start_ns, t_start, duration, viewport_px);
            let max_width_px = block.max_duration_ns as f64 / duration * viewport_px as f64;
            let block_width_px =
                block_end_ns.saturating_sub(first.start_ns) as f64 / duration * viewport_px as f64;
            if max_width_px < 1.5 && (first_bucket == last_bucket || block_width_px < 1.5) {
                accepted_block = Some((width, block, first.start_ns, block_end_ns, first_bucket));
                break;
            }
        }

        if let Some((width, block, start_ns, block_end_ns, bucket)) = accepted_block {
            let x_start = ((start_ns - t_start) as f64 / duration * viewport_px as f64) as f32;
            let end_ns = block_end_ns.min(t_end);
            let x_end = ((end_ns - t_start) as f64 / duration * viewport_px as f64) as f32;
            append_aggregate(
                &mut aggregate,
                out,
                depth,
                start_ns,
                end_ns,
                block.total_duration_ns,
                width,
                block.name_id,
                bucket,
                x_start,
                x_end,
            );
            slice_index += width;
            continue;
        }

        let slice = lane.slices[slice_index];
        let slice_end = slice.end_ns();
        if slice_end > t_start && slice.start_ns < t_end {
            let visible_start = slice.start_ns.max(t_start);
            let visible_end = slice_end.min(t_end);
            let x_start = ((visible_start - t_start) as f64 / duration * viewport_px as f64) as f32;
            let x_end = ((visible_end - t_start) as f64 / duration * viewport_px as f64) as f32;
            if (x_end - x_start).max(0.0) < 1.5 {
                append_aggregate(
                    &mut aggregate,
                    out,
                    depth,
                    visible_start,
                    visible_end,
                    visible_end.saturating_sub(visible_start),
                    1,
                    Some(slice.name_id),
                    pixel_bucket(visible_start, t_start, duration, viewport_px),
                    x_start,
                    x_end,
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
                    name_id: slice.name_id,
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

fn pixel_bucket(timestamp_ns: u64, t_start: u64, duration_ns: f64, viewport_px: u32) -> u32 {
    (((timestamp_ns - t_start) as f64 / duration_ns * viewport_px as f64).floor() as u32)
        .min(viewport_px - 1)
}

#[allow(clippy::too_many_arguments)]
fn append_aggregate(
    aggregate: &mut Option<PendingAggregate>,
    primitives: &mut Vec<DrawPrimitive>,
    depth: u16,
    start_ns: u64,
    end_ns: u64,
    active_duration_ns: u64,
    count: usize,
    name_id: Option<StringId>,
    bucket: u32,
    x_start: f32,
    x_end: f32,
) {
    match aggregate {
        Some(current) if current.pixel_bucket == bucket && current.depth == depth => {
            current.end_ns = current.end_ns.max(end_ns);
            current.x_end = current.x_end.max(x_end);
            current.active_duration_ns = current
                .active_duration_ns
                .saturating_add(active_duration_ns);
            current.count += count;
            if current.name_id != name_id {
                current.name_id = None;
            }
        }
        Some(_) => {
            primitives.push(aggregate.take().expect("aggregate exists").finish());
            *aggregate = Some(PendingAggregate::new(
                depth,
                start_ns,
                end_ns,
                active_duration_ns,
                count,
                name_id,
                bucket,
                x_start,
                x_end,
            ));
        }
        None => {
            *aggregate = Some(PendingAggregate::new(
                depth,
                start_ns,
                end_ns,
                active_duration_ns,
                count,
                name_id,
                bucket,
                x_start,
                x_end,
            ));
        }
    }
}

struct PendingAggregate {
    depth: u16,
    start_ns: u64,
    end_ns: u64,
    active_duration_ns: u64,
    count: usize,
    name_id: Option<StringId>,
    pixel_bucket: u32,
    x_start: f32,
    x_end: f32,
}

impl PendingAggregate {
    #[allow(clippy::too_many_arguments)]
    fn new(
        depth: u16,
        start_ns: u64,
        end_ns: u64,
        active_duration_ns: u64,
        count: usize,
        name_id: Option<StringId>,
        pixel_bucket: u32,
        x_start: f32,
        x_end: f32,
    ) -> Self {
        Self {
            depth,
            start_ns,
            end_ns,
            active_duration_ns,
            count,
            name_id,
            pixel_bucket,
            x_start,
            x_end,
        }
    }

    fn finish(self) -> DrawPrimitive {
        DrawPrimitive::Aggregate {
            depth: self.depth,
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct CounterBucket {
    pub x_start: f32,
    pub x_end: f32,
    pub timestamp_ns: u64,
    pub min_value: f64,
    pub max_value: f64,
    pub last_value: f64,
    pub sample_count: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CounterLodResult {
    pub buckets: Vec<CounterBucket>,
    pub visible_min: f64,
    pub visible_max: f64,
    pub track_min: f64,
    pub track_max: f64,
}

/// Downsamples a counter track to at most one bucket per viewport pixel while preserving peaks.
pub fn query_counter_lod(
    track: &CounterTrack,
    t_start: u64,
    t_end: u64,
    viewport_px: u32,
) -> CounterLodResult {
    if t_start >= t_end || viewport_px == 0 || track.samples.is_empty() {
        return CounterLodResult::default();
    }

    let mut track_min = f64::INFINITY;
    let mut track_max = f64::NEG_INFINITY;
    for sample in &track.samples {
        if sample.value.is_finite() {
            track_min = track_min.min(sample.value);
            track_max = track_max.max(sample.value);
        }
    }
    if !track_min.is_finite() || !track_max.is_finite() {
        return CounterLodResult::default();
    }

    let raw_start = track.samples.partition_point(|s| s.timestamp_ns < t_start);
    let raw_end = track.samples.partition_point(|s| s.timestamp_ns <= t_end);
    let start = raw_start.saturating_sub(1);
    let end = (raw_end + 1).min(track.samples.len());
    if start >= end {
        return CounterLodResult {
            buckets: Vec::new(),
            visible_min: track_min,
            visible_max: track_max,
            track_min,
            track_max,
        };
    }

    let duration = (t_end - t_start) as f64;
    let width_f = viewport_px as f64;
    let mut buckets: Vec<CounterBucket> =
        Vec::with_capacity((viewport_px as usize).min(end - start));
    let mut visible_min = f64::INFINITY;
    let mut visible_max = f64::NEG_INFINITY;
    let mut current_bucket: Option<(u32, CounterBucket)> = None;

    for sample in &track.samples[start..end] {
        if !sample.value.is_finite() {
            continue;
        }
        visible_min = visible_min.min(sample.value);
        visible_max = visible_max.max(sample.value);

        let clamped_ts = sample.timestamp_ns.clamp(t_start, t_end);
        let x = ((clamped_ts - t_start) as f64 / duration * width_f) as f32;
        let bucket_idx = pixel_bucket(clamped_ts, t_start, duration, viewport_px);

        match &mut current_bucket {
            Some((idx, bucket)) if *idx == bucket_idx => {
                bucket.x_end = bucket.x_end.max(x);
                bucket.timestamp_ns = sample.timestamp_ns;
                bucket.min_value = bucket.min_value.min(sample.value);
                bucket.max_value = bucket.max_value.max(sample.value);
                bucket.last_value = sample.value;
                bucket.sample_count += 1;
            }
            Some(_) => {
                buckets.push(current_bucket.take().expect("bucket exists").1);
                current_bucket = Some((
                    bucket_idx,
                    CounterBucket {
                        x_start: x,
                        x_end: x,
                        timestamp_ns: sample.timestamp_ns,
                        min_value: sample.value,
                        max_value: sample.value,
                        last_value: sample.value,
                        sample_count: 1,
                    },
                ));
            }
            None => {
                current_bucket = Some((
                    bucket_idx,
                    CounterBucket {
                        x_start: x,
                        x_end: x,
                        timestamp_ns: sample.timestamp_ns,
                        min_value: sample.value,
                        max_value: sample.value,
                        last_value: sample.value,
                        sample_count: 1,
                    },
                ));
            }
        }
    }

    if let Some((_, bucket)) = current_bucket {
        buckets.push(bucket);
    }

    if !visible_min.is_finite() || !visible_max.is_finite() {
        visible_min = track_min;
        visible_max = track_max;
    }

    CounterLodResult {
        buckets,
        visible_min,
        visible_max,
        track_min,
        track_max,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerStatistics {
    pub mean_ns: f64,
    pub min_ns: u64,
    pub max_ns: u64,
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub call_count: u64,
}

/// Compact derived marker summary scoped to a single [`TrackDomain`] with precomputed percentiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerSummary {
    pub domain: TrackDomain,
    pub path: Vec<String>,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub stats: MarkerStatistics,
}

#[derive(Default)]
struct MarkerAccumulator {
    self_time_ns: u64,
    inclusive_time_ns: u64,
    durations_ns: Vec<u64>,
}

struct TrieNode {
    domain: TrackDomain,
    name_id: StringId,
    parent: Option<u32>,
    children: HashMap<StringId, u32>,
    acc: MarkerAccumulator,
}

#[derive(Default)]
struct MarkerTrie {
    nodes: Vec<TrieNode>,
    cpu_roots: HashMap<StringId, u32>,
    gpu_roots: HashMap<StringId, u32>,
    other_roots: HashMap<StringId, u32>,
}

impl MarkerTrie {
    fn root_child(&mut self, domain: TrackDomain, name_id: StringId) -> u32 {
        let roots = match domain {
            TrackDomain::Cpu => &mut self.cpu_roots,
            TrackDomain::Gpu => &mut self.gpu_roots,
            TrackDomain::Other => &mut self.other_roots,
        };
        if let Some(&id) = roots.get(&name_id) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("marker trie exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: None,
            children: HashMap::new(),
            acc: MarkerAccumulator::default(),
        });
        roots.insert(name_id, id);
        id
    }

    fn child(&mut self, parent_id: u32, domain: TrackDomain, name_id: StringId) -> u32 {
        if let Some(&id) = self.nodes[parent_id as usize].children.get(&name_id) {
            return id;
        }
        let id = u32::try_from(self.nodes.len()).expect("marker trie exceeds u32::MAX nodes");
        self.nodes.push(TrieNode {
            domain,
            name_id,
            parent: Some(parent_id),
            children: HashMap::new(),
            acc: MarkerAccumulator::default(),
        });
        self.nodes[parent_id as usize].children.insert(name_id, id);
        id
    }

    fn record(&mut self, node_id: u32, dur_ns: u64, child_time_ns: u64) {
        let acc = &mut self.nodes[node_id as usize].acc;
        acc.inclusive_time_ns = acc.inclusive_time_ns.saturating_add(dur_ns);
        acc.self_time_ns = acc
            .self_time_ns
            .saturating_add(dur_ns.saturating_sub(child_time_ns));
        acc.durations_ns.push(dur_ns);
    }

    fn resolve_path(&self, node_id: u32, session: &TraceSession) -> Vec<String> {
        let mut ids = Vec::new();
        let mut cursor = Some(node_id);
        while let Some(id) = cursor {
            let node = &self.nodes[id as usize];
            ids.push(node.name_id);
            cursor = node.parent;
        }
        ids.reverse();
        ids.into_iter()
            .map(|id| session.strings.get(id).unwrap_or("Unknown").to_owned())
            .collect()
    }
}

/// Derives hierarchical marker summaries uniformly from `session.tracks` without retaining
/// per-call duration vectors in memory.
pub fn summarize_markers(session: &TraceSession) -> Vec<MarkerSummary> {
    summarize_markers_in_range(session, None, None)
}

/// Derives hierarchical marker summaries isolated by [`TrackDomain`], optionally clipped to
/// `time_range` and filtered to a single domain.
pub fn summarize_markers_in_range(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    domain_filter: Option<TrackDomain>,
) -> Vec<MarkerSummary> {
    if let Some((t_start, t_end)) = time_range
        && t_start >= t_end
    {
        return Vec::new();
    }

    let mut trie = MarkerTrie::default();

    for track in &session.tracks {
        let domain = track.domain();
        if domain_filter.is_some_and(|filter| filter != domain) || track.lanes.is_empty() {
            continue;
        }

        let ranges: Vec<std::ops::Range<usize>> = track
            .lanes
            .iter()
            .map(|lane| match time_range {
                Some((t0, t1)) => lane.interval_range(t0, t1),
                None => 0..lane.slices.len(),
            })
            .collect();

        let clipped_span = |start_ns: u64, end_ns: u64| -> (u64, u64) {
            match time_range {
                Some((t0, t1)) => (start_ns.max(t0), end_ns.min(t1)),
                None => (start_ns, end_ns),
            }
        };

        let mut child_times: Vec<Vec<u64>> = ranges
            .iter()
            .map(|range| vec![0_u64; range.len()])
            .collect();

        // Bottom-up pass: accumulate clipped child durations into enclosing parent slices.
        for depth in (1..track.lanes.len()).rev() {
            let parent_range = &ranges[depth - 1];
            let child_range = &ranges[depth];
            if parent_range.is_empty() || child_range.is_empty() {
                continue;
            }
            let parents = &track.lanes[depth - 1].slices[parent_range.clone()];
            let children = &track.lanes[depth].slices[child_range.clone()];
            let mut parent_idx = 0;
            for child in children {
                let child_end = child.end_ns();
                while parent_idx < parents.len() && parents[parent_idx].end_ns() <= child.start_ns {
                    parent_idx += 1;
                }
                if parent_idx < parents.len()
                    && parents[parent_idx].start_ns <= child.start_ns
                    && parents[parent_idx].end_ns() >= child_end
                {
                    let (cs, ce) = clipped_span(child.start_ns, child_end);
                    let dur = ce.saturating_sub(cs);
                    child_times[depth - 1][parent_idx] =
                        child_times[depth - 1][parent_idx].saturating_add(dur);
                }
            }
        }

        // Top-down pass: resolve Trie node IDs without allocating path vectors per slice.
        let mut parent_nodes: Vec<u32> = Vec::new();
        for depth in 0..track.lanes.len() {
            let range = &ranges[depth];
            let slices = &track.lanes[depth].slices[range.clone()];
            let mut current_nodes = Vec::with_capacity(slices.len());
            if depth == 0 {
                for (index, slice) in slices.iter().enumerate() {
                    let node_id = trie.root_child(domain, slice.name_id);
                    let (s, e) = clipped_span(slice.start_ns, slice.end_ns());
                    let dur = e.saturating_sub(s);
                    trie.record(node_id, dur, child_times[depth][index]);
                    current_nodes.push(node_id);
                }
            } else {
                let parent_range = &ranges[depth - 1];
                let parents = &track.lanes[depth - 1].slices[parent_range.clone()];
                let mut parent_idx = 0;
                for (index, slice) in slices.iter().enumerate() {
                    let slice_end = slice.end_ns();
                    while parent_idx < parents.len()
                        && parents[parent_idx].end_ns() <= slice.start_ns
                    {
                        parent_idx += 1;
                    }
                    let node_id = if parent_idx < parents.len()
                        && parents[parent_idx].start_ns <= slice.start_ns
                        && parents[parent_idx].end_ns() >= slice_end
                    {
                        trie.child(parent_nodes[parent_idx], domain, slice.name_id)
                    } else {
                        trie.root_child(domain, slice.name_id)
                    };
                    let (s, e) = clipped_span(slice.start_ns, slice_end);
                    let dur = e.saturating_sub(s);
                    trie.record(node_id, dur, child_times[depth][index]);
                    current_nodes.push(node_id);
                }
            }
            parent_nodes = current_nodes;
        }
    }

    let mut summaries = Vec::with_capacity(trie.nodes.len());
    for node_idx in 0..trie.nodes.len() {
        let node_id = node_idx as u32;
        let path = trie.resolve_path(node_id, session);
        let node = &mut trie.nodes[node_idx];
        node.acc.durations_ns.sort_unstable();
        let call_count = node.acc.durations_ns.len() as u64;
        let mean_ns = if call_count == 0 {
            0.0
        } else {
            node.acc.inclusive_time_ns as f64 / call_count as f64
        };
        let min_ns = node.acc.durations_ns.first().copied().unwrap_or(0);
        let max_ns = node.acc.durations_ns.last().copied().unwrap_or(0);
        let p50_ns = percentile(&node.acc.durations_ns, 50);
        let p95_ns = percentile(&node.acc.durations_ns, 95);
        let p99_ns = percentile(&node.acc.durations_ns, 99);
        let self_time_ns = node.acc.self_time_ns;
        let inclusive_time_ns = node.acc.inclusive_time_ns;
        let domain = node.domain;
        // Release raw duration storage immediately after percentiles are computed.
        node.acc.durations_ns = Vec::new();
        summaries.push(MarkerSummary {
            domain,
            path,
            self_time_ns,
            inclusive_time_ns,
            stats: MarkerStatistics {
                mean_ns,
                min_ns,
                max_ns,
                p50_ns,
                p95_ns,
                p99_ns,
                call_count,
            },
        });
    }

    summaries.sort_by(|left, right| {
        right
            .stats
            .mean_ns
            .total_cmp(&left.stats.mean_ns)
            .then_with(|| left.domain.cmp(&right.domain))
            .then_with(|| left.path.cmp(&right.path))
    });
    summaries
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerDiff {
    pub domain: TrackDomain,
    pub path: Vec<String>,
    pub base: Option<MarkerStatistics>,
    pub head: Option<MarkerStatistics>,
    pub mean_delta_ns: Option<f64>,
    pub mean_delta_percent: Option<f64>,
    pub p95_delta_ns: Option<i64>,
    pub p99_delta_ns: Option<i64>,
    pub call_count_delta: Option<i64>,
}

/// Compares two sessions in O(M) using hash-indexed marker summaries aligned by `(domain, path)`.
pub fn diff_sessions(base: &TraceSession, head: &TraceSession) -> Vec<MarkerDiff> {
    let base_summaries = summarize_markers(base);
    let head_summaries = summarize_markers(head);
    diff_summaries(&base_summaries, &head_summaries)
}

/// Compares two precomputed marker summary slices in O(M), keeping CPU and GPU paths isolated.
pub fn diff_summaries(base: &[MarkerSummary], head: &[MarkerSummary]) -> Vec<MarkerDiff> {
    let base_map: HashMap<(TrackDomain, &[String]), &MarkerSummary> = base
        .iter()
        .map(|summary| ((summary.domain, summary.path.as_slice()), summary))
        .collect();
    let head_map: HashMap<(TrackDomain, &[String]), &MarkerSummary> = head
        .iter()
        .map(|summary| ((summary.domain, summary.path.as_slice()), summary))
        .collect();

    let mut diffs = Vec::with_capacity(base_map.len().max(head_map.len()));
    for (&(domain, path), base_summary) in &base_map {
        let head_stats = head_map.get(&(domain, path)).map(|summary| summary.stats);
        diffs.push(build_diff(
            domain,
            path.to_vec(),
            Some(base_summary.stats),
            head_stats,
        ));
    }
    for (&(domain, path), head_summary) in &head_map {
        if !base_map.contains_key(&(domain, path)) {
            diffs.push(build_diff(
                domain,
                path.to_vec(),
                None,
                Some(head_summary.stats),
            ));
        }
    }

    diffs.sort_by(|left, right| {
        right
            .mean_delta_ns
            .unwrap_or(f64::NEG_INFINITY)
            .total_cmp(&left.mean_delta_ns.unwrap_or(f64::NEG_INFINITY))
            .then_with(|| left.domain.cmp(&right.domain))
            .then_with(|| left.path.cmp(&right.path))
    });
    diffs
}

fn build_diff(
    domain: TrackDomain,
    path: Vec<String>,
    base: Option<MarkerStatistics>,
    head: Option<MarkerStatistics>,
) -> MarkerDiff {
    let mean_delta_ns = base
        .zip(head)
        .map(|(before, after)| after.mean_ns - before.mean_ns);
    let mean_delta_percent = base
        .zip(head)
        .filter(|(before, _)| before.mean_ns != 0.0)
        .map(|(before, after)| (after.mean_ns - before.mean_ns) / before.mean_ns * 100.0);
    let p95_delta_ns = base
        .zip(head)
        .map(|(before, after)| after.p95_ns as i64 - before.p95_ns as i64);
    let p99_delta_ns = base
        .zip(head)
        .map(|(before, after)| after.p99_ns as i64 - before.p99_ns as i64);
    let call_count_delta = base
        .zip(head)
        .map(|(before, after)| after.call_count as i64 - before.call_count as i64);
    MarkerDiff {
        domain,
        path,
        base,
        head,
        mean_delta_ns,
        mean_delta_percent,
        p95_delta_ns,
        p99_delta_ns,
        call_count_delta,
    }
}

/// Nearest-rank percentile over a pre-sorted slice of nanosecond durations.
pub fn percentile(sorted_values: &[u64], pct: usize) -> u64 {
    if sorted_values.is_empty() {
        return 0;
    }
    let rank = (pct * sorted_values.len()).div_ceil(100).max(1);
    sorted_values[rank.saturating_sub(1).min(sorted_values.len() - 1)]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GpuBubble {
    pub track_id: TrackId,
    pub track_name: String,
    pub depth: u16,
    pub start_ns: u64,
    pub end_ns: u64,
    pub duration_ns: u64,
    pub prev_slice_name: String,
    pub next_slice_name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct GpuBubbleReport {
    pub bubbles: Vec<GpuBubble>,
    pub track_gap_count: usize,
    pub queue_overlap_ns: BTreeMap<String, u64>,
    pub total_active_ns: u64,
    pub total_bubble_ns: u64,
    /// Union of visible intervals divided by the span between first and last observed work.
    pub coverage_percent: f64,
    pub overlap_ns: u64,
    pub observed_span_ns: u64,
}

impl GpuBubbleReport {
    pub fn largest_bubbles(&self, limit: usize) -> Vec<&GpuBubble> {
        let mut sorted: Vec<&GpuBubble> = self.bubbles.iter().collect();
        sorted.sort_by(|a, b| {
            b.duration_ns
                .cmp(&a.duration_ns)
                .then_with(|| a.start_ns.cmp(&b.start_ns))
        });
        sorted.truncate(limit);
        sorted
    }
}

fn is_frame_container_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "frame" || lower.starts_with("frame ") || lower.starts_with("frame#")
}

/// Returns the lane depth holding GPU render passes for bubble detection and visualization.
///
/// Explicit frame wrappers describe the measurement window. Use their
/// children, or omit a wrapper-only track from observed GPU work.
pub fn gpu_pass_lane_depth(track: &Track, strings: &StringInterner) -> Option<u16> {
    if track.domain() != TrackDomain::Gpu || track.lanes.is_empty() {
        return None;
    }
    let root_slices = &track.lanes[0].slices;
    if !root_slices.is_empty()
        && root_slices
            .iter()
            .all(|slice| is_frame_container_name(strings.get(slice.name_id).unwrap_or("")))
    {
        track
            .lanes
            .get(1)
            .filter(|l| !l.slices.is_empty())
            .map(|_| 1)
    } else {
        Some(0)
    }
}

/// Detects idle gaps (`>= min_gap_ns`) between consecutive GPU render passes across GPU tracks.
pub fn detect_gpu_bubbles(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    min_gap_ns: u64,
) -> GpuBubbleReport {
    gpu_coverage(session, time_range, min_gap_ns, true)
}

const QUEUE_PAIRS: [(usize, usize, &str); 3] = [
    (0, 1, "graphics_compute"),
    (0, 2, "graphics_copy"),
    (1, 2, "compute_copy"),
];

// Summary-only queries need the union, overlap and number of gaps without
// allocating a list of labels for every gap in a large recording.
fn gpu_coverage(
    session: &TraceSession,
    time_range: Option<(u64, u64)>,
    min_gap_ns: u64,
    include_details: bool,
) -> GpuBubbleReport {
    if let Some((t_start, t_end)) = time_range
        && t_start >= t_end
    {
        return GpuBubbleReport::default();
    }

    let mut bubbles = Vec::new();
    let mut track_gap_count = 0;
    let mut classes = Vec::new();
    // Each lane is sorted. Merge their endpoints with a bounded heap rather
    // than copying/sorting millions of start/end events.
    let mut lanes = Vec::new();

    for track in &session.tracks {
        let Some(depth) = gpu_pass_lane_depth(track, &session.strings) else {
            continue;
        };
        let Some(lane) = track.lanes.get(depth as usize) else {
            continue;
        };
        let range = match time_range {
            Some((t0, t1)) => lane.interval_range(t0, t1),
            None => 0..lane.slices.len(),
        };
        if range.is_empty() {
            continue;
        }
        let track_name = session.strings.get(track.name_id).unwrap_or("GPU Queue");
        let name = track_name.to_ascii_lowercase();
        let class = [
            &["graphics", "universal"][..],
            &["compute"],
            &["copy", "transfer", "dma"],
        ]
        .iter()
        .position(|labels| labels.iter().any(|n| name.contains(n)));
        classes.push(class);

        let mut prev_end: Option<u64> = None;
        let mut prev_name_id: Option<StringId> = None;
        lanes.push(&lane.slices[range.clone()]);

        if !include_details {
            continue;
        }
        for slice in &lane.slices[range] {
            let (s_start, s_end) = match time_range {
                Some((t0, t1)) => (slice.start_ns.max(t0), slice.end_ns().min(t1)),
                None => (slice.start_ns, slice.end_ns()),
            };
            if s_end <= s_start {
                continue;
            }

            if let (Some(p_end), Some(p_name_id)) = (prev_end, prev_name_id) {
                if s_start > p_end {
                    let gap = s_start - p_end;

                    if gap >= min_gap_ns {
                        bubbles.push(GpuBubble {
                            track_id: track.id,
                            track_name: track_name.to_owned(),
                            depth,
                            start_ns: p_end,
                            end_ns: s_start,
                            duration_ns: gap,
                            prev_slice_name: session
                                .strings
                                .get(p_name_id)
                                .unwrap_or("Unknown")
                                .to_owned(),
                            next_slice_name: session
                                .strings
                                .get(slice.name_id)
                                .unwrap_or("Unknown")
                                .to_owned(),
                        });
                    }
                }
                if s_end >= p_end {
                    prev_end = Some(s_end);
                    prev_name_id = Some(slice.name_id);
                }
            } else {
                prev_end = Some(s_end);
                prev_name_id = Some(slice.name_id);
            }
        }
    }

    bubbles.sort_unstable_by_key(|b| (b.start_ns, b.track_id));
    // A queue gap is only a gap in observed work if no other queue covers it.
    use std::cmp::Reverse;
    let mut endpoints = std::collections::BinaryHeap::new();
    let (lo, hi) = time_range.unwrap_or((0, u64::MAX));
    for (idx, lane) in lanes.iter().enumerate() {
        endpoints.push(Reverse((lane[0].start_ns.max(lo), idx, 0usize, false)));
    }
    let first = endpoints.peek().map_or(0, |e| e.0.0);
    let mut last = first;
    let (mut active, mut total_active_ns, mut total_bubble_ns, mut overlap_ns) = (0usize, 0, 0, 0);
    let mut active_class = [0usize; 3];
    let mut observed = [false; 3];
    let mut pair_overlap = [0u64; 3];
    while let Some(Reverse((ts, lane, i, end))) = endpoints.pop() {
        let dt = ts.saturating_sub(last);
        if dt > 0 && active >= 2 {
            for (j, (a, b, _)) in QUEUE_PAIRS.iter().copied().enumerate() {
                if active_class[a] > 0 && active_class[b] > 0 {
                    pair_overlap[j] += dt;
                }
            }
        }
        if let Some(class) = classes[lane] {
            if end {
                active_class[class] -= 1;
                observed[class] |= ts > lanes[lane][i].start_ns.max(lo);
            } else {
                active_class[class] += 1;
            }
        }
        if active > 0 {
            total_active_ns += dt;
        } else if dt >= min_gap_ns {
            total_bubble_ns += dt;
        }
        if active >= 2 {
            overlap_ns += dt;
        }
        last = ts;
        if end {
            active -= 1;
            if let Some(next) = lanes[lane].get(i + 1) {
                if next.start_ns > ts && next.start_ns - ts >= min_gap_ns {
                    track_gap_count += 1;
                }
                endpoints.push(Reverse((next.start_ns.max(lo), lane, i + 1, false)));
            }
        } else {
            active += 1;
            endpoints.push(Reverse((
                lanes[lane][i].end_ns().min(hi).max(ts),
                lane,
                i,
                true,
            )));
        }
    }
    let observed_span_ns = last.saturating_sub(first);
    let queue_overlap_ns = QUEUE_PAIRS
        .into_iter()
        .zip(pair_overlap)
        .filter(|((a, b, _), _)| observed[*a] && observed[*b])
        .map(|((_, _, name), ns)| (name.to_owned(), ns))
        .collect();
    GpuBubbleReport {
        bubbles,
        track_gap_count,
        queue_overlap_ns,
        total_active_ns,
        total_bubble_ns,
        overlap_ns,
        observed_span_ns,
        coverage_percent: total_active_ns as f64 / observed_span_ns.max(1) as f64 * 100.0,
    }
}

/// Returns causal flow edges intersecting `[t_start, t_end]`, capped to `limit` edges.
pub fn query_visible_flows(
    session: &TraceSession,
    t_start: u64,
    t_end: u64,
    limit: usize,
) -> Vec<FlowEdge> {
    if t_start >= t_end || limit == 0 || session.flows.is_empty() {
        return Vec::new();
    }
    let visible: Vec<FlowEdge> = session
        .flows
        .iter()
        .copied()
        .filter(|edge| {
            let lo = edge.src_ts_ns.min(edge.dst_ts_ns);
            let hi = edge.src_ts_ns.max(edge.dst_ts_ns);
            hi >= t_start && lo <= t_end
        })
        .collect();

    if visible.len() <= limit {
        return visible;
    }

    // Prioritize CpuToGpu edges, then stride evenly across the viewport to keep 60fps.
    let cpu_to_gpu: Vec<FlowEdge> = visible
        .iter()
        .copied()
        .filter(|e| e.kind == FlowKind::CpuToGpu)
        .collect();
    let source = if cpu_to_gpu.len() >= limit {
        cpu_to_gpu
    } else {
        visible
    };
    let step = (source.len() as f64 / limit as f64).max(1.0);
    (0..limit)
        .map(|i| source[((i as f64 * step) as usize).min(source.len() - 1)])
        .collect()
}

/// Returns all causal flow edges entering or leaving a specific slice.
pub fn flows_for_slice(
    session: &TraceSession,
    track_id: TrackId,
    depth: u16,
    slice_index: usize,
) -> Vec<FlowEdge> {
    let Ok(idx) = u32::try_from(slice_index) else {
        return Vec::new();
    };
    session
        .flows
        .iter()
        .copied()
        .filter(|edge| {
            (edge.src_track_id == track_id
                && edge.src_depth == depth
                && edge.src_slice_index == idx)
                || (edge.dst_track_id == track_id
                    && edge.dst_depth == depth
                    && edge.dst_slice_index == idx)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BottomUpCaller {
    pub caller_path: Vec<String>,
    pub full_path: Vec<String>,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub call_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BottomUpEntry {
    pub domain: TrackDomain,
    pub name: String,
    pub self_time_ns: u64,
    pub inclusive_time_ns: u64,
    pub call_count: u64,
    pub mean_self_ns: f64,
    pub callers: Vec<BottomUpCaller>,
}

/// Aggregates flat marker summaries into a Bottom-Up self-time table with inverted caller paths.
pub fn summarize_bottom_up(markers: &[MarkerSummary]) -> Vec<BottomUpEntry> {
    let mut grouped: HashMap<(TrackDomain, String), BottomUpEntry> = HashMap::new();

    for marker in markers {
        let Some(leaf_name) = marker.path.last() else {
            continue;
        };
        let key = (marker.domain, leaf_name.clone());
        let entry = grouped.entry(key).or_insert_with(|| BottomUpEntry {
            domain: marker.domain,
            name: leaf_name.clone(),
            self_time_ns: 0,
            inclusive_time_ns: 0,
            call_count: 0,
            mean_self_ns: 0.0,
            callers: Vec::new(),
        });
        entry.self_time_ns = entry.self_time_ns.saturating_add(marker.self_time_ns);
        entry.inclusive_time_ns = entry
            .inclusive_time_ns
            .saturating_add(marker.inclusive_time_ns);
        entry.call_count = entry.call_count.saturating_add(marker.stats.call_count);

        let caller_path = if marker.path.len() > 1 {
            marker.path[..marker.path.len() - 1].to_vec()
        } else {
            Vec::new()
        };
        entry.callers.push(BottomUpCaller {
            caller_path,
            full_path: marker.path.clone(),
            self_time_ns: marker.self_time_ns,
            inclusive_time_ns: marker.inclusive_time_ns,
            call_count: marker.stats.call_count,
        });
    }

    let mut entries: Vec<BottomUpEntry> = grouped
        .into_values()
        .map(|mut entry| {
            entry.mean_self_ns = if entry.call_count > 0 {
                entry.self_time_ns as f64 / entry.call_count as f64
            } else {
                0.0
            };
            entry.callers.sort_by(|a, b| {
                b.self_time_ns
                    .cmp(&a.self_time_ns)
                    .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
                    .then_with(|| a.full_path.cmp(&b.full_path))
            });
            entry
        })
        .collect();

    entries.sort_by(|a, b| {
        b.self_time_ns
            .cmp(&a.self_time_ns)
            .then_with(|| b.inclusive_time_ns.cmp(&a.inclusive_time_ns))
            .then_with(|| a.domain.cmp(&b.domain))
            .then_with(|| a.name.cmp(&b.name))
    });
    entries
}

#[cfg(test)]
mod tests {
    use insights_ir::{CounterSample, RawSlice, StringInterner, TrackKind};

    use super::*;

    fn track_with_slices(slices: Vec<RawSlice>) -> Track {
        Track::from_raw_slices(
            0,
            0,
            TrackKind::GpuQueue {
                queue_name: "graphics".to_owned(),
            },
            None,
            slices,
        )
    }

    fn raw(start_ns: u64, dur_ns: u64, depth: u16, name_id: u32) -> RawSlice {
        RawSlice {
            start_ns,
            dur_ns,
            depth,
            name_id,
            category_id: 0,
            correlation_key: None,
        }
    }

    #[test]
    fn depth_lanes_preserve_flamegraph_hierarchy_and_skip_early_long_slices() {
        let track = track_with_slices(vec![
            raw(0, 100, 0, 1),
            raw(20, 2, 1, 2),
            raw(40, 5, 1, 3),
            raw(60, 10, 1, 4),
        ]);

        let visible = query_lod(&track, 50, 80, 600);
        assert_eq!(visible.len(), 2);
        assert!(matches!(
            visible[0],
            DrawPrimitive::Slice {
                depth: 0,
                slice_index: 0,
                ..
            }
        ));
        assert!(matches!(
            visible[1],
            DrawPrimitive::Slice {
                depth: 1,
                slice_index: 2,
                ..
            }
        ));
    }

    #[test]
    fn lod_merges_small_slices_and_tracks_active_duration_across_pixel_boundary() {
        let track = track_with_slices(vec![
            raw(0, 100, 0, 1),
            // Two tiny slices straddling a pixel boundary (bucket 0 and 1 at 10px/100ns => 10ns/px)
            raw(9, 1, 1, 7),
            raw(11, 2, 1, 7),
            raw(15, 1, 1, 8),
        ]);
        let primitives = query_lod(&track, 0, 100, 10);

        assert_eq!(primitives.len(), 3);
        assert!(matches!(
            &primitives[0],
            DrawPrimitive::Slice { depth: 0, .. }
        ));
        assert!(matches!(
            &primitives[1],
            DrawPrimitive::Aggregate {
                depth: 1,
                count: 2,
                active_duration_ns: 3,
                name_id: Some(7),
                pixel_bucket: 0,
                ..
            }
        ));
        assert!(matches!(
            &primitives[2],
            DrawPrimitive::Aggregate {
                depth: 1,
                count: 1,
                active_duration_ns: 1,
                name_id: Some(8),
                pixel_bucket: 1,
                ..
            }
        ));
    }

    #[test]
    fn summarize_and_diff_isolate_domains_and_clip_time_ranges() {
        let make_session = |cpu_durs: [u64; 2], gpu_durs: [u64; 2]| {
            let mut strings = StringInterner::default();
            let cpu_name = strings.intern("Render Thread");
            let gpu_name = strings.intern("Graphics Queue");
            let frame_id = strings.intern("Frame");
            let gbuffer_id = strings.intern("GBuffer");

            let mut cpu_slices = Vec::new();
            let mut gpu_slices = Vec::new();
            for (i, dur) in cpu_durs.into_iter().enumerate() {
                let start = (i as u64) * 1_000;
                cpu_slices.push(raw(start, 200, 0, frame_id));
                cpu_slices.push(raw(start + 10, dur, 1, gbuffer_id));
            }
            for (i, dur) in gpu_durs.into_iter().enumerate() {
                let start = (i as u64) * 1_000;
                gpu_slices.push(raw(start, 300, 0, frame_id));
                gpu_slices.push(raw(start + 20, dur, 1, gbuffer_id));
            }

            TraceSession {
                source_format: insights_ir::SourceFormat::Synthetic,
                metadata: Default::default(),
                checkpoints: Vec::new(),
                resources: Vec::new(),
                warnings: Vec::new(),
                device: Default::default(),
                start_ns: 0,
                end_ns: 2_000,
                strings,
                frames: Vec::new(),
                tracks: vec![
                    Track::from_raw_slices(
                        0,
                        cpu_name,
                        TrackKind::Thread { tid: 1 },
                        None,
                        cpu_slices,
                    ),
                    Track::from_raw_slices(
                        1,
                        gpu_name,
                        TrackKind::GpuQueue {
                            queue_name: "Graphics".to_owned(),
                        },
                        None,
                        gpu_slices,
                    ),
                ],
                counters: Vec::new(),
                flows: Vec::new(),
                correlation_anchors: Vec::new(),
            }
        };

        let base = make_session([10, 30], [50, 70]);
        let head = make_session([10, 30], [100, 140]);

        let base_summaries = summarize_markers(&base);
        let cpu_gbuffer = base_summaries
            .iter()
            .find(|m| m.domain == TrackDomain::Cpu && m.path == ["Frame", "GBuffer"])
            .unwrap();
        let gpu_gbuffer = base_summaries
            .iter()
            .find(|m| m.domain == TrackDomain::Gpu && m.path == ["Frame", "GBuffer"])
            .unwrap();
        assert_eq!(cpu_gbuffer.stats.mean_ns, 20.0);
        assert_eq!(cpu_gbuffer.stats.min_ns, 10);
        assert_eq!(cpu_gbuffer.stats.max_ns, 30);
        assert_eq!(gpu_gbuffer.stats.mean_ns, 60.0);

        let scoped = summarize_markers_in_range(&base, Some((0, 100)), Some(TrackDomain::Gpu));
        assert_eq!(scoped.len(), 2);
        let scoped_frame = scoped.iter().find(|m| m.path == ["Frame"]).unwrap();
        assert_eq!(scoped_frame.inclusive_time_ns, 100);
        assert_eq!(scoped_frame.self_time_ns, 50);

        let diff = diff_sessions(&base, &head);
        let gpu_diff = diff
            .iter()
            .find(|d| d.domain == TrackDomain::Gpu && d.path == ["Frame", "GBuffer"])
            .unwrap();
        assert_eq!(gpu_diff.mean_delta_ns, Some(60.0));
        assert_eq!(gpu_diff.mean_delta_percent, Some(100.0));
        assert_eq!(gpu_diff.p95_delta_ns, Some(70));
        assert_eq!(gpu_diff.p99_delta_ns, Some(70));
        assert_eq!(gpu_diff.call_count_delta, Some(0));

        let cpu_diff = diff
            .iter()
            .find(|d| d.domain == TrackDomain::Cpu && d.path == ["Frame", "GBuffer"])
            .unwrap();
        assert_eq!(cpu_diff.mean_delta_ns, Some(0.0));
    }

    #[test]
    fn counter_lod_preserves_peaks_and_boundaries() {
        let track = CounterTrack {
            name: "GPU Util".to_owned(),
            unit: Some("ratio".to_owned()),
            samples: vec![
                CounterSample {
                    timestamp_ns: 0,
                    value: 0.2,
                },
                CounterSample {
                    timestamp_ns: 1,
                    value: 0.9,
                },
                CounterSample {
                    timestamp_ns: 2,
                    value: 0.4,
                },
                CounterSample {
                    timestamp_ns: 50,
                    value: 0.6,
                },
                CounterSample {
                    timestamp_ns: 100,
                    value: 0.3,
                },
            ],
        };
        let result = query_counter_lod(&track, 0, 100, 10);
        assert_eq!(result.buckets.len(), 3);
        assert_eq!(result.buckets[0].min_value, 0.2);
        assert_eq!(result.buckets[0].max_value, 0.9);
        assert_eq!(result.buckets[0].last_value, 0.4);
        assert_eq!(result.buckets[0].sample_count, 3);
        assert_eq!(result.visible_max, 0.9);
        assert_eq!(result.track_min, 0.2);
    }

    #[test]
    fn detects_gpu_bubbles_on_frame_wrapped_and_flat_gpu_tracks() {
        let mut strings = StringInterner::default();
        let gfx_name = strings.intern("Graphics Queue");
        let frame_id = strings.intern("Frame");
        let shadow_id = strings.intern("ShadowPass");
        let gbuffer_id = strings.intern("GBuffer");
        let post_id = strings.intern("PostProcess");

        let mut session = TraceSession {
            source_format: insights_ir::SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: Default::default(),
            start_ns: 0,
            end_ns: 2_000_000,
            strings,
            frames: Vec::new(),
            tracks: vec![Track::from_raw_slices(
                0,
                gfx_name,
                TrackKind::GpuQueue {
                    queue_name: "Graphics".to_owned(),
                },
                None,
                vec![
                    raw(0, 2_000_000, 0, frame_id),
                    raw(100_000, 400_000, 1, shadow_id),
                    raw(700_000, 300_000, 1, gbuffer_id), // 200_000 ns gap
                    raw(1_500_000, 400_000, 1, post_id),  // 500_000 ns gap
                ],
            )],
            counters: Vec::new(),
            flows: Vec::new(),
            correlation_anchors: Vec::new(),
        };

        let report = detect_gpu_bubbles(&session, None, 100_000);
        assert_eq!(report.bubbles.len(), 2);
        assert_eq!(report.total_active_ns, 1_100_000);
        assert_eq!(report.total_bubble_ns, 700_000);
        assert_eq!(report.bubbles[0].prev_slice_name, "ShadowPass");
        assert_eq!(report.bubbles[0].next_slice_name, "GBuffer");
        assert_eq!(report.bubbles[0].duration_ns, 200_000);
        let top = report.largest_bubbles(1);
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].duration_ns, 500_000);
        assert!((report.coverage_percent - (1_100_000.0 / 1_800_000.0 * 100.0)).abs() < 0.01);
        session.tracks[0].lanes.truncate(1);
        let only_frames = detect_gpu_bubbles(&session, None, 100_000);
        assert_eq!(only_frames.total_active_ns, 0);
        assert_eq!(only_frames.total_bubble_ns, 0);
        assert_eq!(only_frames.observed_span_ns, 0);
    }

    #[test]
    fn overlaps_are_counted_once() {
        let mut s = TraceSession::empty();
        let id = s.strings.intern("Pass");
        for (idx, spans) in [[(0, 5), (10, 5)], [(3, 4), (8, 6)]]
            .into_iter()
            .enumerate()
        {
            s.tracks.push(Track::from_raw_slices(
                idx as u32,
                s.strings.intern(["Graphics queue", "Compute queue"][idx]),
                TrackKind::GpuQueue {
                    queue_name: idx.to_string(),
                },
                None,
                spans.into_iter().map(|(t, d)| raw(t, d, 0, id)).collect(),
            ));
        }
        let report = detect_gpu_bubbles(&s, None, 1);
        assert_eq!(
            (
                report.total_active_ns,
                report.total_bubble_ns,
                report.overlap_ns
            ),
            (14, 1, 6)
        );
        assert_eq!(report.bubbles.len(), 2);
        assert_eq!(report.queue_overlap_ns["graphics_compute"], 6);
        assert!(!report.queue_overlap_ns.contains_key("graphics_copy"));
        let summary = gpu_coverage(&s, None, 1, false);
        assert!(summary.bubbles.is_empty());
        assert_eq!(summary.track_gap_count, report.bubbles.len());
        assert_eq!(summary.queue_overlap_ns, report.queue_overlap_ns);
        // Duplicate same-class events must not multiply the intersection.
        s.tracks.push(s.tracks[1].clone());
        assert_eq!(
            gpu_coverage(&s, None, 1, false).queue_overlap_ns["graphics_compute"],
            6
        );
        assert_eq!(detect_gpu_bubbles(&s, Some((3, 6)), 1).total_active_ns, 3);
    }

    #[test]
    fn queries_visible_and_slice_flows_and_summarizes_bottom_up() {
        let mut session = TraceSession::empty();
        session.flows = vec![
            FlowEdge {
                flow_id: 1,
                kind: FlowKind::CpuToGpu,
                src_track_id: 0,
                src_depth: 1,
                src_slice_index: 0,
                src_ts_ns: 100,
                dst_track_id: 1,
                dst_depth: 1,
                dst_slice_index: 0,
                dst_ts_ns: 200,
            },
            FlowEdge {
                flow_id: 2,
                kind: FlowKind::CrossTrack,
                src_track_id: 0,
                src_depth: 1,
                src_slice_index: 1,
                src_ts_ns: 500,
                dst_track_id: 2,
                dst_depth: 0,
                dst_slice_index: 0,
                dst_ts_ns: 600,
            },
        ];

        assert_eq!(query_visible_flows(&session, 150, 300, 10).len(), 1);
        assert_eq!(query_visible_flows(&session, 0, 1_000, 1)[0].flow_id, 1);
        assert_eq!(flows_for_slice(&session, 1, 1, 0).len(), 1);
        assert!(flows_for_slice(&session, 1, 1, 9).is_empty());

        let markers = vec![
            MarkerSummary {
                domain: TrackDomain::Gpu,
                path: vec!["Frame".into(), "ShadowPass".into(), "Draw".into()],
                self_time_ns: 300,
                inclusive_time_ns: 300,
                stats: MarkerStatistics {
                    mean_ns: 150.0,
                    min_ns: 100,
                    max_ns: 200,
                    p50_ns: 150,
                    p95_ns: 200,
                    p99_ns: 200,
                    call_count: 2,
                },
            },
            MarkerSummary {
                domain: TrackDomain::Gpu,
                path: vec!["Frame".into(), "GBuffer".into(), "Draw".into()],
                self_time_ns: 700,
                inclusive_time_ns: 700,
                stats: MarkerStatistics {
                    mean_ns: 350.0,
                    min_ns: 300,
                    max_ns: 400,
                    p50_ns: 350,
                    p95_ns: 400,
                    p99_ns: 400,
                    call_count: 2,
                },
            },
        ];
        let bottom_up = summarize_bottom_up(&markers);
        assert_eq!(bottom_up.len(), 1);
        assert_eq!(bottom_up[0].name, "Draw");
        assert_eq!(bottom_up[0].self_time_ns, 1_000);
        assert_eq!(bottom_up[0].call_count, 4);
        assert_eq!(bottom_up[0].mean_self_ns, 250.0);
        assert_eq!(bottom_up[0].callers.len(), 2);
        assert_eq!(
            bottom_up[0].callers[0].caller_path,
            vec!["Frame", "GBuffer"]
        );
        assert_eq!(
            bottom_up[0].callers[1].caller_path,
            vec!["Frame", "ShadowPass"]
        );
    }
}
