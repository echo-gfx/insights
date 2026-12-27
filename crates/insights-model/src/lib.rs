//! Shared, format-independent trace data structures.

use std::hash::{Hash, Hasher};
use std::ops::Range;

use hashbrown::HashTable;
use rustc_hash::FxHasher;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub type StringId = u32;
pub type TrackId = u32;

/// Point observations carried on dedicated sample tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    Cpu,
    Allocation,
}

/// Maximum combined uncertainty accepted for automatic clock correlation.
/// Shared by cross-file event bindings and same-run timeline alignment.
pub const MAX_CLOCK_ERROR_NS: u64 = 1_000_000;

/// Maps timestamps from one source onto a shared time axis.
///
/// The source anchor is expressed in the source's local nanoseconds. The axis
/// anchor is expressed in the shared axis, which may use signed coordinates so
/// aligned captures can extend before the shared origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeMapping {
    source_anchor_ns: u64,
    axis_anchor_ns: i128,
}

impl TimeMapping {
    /// Align a recording to the start of the reference session only when both
    /// producers identify the same run and clock and supply uncertainty bounds.
    /// Clock origins describe local timestamp zero, not the first visible row.
    pub fn calibrated(reference: &TraceSession, source: &TraceSession) -> Option<(Self, u64)> {
        let a = &reference.metadata;
        let b = &source.metadata;
        if a.run_id.as_deref()?.trim().is_empty()
            || a.run_id != b.run_id
            || a.clock_id.as_deref()?.trim().is_empty()
            || a.clock_id != b.clock_id
        {
            return None;
        }
        let zero = i128::from(a.clock_origin_ns?) + i128::from(reference.start_ns);
        let offset = i128::from(b.clock_origin_ns?) - zero;
        let error = a.clock_error_ns?.checked_add(b.clock_error_ns?)?;
        (error <= MAX_CLOCK_ERROR_NS).then_some((Self::new(0, offset), error))
    }

    pub const fn new(source_anchor_ns: u64, axis_anchor_ns: i128) -> Self {
        Self {
            source_anchor_ns,
            axis_anchor_ns,
        }
    }

    pub fn to_axis(self, source_timestamp_ns: i128) -> i128 {
        source_timestamp_ns
            .saturating_sub(i128::from(self.source_anchor_ns))
            .saturating_add(self.axis_anchor_ns)
    }

    pub fn from_axis(self, axis_timestamp_ns: i128) -> i128 {
        axis_timestamp_ns
            .saturating_sub(self.axis_anchor_ns)
            .saturating_add(i128::from(self.source_anchor_ns))
    }

    pub fn map_to(self, target: Self, source_timestamp_ns: i128) -> i128 {
        target.from_axis(self.to_axis(source_timestamp_ns))
    }

    pub fn offset_to(self, target: Self) -> i128 {
        self.map_to(target, 0)
    }

    /// Project a shared half-open selection onto just this source. A missing
    /// tail in a third recording must not shorten another source's evidence.
    pub fn clip_to_source(self, axis: (i128, i128), bounds: (u64, u64)) -> Option<(u64, u64)> {
        let lo = self.from_axis(axis.0.min(axis.1)).max(i128::from(bounds.0));
        let hi = self.from_axis(axis.0.max(axis.1)).min(i128::from(bounds.1));
        (lo < hi).then_some((lo as u64, hi as u64))
    }
}

/// Coordinates capture-local clocks on one shared time axis.
///
/// Each source keeps its own local timestamps. The alignment only translates
/// between those clocks and the shared axis, so track and string IDs remain
/// local to their source.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TimeAlignment {
    mappings: Vec<TimeMapping>,
}

impl TimeAlignment {
    pub fn new(mappings: impl IntoIterator<Item = TimeMapping>) -> Self {
        Self {
            mappings: mappings.into_iter().collect(),
        }
    }

    pub fn from_anchors(source_anchors_ns: impl IntoIterator<Item = u64>) -> Self {
        Self::new(
            source_anchors_ns
                .into_iter()
                .map(|anchor| TimeMapping::new(anchor, 0)),
        )
    }

    pub fn mapping(&self, source: usize) -> Option<TimeMapping> {
        self.mappings.get(source).copied()
    }

    pub fn offset(&self, source: usize, target: usize) -> Option<i128> {
        Some(self.mapping(source)?.offset_to(self.mapping(target)?))
    }

    pub fn source_to_axis(&self, source: usize, timestamp_ns: i128) -> Option<i128> {
        Some(self.mapping(source)?.to_axis(timestamp_ns))
    }

    pub fn axis_to_source(&self, source: usize, timestamp_ns: i128) -> Option<i128> {
        Some(self.mapping(source)?.from_axis(timestamp_ns))
    }

    pub fn map_timestamp(&self, source: usize, target: usize, timestamp_ns: i128) -> Option<i128> {
        Some(
            self.mapping(source)?
                .map_to(self.mapping(target)?, timestamp_ns),
        )
    }

    /// Returns the union of source bounds in shared-axis coordinates.
    pub fn axis_bounds(&self, source_bounds: &[(u64, u64)]) -> Option<(i128, i128)> {
        if source_bounds.len() != self.mappings.len() {
            return None;
        }

        let mut bounds = self
            .mappings
            .iter()
            .copied()
            .zip(source_bounds.iter().copied());
        let (mapping, (start, end)) = bounds.next()?;
        let mut lo = mapping.to_axis(i128::from(start));
        let mut hi = mapping.to_axis(i128::from(end));
        for (mapping, (start, end)) in bounds {
            lo = lo.min(mapping.to_axis(i128::from(start)));
            hi = hi.max(mapping.to_axis(i128::from(end)));
        }
        Some((lo, hi.max(lo.saturating_add(1))))
    }

    /// Converts one shared-axis interval back into a source-local interval.
    pub fn source_range(&self, source: usize, axis_range: (i128, i128)) -> Option<(u64, u64)> {
        let (lo, hi) = self.source_axis_range(source, axis_range)?;
        Some((u64::try_from(lo).ok()?, u64::try_from(hi).ok()?))
    }

    /// Converts an interval while preserving coordinates outside a capture's
    /// local timestamp range, which timeline viewports use for blank margins.
    pub fn source_axis_range(
        &self,
        source: usize,
        axis_range: (i128, i128),
    ) -> Option<(i128, i128)> {
        let mapping = self.mapping(source)?;
        let (lo, hi) = (
            axis_range.0.min(axis_range.1),
            axis_range.0.max(axis_range.1),
        );
        Some((mapping.from_axis(lo), mapping.from_axis(hi)))
    }

    /// Intersects a selected source interval with every source's valid bounds.
    pub fn common_window(
        &self,
        source_bounds: &[(u64, u64)],
        source: usize,
        selected_range: (u64, u64),
    ) -> Option<Vec<(u64, u64)>> {
        if source_bounds.len() != self.mappings.len() {
            return None;
        }
        let selected_mapping = self.mapping(source)?;
        let (selected_start, selected_end) = (
            selected_range.0.min(selected_range.1),
            selected_range.0.max(selected_range.1),
        );
        let mut lo = selected_mapping.to_axis(i128::from(selected_start));
        let mut hi = selected_mapping.to_axis(i128::from(selected_end));

        for (mapping, &(start, end)) in self.mappings.iter().zip(source_bounds) {
            lo = lo.max(mapping.to_axis(i128::from(start)));
            hi = hi.min(mapping.to_axis(i128::from(end)));
        }
        if hi <= lo {
            return None;
        }

        (0..self.mappings.len())
            .map(|index| self.source_range(index, (lo, hi)))
            .collect()
    }
}

#[inline]
fn hash_str(value: &str) -> u64 {
    let mut hasher = FxHasher::default();
    value.hash(&mut hasher);
    hasher.finish()
}

#[inline]
fn contains_ascii_ignore_case(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 {
        return true;
    }
    if haystack.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let limit = haystack.len() - n;
    for i in 0..=limit {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i + 1..i + n]
                .iter()
                .zip(&needle_lower[1..])
                .all(|(&a, &b)| a.to_ascii_lowercase() == b)
        {
            return true;
        }
    }
    false
}

/// Compact string table used by slices and tracks.
///
/// Stores each unique string once in `strings` and indexes it via a `hashbrown::HashTable<StringId>`
/// with `FxHasher` to avoid duplicating string heap allocations.
#[derive(Clone, Debug, Default)]
pub struct StringInterner {
    strings: Vec<String>,
    ids: HashTable<StringId>,
}

impl Serialize for StringInterner {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.strings.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StringInterner {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let strings = Vec::<String>::deserialize(deserializer)?;
        let mut ids = HashTable::with_capacity(strings.len());
        for (index, value) in strings.iter().enumerate() {
            let Ok(id) = StringId::try_from(index) else {
                return Err(serde::de::Error::custom("string table exceeds u32::MAX"));
            };
            let hash = hash_str(value);
            if ids
                .find(hash, |&existing| strings[existing as usize] == *value)
                .is_none()
            {
                ids.insert_unique(hash, id, |&existing| hash_str(&strings[existing as usize]));
            }
        }
        Ok(Self { strings, ids })
    }
}

impl StringInterner {
    pub fn intern(&mut self, value: impl AsRef<str>) -> StringId {
        let value = value.as_ref();
        let hash = hash_str(value);
        if let Some(&id) = self
            .ids
            .find(hash, |&id| self.strings[id as usize] == value)
        {
            return id;
        }

        let id = self.strings.len() as StringId;
        self.strings.push(value.to_owned());
        let strings = &self.strings;
        self.ids
            .insert_unique(hash, id, |&existing| hash_str(&strings[existing as usize]));
        id
    }

    #[inline]
    pub fn get(&self, id: StringId) -> Option<&str> {
        self.strings.get(id as usize).map(String::as_str)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    pub fn matching_ids(&self, query_lower: &str) -> Vec<StringId> {
        if query_lower.is_empty() {
            return Vec::new();
        }
        let query_ascii = query_lower.is_ascii();
        let needle = query_lower.as_bytes();
        self.strings
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                let matched = if query_ascii && value.is_ascii() {
                    contains_ascii_ignore_case(value.as_bytes(), needle)
                } else {
                    value.to_lowercase().contains(query_lower)
                };
                matched.then_some(index as StringId)
            })
            .collect()
    }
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceFormat {
    Synthetic,
    Perfetto,
    Tracy,
    RadeonGpuProfiler,
    RenderDoc,
    Manifest,
    ChromeTrace,
    PresentMon,
    MangoHud,
    FrameLog,
    NsightSystems,
    NsightGraphics,
    Pix,
    Unreal,
    TracyCsv,
    Jfr,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: Option<String>,
    pub vendor: Option<String>,
    pub backend: Option<String>,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FrameRecord {
    pub frame_number: u64,
    pub start_ns: u64,
    pub end_ns: u64,
}

impl FrameRecord {
    pub fn duration_ns(self) -> u64 {
        self.end_ns.saturating_sub(self.start_ns)
    }
}

/// Compact 24-byte slice stored inside a depth-partitioned [`DepthLane`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Slice {
    pub start_ns: u64,
    pub dur_ns: u64,
    pub name_id: StringId,
    pub category_id: StringId,
}

impl Slice {
    pub fn end_ns(self) -> u64 {
        self.start_ns.saturating_add(self.dur_ns)
    }
}

/// Input slice with explicit depth and optional correlation key used when constructing a [`Track`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawSlice {
    pub start_ns: u64,
    pub dur_ns: u64,
    pub depth: u16,
    pub name_id: StringId,
    pub category_id: StringId,
    pub correlation_key: Option<u64>,
}

impl RawSlice {
    pub fn end_ns(self) -> u64 {
        self.start_ns.saturating_add(self.dur_ns)
    }
}

/// Compact 24-byte binary-tree LoD summary over a power-of-two range of non-overlapping slices.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LodBlock {
    pub max_duration_ns: u64,
    pub total_duration_ns: u64,
    pub name_id: Option<StringId>,
}

/// A single depth level of strictly non-overlapping slices sorted by both `start_ns` and `end_ns`.
#[derive(Clone, Debug, Default, Serialize)]
pub struct DepthLane {
    pub slices: Vec<Slice>,
    /// Indices into the preceding lane when the source supplies an action tree.
    /// Empty for traces where nesting is inferred from time intervals.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parent_indices: Vec<usize>,
    #[serde(skip)]
    lod_levels: Vec<Vec<LodBlock>>,
}

impl<'de> Deserialize<'de> for DepthLane {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct LaneData {
            slices: Vec<Slice>,
            #[serde(default)]
            parent_indices: Vec<usize>,
        }

        let data = LaneData::deserialize(deserializer)?;
        let mut lane = Self {
            slices: data.slices,
            parent_indices: data.parent_indices,
            lod_levels: Vec::new(),
        };
        lane.rebuild_lod();
        Ok(lane)
    }
}

impl DepthLane {
    pub fn new(slices: Vec<Slice>) -> Self {
        let mut lane = Self {
            slices,
            ..Self::default()
        };
        lane.rebuild_lod();
        lane
    }

    pub fn rebuild_lod(&mut self) {
        self.lod_levels.clear();
        let mut current: Vec<LodBlock> = self
            .slices
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| LodBlock {
                max_duration_ns: pair[0].dur_ns.max(pair[1].dur_ns),
                total_duration_ns: pair[0].dur_ns.saturating_add(pair[1].dur_ns),
                name_id: (pair[0].name_id == pair[1].name_id).then_some(pair[0].name_id),
            })
            .collect();
        while !current.is_empty() {
            let next: Vec<LodBlock> = current
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| LodBlock {
                    max_duration_ns: pair[0].max_duration_ns.max(pair[1].max_duration_ns),
                    total_duration_ns: pair[0]
                        .total_duration_ns
                        .saturating_add(pair[1].total_duration_ns),
                    name_id: (pair[0].name_id == pair[1].name_id)
                        .then_some(pair[0].name_id)
                        .flatten(),
                })
                .collect();
            self.lod_levels.push(current);
            current = next;
        }
    }

    #[inline]
    pub fn max_lod_level(&self) -> usize {
        self.lod_levels.len()
    }

    #[inline]
    pub fn lod_block(&self, level: usize, block_index: usize) -> Option<LodBlock> {
        level
            .checked_sub(1)
            .and_then(|index| self.lod_levels.get(index))
            .and_then(|blocks| blocks.get(block_index))
            .copied()
    }

    /// True when `slice` lies strictly before `timestamp_ns` (a zero-duration
    /// point slice `[t, t]` is considered at `t`, not before `t`).
    #[inline]
    pub fn slice_precedes_time(slice: &Slice, timestamp_ns: u64) -> bool {
        slice.end_ns() < timestamp_ns || (slice.end_ns() == timestamp_ns && slice.dur_ns > 0)
    }

    /// True when `parent` ends before `child` and cannot contain it.
    ///
    /// Monotonic across a non-overlapping sorted [`DepthLane`], so callers may
    /// advance linearly or binary-search with `partition_point`.
    #[inline]
    pub fn parent_precedes_child(parent: &Slice, child: &Slice) -> bool {
        parent.end_ns() < child.end_ns() || (parent.end_ns() == child.start_ns && parent.dur_ns > 0)
    }

    /// True when `parent` contains `child` (including `[t, t]` inside `[t, t]`,
    /// while excluding an adjacent positive-duration sibling ending at `child.start_ns`).
    #[inline]
    pub fn contains_child(parent: &Slice, child: &Slice) -> bool {
        parent.start_ns <= child.start_ns
            && parent.end_ns() >= child.end_ns()
            && !(parent.end_ns() == child.start_ns && parent.dur_ns > 0)
    }

    /// Finds the slice index in this lane that contains `child` in O(log N).
    #[inline]
    pub fn find_parent_of(&self, child: &Slice) -> Option<usize> {
        let idx = self
            .slices
            .partition_point(|parent| Self::parent_precedes_child(parent, child));
        self.slices
            .get(idx)
            .is_some_and(|parent| Self::contains_child(parent, child))
            .then_some(idx)
    }

    /// Returns the exact index range of slices overlapping `[start_ns, end_ns)`
    /// (including zero-duration slices at `start_ns`) in O(log N).
    #[inline]
    pub fn interval_range(&self, start_ns: u64, end_ns: u64) -> Range<usize> {
        if start_ns >= end_ns || self.slices.is_empty() {
            return 0..0;
        }
        let start = self
            .slices
            .partition_point(|slice| Self::slice_precedes_time(slice, start_ns));
        let end = start + self.slices[start..].partition_point(|slice| slice.start_ns < end_ns);
        start..end
    }

    /// Finds the slice covering `timestamp_ns`, or the nearest slice within `tolerance_ns`, in O(log N).
    pub fn find_slice_at(&self, timestamp_ns: u64, tolerance_ns: u64) -> Option<usize> {
        if self.slices.is_empty() {
            return None;
        }
        let idx = self
            .slices
            .partition_point(|slice| Self::slice_precedes_time(slice, timestamp_ns));
        if let Some(slice) = self.slices.get(idx)
            && slice.start_ns <= timestamp_ns
            && timestamp_ns <= slice.end_ns()
        {
            return Some(idx);
        }
        let mut best: Option<(u64, usize)> = None;
        for candidate in [idx.checked_sub(1), Some(idx)].into_iter().flatten() {
            let Some(slice) = self.slices.get(candidate) else {
                continue;
            };
            let dist = if timestamp_ns < slice.start_ns {
                slice.start_ns - timestamp_ns
            } else if timestamp_ns > slice.end_ns() {
                timestamp_ns - slice.end_ns()
            } else {
                0
            };
            if dist <= tolerance_ns && best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, candidate));
            }
        }
        best.map(|(_, candidate)| candidate)
    }
}

/// Sparse correlation entry linking a slice `(depth, slice_index)` to an external correlation key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SliceCorrelation {
    pub depth: u16,
    pub slice_index: u32,
    pub key: u64,
}

/// Typed value attached to a slice via a sparse debug annotation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum AnnotationValue {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    String(StringId),
}

/// Sparse debug annotation attached to a specific slice `(depth, slice_index)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SliceAnnotation {
    pub depth: u16,
    pub slice_index: u32,
    pub key_id: StringId,
    pub value: AnnotationValue,
}

/// Unplaced debug annotation paired with a raw slice index before track layout.
#[derive(Clone, Debug, PartialEq)]
pub struct RawAnnotation {
    pub key_id: StringId,
    pub value: AnnotationValue,
}

/// Category of a causal flow edge connecting two slices.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowKind {
    CpuToGpu,
    CrossTrack,
}

/// Sparse causal flow edge linking a source slice to a destination slice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FlowEdge {
    pub flow_id: u64,
    pub kind: FlowKind,
    pub src_track_id: TrackId,
    pub src_depth: u16,
    pub src_slice_index: u32,
    pub src_ts_ns: u64,
    pub dst_track_id: TrackId,
    pub dst_depth: u16,
    pub dst_slice_index: u32,
    pub dst_ts_ns: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Track {
    pub id: TrackId,
    pub name_id: StringId,
    pub kind: TrackKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<TrackId>,
    pub lanes: Vec<DepthLane>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub correlations: Vec<SliceCorrelation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<SliceAnnotation>,
}

impl<'de> Deserialize<'de> for Track {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct TrackData {
            id: TrackId,
            name_id: StringId,
            kind: TrackKind,
            #[serde(default)]
            parent_id: Option<TrackId>,
            lanes: Vec<DepthLane>,
            #[serde(default)]
            correlations: Vec<SliceCorrelation>,
            #[serde(default)]
            annotations: Vec<SliceAnnotation>,
        }

        let data = TrackData::deserialize(deserializer)?;
        let mut track = Self {
            id: data.id,
            name_id: data.name_id,
            kind: data.kind,
            parent_id: data.parent_id,
            lanes: data.lanes,
            correlations: data.correlations,
            annotations: data.annotations,
        };
        track.rebuild_indexes();
        Ok(track)
    }
}

impl Track {
    /// Builds a depth-partitioned track from raw slices.
    ///
    /// Slices at each depth are sorted by `(start_ns, Reverse(dur_ns))`. If two slices at the
    /// same requested depth overlap, the later slice is placed into the lowest deeper lane where
    /// it does not overlap, preserving the strict non-overlapping invariant per [`DepthLane`].
    pub fn from_raw_slices(
        id: TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<TrackId>,
        raw_slices: Vec<RawSlice>,
    ) -> Self {
        Self::from_raw_slices_detailed(id, name_id, kind, parent_id, raw_slices, Vec::new()).0
    }

    /// Builds a depth-partitioned track with optional sparse debug annotations, returning both
    /// the constructed [`Track`] and a table mapping each original `raw_slices` index to its
    /// final `Some((depth, slice_index))` placement (`None` if depth/index exceeded `u16`/`u32`).
    pub fn from_raw_slices_detailed(
        id: TrackId,
        name_id: StringId,
        kind: TrackKind,
        parent_id: Option<TrackId>,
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

        let mut lane_slices: Vec<Vec<Slice>> = Vec::new();
        let mut lane_ends: Vec<u64> = Vec::new();
        let mut correlations = Vec::new();
        let mut placements = vec![None; count];

        for (orig_idx, raw) in indexed {
            let mut target_depth = raw.depth as usize;
            while target_depth < lane_ends.len() && lane_ends[target_depth] > raw.start_ns {
                target_depth += 1;
            }
            if target_depth >= lane_slices.len() {
                lane_slices.resize_with(target_depth + 1, Vec::new);
                lane_ends.resize(target_depth + 1, 0);
            }
            let slice_index = lane_slices[target_depth].len();
            let slice = Slice {
                start_ns: raw.start_ns,
                dur_ns: raw.dur_ns,
                name_id: raw.name_id,
                category_id: raw.category_id,
            };
            lane_ends[target_depth] = slice.end_ns();
            lane_slices[target_depth].push(slice);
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

        let lanes = lane_slices.into_iter().map(DepthLane::new).collect();
        (
            Self {
                id,
                name_id,
                kind,
                parent_id,
                lanes,
                correlations,
                annotations,
            },
            placements,
        )
    }

    pub fn annotations_for(&self, depth: u16, slice_index: usize) -> &[SliceAnnotation] {
        self.annotations_in(depth, slice_index..slice_index.saturating_add(1))
    }

    /// Sparse annotations for a contiguous slice range on a single lane.
    /// Use the same ordering as `rebuild_indexes` to skip unrelated events.
    pub fn annotations_in(&self, depth: u16, indices: Range<usize>) -> &[SliceAnnotation] {
        if indices.is_empty() {
            return &[];
        }
        let start = self.annotations.partition_point(|entry| {
            (entry.depth, entry.slice_index as usize) < (depth, indices.start)
        });
        let end = start
            + self.annotations[start..].partition_point(|entry| {
                (entry.depth, entry.slice_index as usize) < (depth, indices.end)
            });
        &self.annotations[start..end]
    }

    pub fn rebuild_indexes(&mut self) {
        for lane in &mut self.lanes {
            lane.rebuild_lod();
        }
    }

    pub fn domain(&self) -> TrackDomain {
        self.kind.domain()
    }

    pub fn slice_count(&self) -> usize {
        self.lanes.iter().map(|lane| lane.slices.len()).sum()
    }

    pub fn depth_count(&self) -> usize {
        self.lanes.len()
    }

    pub fn slice(&self, depth: u16, slice_index: usize) -> Option<&Slice> {
        self.lanes
            .get(depth as usize)
            .and_then(|lane| lane.slices.get(slice_index))
    }

    pub fn parent_index(&self, depth: usize, index: usize) -> Option<usize> {
        let parents = self.lanes.get(depth.checked_sub(1)?)?;
        let lane = self.lanes.get(depth)?;
        if let Some(&parent) = lane.parent_indices.get(index) {
            return Some(parent);
        }
        parents.find_parent_of(lane.slices.get(index)?)
    }

    pub fn correlation_key(&self, depth: u16, slice_index: usize) -> Option<u64> {
        let index = u32::try_from(slice_index).ok()?;
        self.correlations
            .binary_search_by_key(&(depth, index), |entry| (entry.depth, entry.slice_index))
            .ok()
            .map(|pos| self.correlations[pos].key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CounterSample {
    pub timestamp_ns: u64,
    pub value: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct CounterTrack {
    pub name: String,
    pub unit: Option<String>,
    /// Call `normalize` after changing values or adding samples.
    pub samples: Vec<CounterSample>,
    #[serde(skip)]
    value_range: Option<(f64, f64)>,
}

impl CounterTrack {
    /// Builds a normalized [`CounterTrack`] whose samples are strictly finite and
    /// sorted by `timestamp_ns` (preserving relative order for equal timestamps).
    pub fn new(name: String, unit: Option<String>, samples: Vec<CounterSample>) -> Self {
        let mut track = Self {
            name,
            unit,
            samples,
            value_range: None,
        };
        track.normalize();
        track
    }

    /// Drop non-finite samples, cache the vertical scale, and sort by timestamp.
    pub fn normalize(&mut self) {
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        self.samples.retain(|sample| {
            if !sample.value.is_finite() {
                return false;
            }
            min = min.min(sample.value);
            max = max.max(sample.value);
            true
        });
        self.value_range = (!self.samples.is_empty()).then_some((min, max));
        if !self.samples.is_sorted_by_key(|sample| sample.timestamp_ns) {
            self.samples.sort_by_key(|sample| sample.timestamp_ns);
        }
    }

    pub fn value_range(&self) -> Option<(f64, f64)> {
        self.value_range
    }

    /// Samples in the half-open interval [start_ns, end_ns).
    pub fn samples_in(&self, start_ns: u64, end_ns: u64) -> &[CounterSample] {
        let first = self.samples.partition_point(|s| s.timestamp_ns < start_ns);
        let rest = &self.samples[first..];
        &rest[..rest.partition_point(|s| s.timestamp_ns < end_ns)]
    }
}

impl<'de> Deserialize<'de> for CounterTrack {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct CounterTrackData {
            name: String,
            unit: Option<String>,
            samples: Vec<CounterSample>,
        }
        let data = CounterTrackData::deserialize(deserializer)?;
        Ok(Self::new(data.name, data.unit, data.samples))
    }
}

/// Capture context shared by standalone traces and manifests.
/// A missing field is unknown. Never infer GPU model from the executable name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureMetadata {
    /// Producer application name, independent of per-run process and swapchain IDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    pub backend: Option<String>,
    pub commit_hash: Option<String>,
    pub branch: Option<String>,
    pub baseline_frame: Option<u64>,
    pub marker_namespace: Option<String>,
    pub run_id: Option<String>,
    pub scenario: Option<String>,
    pub phase: Option<String>,
    pub gpu: Option<String>,
    pub driver: Option<String>,
    pub resolution: Option<String>,
    pub quality: Option<String>,
    pub seed: Option<u64>,
    pub capture_mode: Option<String>,
    pub frame_source: Option<String>,
    /// Set by the reader when choosing a preview from multiple viable streams.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ambiguous_stream: bool,
    /// Explicit trace subset. A restricted and a full trace are not equivalent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_prefix: Option<String>,
    pub clock_id: Option<String>,
    pub clock_origin_ns: Option<u64>,
    pub clock_error_ns: Option<u64>,
    pub warmup_frames: usize,
}

/// Named positions, e.g. level load, first encounter and steady-state boundaries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub timestamp_ns: u64,
    pub name: String,
}

/// Explicit resource lifetime notifications. Counts cover the observed window only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResourceEvent {
    pub timestamp_ns: u64,
    pub resource_id: u64,
    pub bytes: u64,
    pub created: bool,
}

/// Core format-independent trace session storing only factual trace data.
///
/// Derived aggregations such as marker summaries and regression diffs are computed
/// uniformly by `insights-query` from `tracks`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceSession {
    pub source_format: SourceFormat,
    #[serde(default)]
    pub metadata: CaptureMetadata,
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    pub resources: Vec<ResourceEvent>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub device: DeviceInfo,
    pub start_ns: u64,
    pub end_ns: u64,
    pub strings: StringInterner,
    pub frames: Vec<FrameRecord>,
    pub tracks: Vec<Track>,
    pub counters: Vec<CounterTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<FlowEdge>,
}

impl TraceSession {
    pub fn empty() -> Self {
        Self {
            source_format: SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo::default(),
            start_ns: 0,
            end_ns: 0,
            strings: StringInterner::default(),
            frames: Vec::new(),
            tracks: Vec::new(),
            counters: Vec::new(),
            flows: Vec::new(),
        }
    }

    pub fn rebuild_indexes(&mut self) {
        for track in &mut self.tracks {
            track.rebuild_indexes();
        }
        for counter in &mut self.counters {
            counter.normalize();
        }
    }

    pub fn total_slice_count(&self) -> usize {
        self.tracks.iter().map(Track::slice_count).sum()
    }

    /// Walk a marker path leaf first, without allocating for each candidate.
    pub fn marker_names<'a>(
        &'a self,
        track: &'a Track,
        depth: usize,
        index: usize,
    ) -> impl Iterator<Item = &'a str> {
        // Simultaneous JFR samples on separate drawing lanes are peers.
        let sample = self.is_sample_track(track);
        std::iter::successors(Some((depth, index)), move |&(d, i)| {
            if sample {
                return None;
            }
            Some((d.checked_sub(1)?, track.parent_index(d, i)?))
        })
        .map_while(|(d, i)| {
            let slice = track.lanes.get(d)?.slices.get(i)?;
            self.strings.get(slice.name_id)
        })
    }

    pub fn marker_path(&self, track: &Track, depth: usize, index: usize) -> Vec<String> {
        let mut path: Vec<_> = self
            .marker_names(track, depth, index)
            .map(str::to_owned)
            .collect();
        path.reverse();
        path
    }

    /// JFR samples are point observations on dedicated tracks. Exclude them
    /// from call counts as well as elapsed-time statistics.
    pub fn is_sample_track(&self, track: &Track) -> bool {
        self.sample_kind(track).is_some()
    }

    pub fn sample_kind(&self, track: &Track) -> Option<SampleKind> {
        if self.source_format != SourceFormat::Jfr {
            return None;
        }
        match self.strings.get(track.slice(0, 0)?.category_id)? {
            "jfr.cpu.sample" => Some(SampleKind::Cpu),
            "jfr.allocation.sample" => Some(SampleKind::Allocation),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_clock_alignment_needs_a_shared_calibrated_run() {
        let mut a = TraceSession::empty();
        a.start_ns = 100;
        a.metadata.run_id = Some("capture".into());
        a.metadata.clock_id = Some("monotonic".into());
        a.metadata.clock_origin_ns = Some(10_000);
        a.metadata.clock_error_ns = Some(5);
        let mut b = a.clone();
        b.metadata.clock_origin_ns = Some(9_900);
        b.metadata.clock_error_ns = Some(8);
        let (mapping, error) = TimeMapping::calibrated(&a, &b).unwrap();
        assert_eq!(mapping.to_axis(0), -200);
        assert_eq!(mapping.to_axis(200), 0);
        assert_eq!(error, 13);
        b.metadata.clock_error_ns = Some(MAX_CLOCK_ERROR_NS);
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.clock_error_ns = Some(MAX_CLOCK_ERROR_NS - 5);
        assert!(TimeMapping::calibrated(&a, &b).is_some());
        b.metadata.clock_error_ns = None;
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.clock_error_ns = Some(8);
        b.metadata.run_id = Some("different".into());
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.run_id = a.metadata.run_id.clone();
        b.metadata.clock_id = None;
        assert!(TimeMapping::calibrated(&a, &b).is_none());
    }

    #[test]
    fn time_mapping_converts_between_source_axes() {
        let first = TimeMapping::new(140, 0);
        let second = TimeMapping::new(1_000, 0);

        assert_eq!(first.to_axis(130), -10);
        assert_eq!(first.map_to(second, 130), 990);
        assert_eq!(first.offset_to(second), 860);
    }

    #[test]
    fn time_mapping_round_trips_timestamps_before_and_after_the_anchor() {
        let mapping = TimeMapping::new(1_000, 5_000);

        for source_timestamp_ns in [970, 1_000, 1_030] {
            let axis_timestamp_ns = mapping.to_axis(source_timestamp_ns);
            assert_eq!(mapping.from_axis(axis_timestamp_ns), source_timestamp_ns);
        }
    }

    #[test]
    fn time_alignment_maps_a_source_to_any_other_source() {
        let alignment = TimeAlignment::from_anchors([140, 1_000, 5_000]);

        assert_eq!(alignment.map_timestamp(0, 1, 130), Some(990));
        assert_eq!(alignment.map_timestamp(2, 0, 5_025), Some(165));
        assert_eq!(alignment.offset(1, 2), Some(4_000));
        assert_eq!(alignment.map_timestamp(3, 0, 1), None);
    }

    #[test]
    fn time_alignment_calculates_shared_bounds_and_keeps_blank_margins() {
        let alignment = TimeAlignment::from_anchors([140, 1_000]);
        let bounds = [(100, 200), (990, 1_120)];

        assert_eq!(alignment.axis_bounds(&bounds), Some((-40, 120)));
        assert_eq!(alignment.source_axis_range(0, (-40, 120)), Some((100, 260)));
        assert_eq!(
            alignment.source_axis_range(1, (-40, 120)),
            Some((960, 1_120))
        );
        assert_eq!(alignment.source_axis_range(2, (-40, 120)), None);
    }

    #[test]
    fn time_alignment_intersects_valid_windows_for_three_sources() {
        let alignment = TimeAlignment::from_anchors([140, 1_000, 5_000]);
        let bounds = [(100, 200), (990, 1_120), (4_980, 5_100)];

        assert_eq!(
            alignment.common_window(&bounds, 0, (100, 190)),
            Some(vec![(130, 190), (990, 1_050), (4_990, 5_050)])
        );
        assert_eq!(alignment.common_window(&bounds, 3, (100, 190)), None);
        assert_eq!(alignment.common_window(&bounds[..2], 0, (100, 190)), None);
        assert_eq!(
            TimeAlignment::default().axis_bounds(&[]),
            None,
            "an empty set of sources has no shared time bounds"
        );
    }

    #[test]
    fn compact_memory_layout_invariants() {
        assert_eq!(std::mem::size_of::<Slice>(), 24);
        assert_eq!(std::mem::size_of::<LodBlock>(), 24);
    }

    #[test]
    fn lane_interval_range_is_not_polluted_by_long_root_slice() {
        let track = Track::from_raw_slices(
            0,
            0,
            TrackKind::Thread { tid: 1 },
            None,
            vec![
                RawSlice {
                    start_ns: 0,
                    dur_ns: 1_000_000,
                    depth: 0,
                    name_id: 1,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 10,
                    dur_ns: 5,
                    depth: 1,
                    name_id: 2,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 900_000,
                    dur_ns: 50,
                    depth: 1,
                    name_id: 3,
                    category_id: 0,
                    correlation_key: Some(77),
                },
            ],
        );

        assert_eq!(track.depth_count(), 2);
        assert_eq!(track.lanes[0].interval_range(899_990, 900_100), 0..1);
        assert_eq!(track.lanes[1].interval_range(899_990, 900_100), 1..2);
        assert_eq!(track.correlation_key(1, 1), Some(77));
        assert_eq!(track.correlation_key(1, 0), None);
    }

    #[test]
    fn overlapping_slices_on_same_depth_spill_to_next_lane() {
        let track = Track::from_raw_slices(
            0,
            0,
            TrackKind::GpuQueue {
                queue_name: "Graphics".to_owned(),
            },
            None,
            vec![
                RawSlice {
                    start_ns: 0,
                    dur_ns: 100,
                    depth: 0,
                    name_id: 1,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 50,
                    dur_ns: 100,
                    depth: 0,
                    name_id: 2,
                    category_id: 0,
                    correlation_key: None,
                },
            ],
        );

        assert_eq!(track.depth_count(), 2);
        assert_eq!(track.lanes[0].slices.len(), 1);
        assert_eq!(track.lanes[1].slices.len(), 1);
    }

    #[test]
    fn track_domain_lod_total_duration_find_slice_and_matching_ids() {
        let mut strings = StringInterner::default();
        let alpha = strings.intern("ShadowPass");
        let beta = strings.intern("GBuffer");
        let gamma = strings.intern("ShadowResolve");
        assert_eq!(strings.matching_ids("shadow"), vec![alpha, gamma]);
        assert!(strings.matching_ids("").is_empty());
        assert_eq!(strings.matching_ids("gbuffer"), vec![beta]);

        let cpu_track = Track::from_raw_slices(
            0,
            alpha,
            TrackKind::Thread { tid: 1 },
            None,
            vec![
                RawSlice {
                    start_ns: 10,
                    dur_ns: 20,
                    depth: 0,
                    name_id: alpha,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 50,
                    dur_ns: 30,
                    depth: 0,
                    name_id: beta,
                    category_id: 0,
                    correlation_key: None,
                },
            ],
        );
        assert_eq!(cpu_track.domain(), TrackDomain::Cpu);
        assert_eq!(
            TrackKind::GpuQueue {
                queue_name: "Graphics".to_owned()
            }
            .domain(),
            TrackDomain::Gpu
        );
        let lane = &cpu_track.lanes[0];
        let block = lane.lod_block(1, 0).expect("level 1 block exists");
        assert_eq!(block.max_duration_ns, 30);
        assert_eq!(block.total_duration_ns, 50);

        assert_eq!(lane.find_slice_at(15, 0), Some(0));
        assert_eq!(lane.find_slice_at(30, 0), Some(0));
        assert_eq!(lane.find_slice_at(35, 6), Some(0));
        assert_eq!(lane.find_slice_at(45, 6), Some(1));
        assert_eq!(lane.find_slice_at(40, 2), None);
        assert_eq!(lane.find_slice_at(200, 10), None);
        assert_eq!(TraceSession::empty().total_slice_count(), 0);
    }

    #[test]
    fn sparse_annotations_follow_reordered_and_spilled_slices() {
        let raw_slices = vec![
            RawSlice {
                start_ns: 50,
                dur_ns: 40,
                depth: 0,
                name_id: 2,
                category_id: 0,
                correlation_key: None,
            },
            RawSlice {
                start_ns: 10,
                dur_ns: 60,
                depth: 0,
                name_id: 1,
                category_id: 0,
                correlation_key: None,
            },
        ];
        let raw_annotations = vec![
            (
                0,
                RawAnnotation {
                    key_id: 10,
                    value: AnnotationValue::Uint(42),
                },
            ),
            (
                0,
                RawAnnotation {
                    key_id: 11,
                    value: AnnotationValue::String(99),
                },
            ),
            (
                1,
                RawAnnotation {
                    key_id: 10,
                    value: AnnotationValue::Bool(true),
                },
            ),
        ];

        let (track, placements) = Track::from_raw_slices_detailed(
            0,
            0,
            TrackKind::GpuQueue {
                queue_name: "Graphics".to_owned(),
            },
            None,
            raw_slices,
            raw_annotations,
        );

        // Slice 1 starts earlier (10..70) -> depth 0, index 0; slice 0 overlaps (50..90) -> spills to depth 1, index 0.
        assert_eq!(placements[1], Some((0, 0)));
        assert_eq!(placements[0], Some((1, 0)));
        assert_eq!(track.annotations_for(0, 0).len(), 1);
        assert_eq!(
            track.annotations_for(0, 0)[0].value,
            AnnotationValue::Bool(true)
        );
        assert_eq!(track.annotations_for(1, 0).len(), 2);
        assert_eq!(
            track.annotations_for(1, 0)[0].value,
            AnnotationValue::Uint(42)
        );
        assert!(track.annotations_for(2, 0).is_empty());
        assert_eq!(track.annotations_in(0, 0..usize::MAX).len(), 1);
        assert_eq!(track.annotations_in(1, 0..1), track.annotations_for(1, 0));
        assert!(track.annotations_in(1, 1..1).is_empty());
        assert!(track.annotations_for(0, usize::MAX).is_empty());
    }

    #[test]
    fn trace_session_and_string_interner_round_trip_json() {
        let mut session = TraceSession::empty();
        let name_id = session.strings.intern("ShadowPass");
        let cat_id = session.strings.intern("gpu");
        let track_name = session.strings.intern("Graphics Queue");
        session.tracks.push(Track::from_raw_slices(
            0,
            track_name,
            TrackKind::GpuQueue {
                queue_name: "Graphics Queue".into(),
            },
            None,
            vec![RawSlice {
                start_ns: 100,
                dur_ns: 250,
                depth: 0,
                name_id,
                category_id: cat_id,
                correlation_key: None,
            }],
        ));
        session.counters.push(CounterTrack::new(
            "VRAM".into(),
            Some("MB".into()),
            vec![
                CounterSample {
                    timestamp_ns: 200,
                    value: 128.0,
                },
                CounterSample {
                    timestamp_ns: 100,
                    value: f64::NAN,
                },
                CounterSample {
                    timestamp_ns: 50,
                    value: 64.0,
                },
                CounterSample {
                    timestamp_ns: 150,
                    value: f64::INFINITY,
                },
            ],
        ));

        let json = serde_json::to_string(&session).expect("serialize TraceSession");
        let decoded: TraceSession = serde_json::from_str(&json).expect("deserialize TraceSession");

        assert_eq!(decoded.strings.get(name_id), Some("ShadowPass"));
        assert_eq!(decoded.strings.get(cat_id), Some("gpu"));
        assert_eq!(decoded.tracks.len(), 1);
        assert_eq!(decoded.tracks[0].lanes[0].slices[0].dur_ns, 250);
        assert_eq!(decoded.counters[0].samples.len(), 2);
        assert_eq!(decoded.counters[0].samples[0].timestamp_ns, 50);
        assert_eq!(decoded.counters[0].samples[1].timestamp_ns, 200);
        assert_eq!(decoded.counters[0].value_range(), Some((64.0, 128.0)));
        session.counters[0].samples[0].value = 256.0;
        session.rebuild_indexes();
        assert_eq!(session.counters[0].value_range(), Some((128.0, 256.0)));
    }

    #[test]
    fn depth_lane_handles_zero_duration_slices_and_parent_lookup() {
        let parents = DepthLane::new(vec![
            Slice {
                start_ns: 0,
                dur_ns: 0,
                name_id: 1,
                category_id: 0,
            },
            Slice {
                start_ns: 100,
                dur_ns: 0,
                name_id: 2,
                category_id: 0,
            },
        ]);
        let child_at_zero = Slice {
            start_ns: 0,
            dur_ns: 0,
            name_id: 3,
            category_id: 0,
        };
        let child_at_100 = Slice {
            start_ns: 100,
            dur_ns: 0,
            name_id: 4,
            category_id: 0,
        };

        assert_eq!(parents.interval_range(0, 50), 0..1);
        assert_eq!(parents.interval_range(100, 150), 1..2);
        assert_eq!(parents.find_slice_at(0, 0), Some(0));
        assert_eq!(parents.find_slice_at(100, 0), Some(1));
        assert_eq!(parents.find_parent_of(&child_at_zero), Some(0));
        assert_eq!(parents.find_parent_of(&child_at_100), Some(1));
        let mut children = DepthLane::new(vec![child_at_zero, child_at_100]);
        children.parent_indices = vec![0, 1];
        let json = serde_json::to_string(&children).unwrap();
        let decoded: DepthLane = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.parent_indices, [0, 1]);
    }

    #[test]
    fn counter_track_deserialize_normalizes_unsorted_and_non_finite_samples() {
        let raw = r#"{"name":"Temp","unit":"C","samples":[{"timestamp_ns":30,"value":70.0},{"timestamp_ns":10,"value":60.0}]}"#;
        let track: CounterTrack = serde_json::from_str(raw).unwrap();
        assert_eq!(track.samples.len(), 2);
        assert_eq!(track.samples[0].timestamp_ns, 10);
        assert_eq!(track.samples[1].timestamp_ns, 30);
    }
}
