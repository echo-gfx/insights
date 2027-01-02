//! Tracks, first-class timed vs. sampled payloads, correlations, and sparse annotations.

use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{DepthLane, RawSlice, Slice, StackId, StringId};

/// Point observations carried on dedicated [`TrackPayload::Samples`] tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleKind {
    Cpu,
    Allocation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackDomain {
    Cpu,
    Gpu,
    Other,
}

impl TrackDomain {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Gpu => "GPU",
            Self::Other => "Other",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrackKind {
    Process { pid: u32 },
    Thread { tid: u64 },
    GpuQueue { queue_name: String },
    Generic,
}

impl TrackKind {
    pub fn domain(&self) -> TrackDomain {
        match self {
            Self::GpuQueue { .. } => TrackDomain::Gpu,
            Self::Generic => TrackDomain::Other,
            Self::Process { .. } | Self::Thread { .. } => TrackDomain::Cpu,
        }
    }
}

/// Sparse correlation entry linking a slice `(depth, slice_index)` to an external correlation key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SliceCorrelation {
    pub depth: u16,
    pub slice_index: u32,
    pub key: u64,
}

/// Typed value attached to a slice or sample via a sparse debug annotation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum AnnotationValue {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    String(StringId),
}

/// Sparse debug annotation attached to a specific slice `(depth, slice_index)` or sample `(0, sample_index)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SliceAnnotation {
    pub depth: u16,
    pub slice_index: u32,
    pub key_id: StringId,
    pub value: AnnotationValue,
}

/// Unplaced debug annotation paired with a raw slice/sample index before track layout.
#[derive(Clone, Debug, PartialEq)]
pub struct RawAnnotation {
    pub key_id: StringId,
    pub value: AnnotationValue,
}

/// Input observation for building a [`SampleLane`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawSample {
    pub timestamp_ns: u64,
    pub stack_id: StackId,
    pub weight: u64,
}

/// Columnar SoA storage for point observations backed by a session's [`CallStackTable`].
///
/// Always sorted by `timestamps_ns` for O(log N) range queries.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SampleLane {
    timestamps_ns: Vec<u64>,
    stack_ids: Vec<StackId>,
    weights: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<SliceAnnotation>,
}

impl<'de> Deserialize<'de> for SampleLane {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct LaneData {
            timestamps_ns: Vec<u64>,
            stack_ids: Vec<StackId>,
            weights: Vec<u64>,
            #[serde(default)]
            annotations: Vec<SliceAnnotation>,
        }
        let data = LaneData::deserialize(deserializer)?;
        let len = data.timestamps_ns.len();
        if data.stack_ids.len() != len || data.weights.len() != len {
            return Err(serde::de::Error::custom(
                "sample lane SoA columns have mismatched lengths",
            ));
        }
        Ok(Self {
            timestamps_ns: data.timestamps_ns,
            stack_ids: data.stack_ids,
            weights: data.weights,
            annotations: data.annotations,
        })
    }
}

impl SampleLane {
    pub fn from_raw(
        mut samples: Vec<RawSample>,
        raw_annotations: Vec<(usize, RawAnnotation)>,
    ) -> Self {
        let len = samples.len();
        let mut order: Vec<usize> = (0..len).collect();
        let sorted = samples
            .windows(2)
            .all(|w| w[0].timestamp_ns <= w[1].timestamp_ns);
        if !sorted {
            order.sort_by_key(|&i| samples[i].timestamp_ns);
        }
        let mut remap = if !sorted {
            vec![0_u32; len]
        } else {
            Vec::new()
        };
        let mut timestamps_ns = Vec::with_capacity(len);
        let mut stack_ids = Vec::with_capacity(len);
        let mut weights = Vec::with_capacity(len);
        if sorted {
            for sample in samples.drain(..) {
                timestamps_ns.push(sample.timestamp_ns);
                stack_ids.push(sample.stack_id);
                weights.push(sample.weight);
            }
        } else {
            for (new_idx, orig_idx) in order.into_iter().enumerate() {
                remap[orig_idx] = new_idx as u32;
                let sample = samples[orig_idx];
                timestamps_ns.push(sample.timestamp_ns);
                stack_ids.push(sample.stack_id);
                weights.push(sample.weight);
            }
        }

        let mut annotations = Vec::with_capacity(raw_annotations.len());
        for (orig_idx, ann) in raw_annotations {
            let new_idx = if sorted {
                u32::try_from(orig_idx).ok()
            } else {
                remap.get(orig_idx).copied()
            };
            if let Some(slice_index) = new_idx {
                annotations.push(SliceAnnotation {
                    depth: 0,
                    slice_index,
                    key_id: ann.key_id,
                    value: ann.value,
                });
            }
        }
        annotations.sort_by_key(|entry| (entry.depth, entry.slice_index));

        Self {
            timestamps_ns,
            stack_ids,
            weights,
            annotations,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.timestamps_ns.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.timestamps_ns.is_empty()
    }

    #[inline]
    pub fn timestamps(&self) -> &[u64] {
        &self.timestamps_ns
    }

    #[inline]
    pub fn stack_ids(&self) -> &[StackId] {
        &self.stack_ids
    }

    #[inline]
    pub fn weights(&self) -> &[u64] {
        &self.weights
    }

    #[inline]
    pub fn timestamp_ns(&self, index: usize) -> u64 {
        self.timestamps_ns[index]
    }

    #[inline]
    pub fn stack_id(&self, index: usize) -> StackId {
        self.stack_ids[index]
    }

    #[inline]
    pub fn weight(&self, index: usize) -> u64 {
        self.weights[index]
    }

    #[inline]
    pub fn last_timestamp_ns(&self) -> Option<u64> {
        self.timestamps_ns.last().copied()
    }

    /// Returns the index range of samples inside the half-open interval `[start_ns, end_ns)`.
    #[inline]
    pub fn interval_range(&self, start_ns: u64, end_ns: u64) -> Range<usize> {
        if start_ns >= end_ns || self.timestamps_ns.is_empty() {
            return 0..0;
        }
        let start = self.timestamps_ns.partition_point(|&t| t < start_ns);
        let end = start + self.timestamps_ns[start..].partition_point(|&t| t < end_ns);
        start..end
    }

    /// Finds the nearest sample to `timestamp_ns` within `tolerance_ns` in O(log N).
    pub fn find_sample_at(&self, timestamp_ns: u64, tolerance_ns: u64) -> Option<usize> {
        if self.timestamps_ns.is_empty() {
            return None;
        }
        let idx = self.timestamps_ns.partition_point(|&t| t < timestamp_ns);
        let mut best: Option<(u64, usize)> = None;
        for candidate in [idx.checked_sub(1), Some(idx)].into_iter().flatten() {
            let Some(&ts) = self.timestamps_ns.get(candidate) else {
                continue;
            };
            let dist = ts.abs_diff(timestamp_ns);
            if dist <= tolerance_ns && best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, candidate));
            }
        }
        best.map(|(_, idx)| idx)
    }

    pub fn annotations_for(&self, sample_index: usize) -> &[SliceAnnotation] {
        self.annotations_in(sample_index..sample_index.saturating_add(1))
    }

    pub fn annotations_in(&self, indices: Range<usize>) -> &[SliceAnnotation] {
        if indices.is_empty() {
            return &[];
        }
        let start = self
            .annotations
            .partition_point(|entry| (entry.slice_index as usize) < indices.start);
        let end = start
            + self.annotations[start..]
                .partition_point(|entry| (entry.slice_index as usize) < indices.end);
        &self.annotations[start..end]
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        self.len()
            .saturating_mul(std::mem::size_of::<u64>() * 2 + std::mem::size_of::<StackId>())
            .saturating_add(
                self.annotations
                    .len()
                    .saturating_mul(std::mem::size_of::<SliceAnnotation>()),
            )
    }

    pub fn remap_shifted(
        &mut self,
        string_ids: &[StringId],
        stack_ids: &[StackId],
        offset_ns: u64,
    ) {
        if offset_ns > 0 {
            for ts in &mut self.timestamps_ns {
                *ts = offset_ns.saturating_add(*ts);
            }
        }
        for s in &mut self.stack_ids {
            *s = stack_ids[*s as usize];
        }
        for ann in &mut self.annotations {
            ann.key_id = string_ids[ann.key_id as usize];
            if let AnnotationValue::String(value) = &mut ann.value {
                *value = string_ids[*value as usize];
            }
        }
    }

    pub fn extend_shifted(
        &mut self,
        source: &SampleLane,
        string_ids: &[StringId],
        stack_ids: &[StackId],
        offset_ns: u64,
    ) {
        let base_idx = self.len();
        self.timestamps_ns.extend(
            source
                .timestamps_ns
                .iter()
                .map(|&ts| offset_ns.saturating_add(ts)),
        );
        self.stack_ids
            .extend(source.stack_ids.iter().map(|&id| stack_ids[id as usize]));
        self.weights.extend_from_slice(&source.weights);
        // Both lanes are normalized. Shifting all new indices past the
        // previous length preserves annotation order, including ties.
        for ann in &source.annotations {
            let mut value = ann.value.clone();
            if let AnnotationValue::String(id) = &mut value {
                *id = string_ids[*id as usize];
            }
            self.annotations.push(SliceAnnotation {
                depth: 0,
                slice_index: ann.slice_index.saturating_add(base_idx as u32),
                key_id: string_ids[ann.key_id as usize],
                value,
            });
        }
    }
}

/// Timed slice hierarchy payload containing depth-partitioned non-overlapping lanes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TimedTrack {
    pub lanes: Vec<DepthLane>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub correlations: Vec<SliceCorrelation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<SliceAnnotation>,
}

/// First-class payload distinguishing timed span hierarchies from sampled point observations.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "payload", rename_all = "snake_case")]
pub enum TrackPayload {
    Timed(TimedTrack),
    Samples { kind: SampleKind, lane: SampleLane },
}

impl Default for TrackPayload {
    fn default() -> Self {
        Self::Timed(TimedTrack::default())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    pub id: crate::TrackId,
    pub name_id: StringId,
    pub kind: TrackKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<crate::TrackId>,
    pub payload: TrackPayload,
}

impl Track {
    /// Builds a timed depth-partitioned track from raw slices.
    pub fn from_raw_slices(
        id: crate::TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<crate::TrackId>,
        raw_slices: Vec<RawSlice>,
    ) -> Self {
        Self::from_raw_slices_detailed(id, name_id, kind, parent_id, raw_slices, Vec::new()).0
    }

    /// Builds a timed depth-partitioned track with optional sparse debug annotations.
    pub fn from_raw_slices_detailed(
        id: crate::TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<crate::TrackId>,
        raw_slices: Vec<RawSlice>,
        raw_annotations: Vec<(usize, RawAnnotation)>,
    ) -> (Self, Vec<Option<(u16, u32)>>) {
        let count = raw_slices.len();
        let mut indexed: Vec<(usize, RawSlice)> = raw_slices.into_iter().enumerate().collect();
        let indexed_order = |(_, a): &(usize, RawSlice), (_, b): &(usize, RawSlice)| {
            a.depth
                .cmp(&b.depth)
                .then_with(|| a.start_ns.cmp(&b.start_ns))
                .then_with(|| b.dur_ns.cmp(&a.dur_ns))
        };
        if !indexed.is_sorted_by(|a, b| indexed_order(a, b).is_le()) {
            indexed.sort_unstable_by(indexed_order);
        }

        let mut lanes: Vec<DepthLane> = Vec::new();
        let mut lane_ends: Vec<u64> = Vec::new();
        let mut correlations = Vec::new();
        let mut placements = vec![None; count];

        for (orig_idx, raw) in indexed {
            let mut target_depth = raw.depth as usize;
            while target_depth < lane_ends.len() && lane_ends[target_depth] > raw.start_ns {
                target_depth += 1;
            }
            if target_depth >= lanes.len() {
                lanes.resize_with(target_depth + 1, DepthLane::default);
                lane_ends.resize(target_depth + 1, 0);
            }
            let end_ns = raw.end_ns();
            let slice_index =
                lanes[target_depth].push_raw(raw.start_ns, end_ns, raw.name_id, raw.category_id);
            lane_ends[target_depth] = end_ns;
            if let (Ok(depth), Ok(index)) =
                (u16::try_from(target_depth), u32::try_from(slice_index))
            {
                placements[orig_idx] = Some((depth, index));
                if let Some(key) = raw.correlation_key {
                    correlations.push(SliceCorrelation {
                        depth,
                        slice_index: index,
                        key,
                    });
                }
            }
        }

        correlations.sort_unstable_by_key(|entry| (entry.depth, entry.slice_index));

        let mut annotations = Vec::with_capacity(raw_annotations.len());
        for (orig_idx, ann) in raw_annotations {
            if let Some(&Some((depth, slice_index))) = placements.get(orig_idx) {
                annotations.push(SliceAnnotation {
                    depth,
                    slice_index,
                    key_id: ann.key_id,
                    value: ann.value,
                });
            }
        }
        annotations.sort_by_key(|entry| (entry.depth, entry.slice_index));

        for lane in &mut lanes {
            lane.rebuild_lod();
        }
        (
            Self {
                id,
                name_id,
                kind,
                parent_id,
                payload: TrackPayload::Timed(TimedTrack {
                    lanes,
                    correlations,
                    annotations,
                }),
            },
            placements,
        )
    }

    /// Builds a first-class timed track directly from pre-built depth lanes (e.g., RenderDoc DFS).
    pub fn from_timed_lanes(
        id: crate::TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<crate::TrackId>,
        mut lanes: Vec<DepthLane>,
        correlations: Vec<SliceCorrelation>,
        annotations: Vec<SliceAnnotation>,
    ) -> Self {
        for lane in &mut lanes {
            lane.rebuild_lod();
        }
        Self {
            id,
            name_id,
            kind,
            parent_id,
            payload: TrackPayload::Timed(TimedTrack {
                lanes,
                correlations,
                annotations,
            }),
        }
    }

    /// Builds a first-class sampled point-observation track.
    pub fn from_samples(
        id: crate::TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<crate::TrackId>,
        sample_kind: SampleKind,
        lane: SampleLane,
    ) -> Self {
        Self {
            id,
            name_id,
            kind,
            parent_id,
            payload: TrackPayload::Samples {
                kind: sample_kind,
                lane,
            },
        }
    }

    #[inline]
    pub fn domain(&self) -> TrackDomain {
        self.kind.domain()
    }

    #[inline]
    pub fn is_sample(&self) -> bool {
        matches!(self.payload, TrackPayload::Samples { .. })
    }

    #[inline]
    pub fn sample_kind(&self) -> Option<SampleKind> {
        match &self.payload {
            TrackPayload::Samples { kind, .. } => Some(*kind),
            TrackPayload::Timed(_) => None,
        }
    }

    #[inline]
    pub fn as_timed(&self) -> Option<&TimedTrack> {
        match &self.payload {
            TrackPayload::Timed(timed) => Some(timed),
            TrackPayload::Samples { .. } => None,
        }
    }

    #[inline]
    pub fn as_timed_mut(&mut self) -> Option<&mut TimedTrack> {
        match &mut self.payload {
            TrackPayload::Timed(timed) => Some(timed),
            TrackPayload::Samples { .. } => None,
        }
    }

    #[inline]
    pub fn as_samples(&self) -> Option<(SampleKind, &SampleLane)> {
        match &self.payload {
            TrackPayload::Samples { kind, lane } => Some((*kind, lane)),
            TrackPayload::Timed(_) => None,
        }
    }

    #[inline]
    pub fn as_samples_mut(&mut self) -> Option<(SampleKind, &mut SampleLane)> {
        match &mut self.payload {
            TrackPayload::Samples { kind, lane } => Some((*kind, lane)),
            TrackPayload::Timed(_) => None,
        }
    }

    #[inline]
    pub fn lanes(&self) -> &[DepthLane] {
        match &self.payload {
            TrackPayload::Timed(timed) => &timed.lanes,
            TrackPayload::Samples { .. } => &[],
        }
    }

    #[inline]
    pub fn correlations(&self) -> &[SliceCorrelation] {
        match &self.payload {
            TrackPayload::Timed(timed) => &timed.correlations,
            TrackPayload::Samples { .. } => &[],
        }
    }

    #[inline]
    pub fn annotations(&self) -> &[SliceAnnotation] {
        match &self.payload {
            TrackPayload::Timed(timed) => &timed.annotations,
            TrackPayload::Samples { lane, .. } => &lane.annotations,
        }
    }

    pub fn annotations_for(&self, depth: u16, slice_index: usize) -> &[SliceAnnotation] {
        self.annotations_in(depth, slice_index..slice_index.saturating_add(1))
    }

    /// Sparse annotations for a contiguous slice or sample range on a single lane.
    pub fn annotations_in(&self, depth: u16, indices: Range<usize>) -> &[SliceAnnotation] {
        match &self.payload {
            TrackPayload::Timed(timed) => {
                if indices.is_empty() {
                    return &[];
                }
                let start = timed.annotations.partition_point(|entry| {
                    (entry.depth, entry.slice_index as usize) < (depth, indices.start)
                });
                let end = start
                    + timed.annotations[start..].partition_point(|entry| {
                        (entry.depth, entry.slice_index as usize) < (depth, indices.end)
                    });
                &timed.annotations[start..end]
            }
            TrackPayload::Samples { lane, .. } => {
                if depth == 0 {
                    lane.annotations_in(indices)
                } else {
                    &[]
                }
            }
        }
    }

    pub fn rebuild_indexes(&mut self) {
        if let TrackPayload::Timed(timed) = &mut self.payload {
            for lane in &mut timed.lanes {
                lane.rebuild_lod();
            }
        }
    }

    #[inline]
    pub fn slice_count(&self) -> usize {
        match &self.payload {
            TrackPayload::Timed(timed) => timed.lanes.iter().map(DepthLane::len).sum(),
            TrackPayload::Samples { lane, .. } => lane.len(),
        }
    }

    #[inline]
    pub fn depth_count(&self) -> usize {
        match &self.payload {
            TrackPayload::Timed(timed) => timed.lanes.len(),
            TrackPayload::Samples { lane, .. } => usize::from(!lane.is_empty()),
        }
    }

    #[inline]
    pub fn slice(&self, depth: u16, slice_index: usize) -> Option<Slice> {
        match &self.payload {
            TrackPayload::Timed(timed) => timed
                .lanes
                .get(depth as usize)
                .and_then(|lane| lane.slice(slice_index)),
            TrackPayload::Samples { .. } => None,
        }
    }

    #[inline]
    pub fn parent_index(&self, depth: usize, index: usize) -> Option<usize> {
        let timed = self.as_timed()?;
        let parents = timed.lanes.get(depth.checked_sub(1)?)?;
        let lane = timed.lanes.get(depth)?;
        if let Some(&parent) = lane.parent_indices.get(index) {
            return Some(parent);
        }
        if index >= lane.len() {
            return None;
        }
        parents.find_parent_of(lane.start_ns(index), lane.end_ns(index))
    }

    #[inline]
    pub fn correlation_key(&self, depth: u16, slice_index: usize) -> Option<u64> {
        let timed = self.as_timed()?;
        let index = u32::try_from(slice_index).ok()?;
        timed
            .correlations
            .binary_search_by_key(&(depth, index), |entry| (entry.depth, entry.slice_index))
            .ok()
            .map(|pos| timed.correlations[pos].key)
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        match &self.payload {
            TrackPayload::Timed(timed) => timed
                .lanes
                .iter()
                .map(DepthLane::estimated_bytes)
                .sum::<usize>()
                .saturating_add(
                    timed
                        .correlations
                        .len()
                        .saturating_mul(std::mem::size_of::<SliceCorrelation>()),
                )
                .saturating_add(
                    timed
                        .annotations
                        .len()
                        .saturating_mul(std::mem::size_of::<SliceAnnotation>()),
                ),
            TrackPayload::Samples { lane, .. } => lane.estimated_bytes(),
        }
    }
}
