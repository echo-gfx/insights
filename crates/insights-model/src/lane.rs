//! Columnar SoA depth lane of strictly non-overlapping sorted slices.

use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};

use crate::{LodBlock, LodPyramid, StringId};

/// Lightweight `Copy` view of a single slice inside a [`DepthLane`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Slice {
    pub start_ns: u64,
    pub dur_ns: u64,
    pub name_id: StringId,
    pub category_id: StringId,
}

impl Slice {
    #[inline]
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
    #[inline]
    pub fn end_ns(self) -> u64 {
        self.start_ns.saturating_add(self.dur_ns)
    }
}

/// A single depth level of strictly non-overlapping slices stored in SoA columns.
///
/// Both `starts_ns` and `ends_ns` are monotonically non-decreasing, allowing binary
/// searches (`interval_range`, `find_slice_at`, `find_parent_of`) to scan 8-byte arrays
/// (8 timestamps per 64-byte cache line) instead of 24-byte structs.
#[derive(Clone, Debug, Default, Serialize)]
pub struct DepthLane {
    starts_ns: Vec<u64>,
    ends_ns: Vec<u64>,
    name_ids: Vec<StringId>,
    category_ids: Vec<StringId>,
    /// Indices into the preceding lane when the source supplies an action tree.
    /// Empty for traces where nesting is inferred from time intervals.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parent_indices: Vec<usize>,
    #[serde(skip)]
    lod: LodPyramid,
}

impl<'de> Deserialize<'de> for DepthLane {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct LaneData {
            starts_ns: Vec<u64>,
            ends_ns: Vec<u64>,
            name_ids: Vec<StringId>,
            category_ids: Vec<StringId>,
            #[serde(default)]
            parent_indices: Vec<usize>,
        }

        let data = LaneData::deserialize(deserializer)?;
        let len = data.starts_ns.len();
        if data.ends_ns.len() != len || data.name_ids.len() != len || data.category_ids.len() != len
        {
            return Err(serde::de::Error::custom(
                "depth lane SoA columns have mismatched lengths",
            ));
        }
        let mut lane = Self {
            starts_ns: data.starts_ns,
            ends_ns: data.ends_ns,
            name_ids: data.name_ids,
            category_ids: data.category_ids,
            parent_indices: data.parent_indices,
            lod: LodPyramid::default(),
        };
        lane.rebuild_lod();
        Ok(lane)
    }
}

impl DepthLane {
    /// Builds a [`DepthLane`] from AoS `Slice` values (used primarily in tests and small builders).
    pub fn new(slices: Vec<Slice>) -> Self {
        let len = slices.len();
        let mut lane = Self::with_capacity(len);
        for slice in slices {
            lane.push_raw(
                slice.start_ns,
                slice.end_ns(),
                slice.name_id,
                slice.category_id,
            );
        }
        lane.rebuild_lod();
        lane
    }

    /// Builds a [`DepthLane`] directly from validated equal-length SoA columns.
    pub fn from_columns(
        starts_ns: Vec<u64>,
        ends_ns: Vec<u64>,
        name_ids: Vec<StringId>,
        category_ids: Vec<StringId>,
    ) -> Self {
        let len = starts_ns.len();
        assert_eq!(ends_ns.len(), len);
        assert_eq!(name_ids.len(), len);
        assert_eq!(category_ids.len(), len);
        let mut lane = Self {
            starts_ns,
            ends_ns,
            name_ids,
            category_ids,
            parent_indices: Vec::new(),
            lod: LodPyramid::default(),
        };
        lane.rebuild_lod();
        lane
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            starts_ns: Vec::with_capacity(capacity),
            ends_ns: Vec::with_capacity(capacity),
            name_ids: Vec::with_capacity(capacity),
            category_ids: Vec::with_capacity(capacity),
            parent_indices: Vec::new(),
            lod: LodPyramid::default(),
        }
    }

    /// Appends a raw row without updating LoD. Call [`Self::rebuild_lod`] once finished.
    #[inline]
    pub fn push_raw(
        &mut self,
        start_ns: u64,
        end_ns: u64,
        name_id: StringId,
        category_id: StringId,
    ) -> usize {
        let idx = self.starts_ns.len();
        self.starts_ns.push(start_ns);
        self.ends_ns.push(end_ns.max(start_ns));
        self.name_ids.push(name_id);
        self.category_ids.push(category_id);
        idx
    }

    /// Updates `ends_ns[index]` during two-pass tree construction (e.g., RenderDoc DFS).
    #[inline]
    pub fn set_end_ns(&mut self, index: usize, end_ns: u64) {
        let start = self.starts_ns[index];
        self.ends_ns[index] = end_ns.max(start);
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.starts_ns.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.starts_ns.is_empty()
    }

    #[inline]
    pub fn starts(&self) -> &[u64] {
        &self.starts_ns
    }

    #[inline]
    pub fn ends(&self) -> &[u64] {
        &self.ends_ns
    }

    #[inline]
    pub fn name_ids(&self) -> &[StringId] {
        &self.name_ids
    }

    #[inline]
    pub fn category_ids(&self) -> &[StringId] {
        &self.category_ids
    }

    #[inline]
    pub fn start_ns(&self, index: usize) -> u64 {
        self.starts_ns[index]
    }

    #[inline]
    pub fn end_ns(&self, index: usize) -> u64 {
        self.ends_ns[index]
    }

    #[inline]
    pub fn dur_ns(&self, index: usize) -> u64 {
        self.ends_ns[index].saturating_sub(self.starts_ns[index])
    }

    #[inline]
    pub fn name_id(&self, index: usize) -> StringId {
        self.name_ids[index]
    }

    #[inline]
    pub fn category_id(&self, index: usize) -> StringId {
        self.category_ids[index]
    }

    #[inline]
    pub fn last_end_ns(&self) -> Option<u64> {
        self.ends_ns.last().copied()
    }

    #[inline]
    pub fn slice(&self, index: usize) -> Option<Slice> {
        let start_ns = *self.starts_ns.get(index)?;
        let end_ns = self.ends_ns[index];
        Some(Slice {
            start_ns,
            dur_ns: end_ns.saturating_sub(start_ns),
            name_id: self.name_ids[index],
            category_id: self.category_ids[index],
        })
    }

    #[inline]
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Slice> + '_ {
        (0..self.len()).map(|i| {
            let start_ns = self.starts_ns[i];
            let end_ns = self.ends_ns[i];
            Slice {
                start_ns,
                dur_ns: end_ns.saturating_sub(start_ns),
                name_id: self.name_ids[i],
                category_id: self.category_ids[i],
            }
        })
    }

    pub fn rebuild_lod(&mut self) {
        self.lod
            .rebuild(&self.starts_ns, &self.ends_ns, &self.name_ids);
    }

    #[inline]
    pub fn max_lod_level(&self) -> usize {
        self.lod.max_level()
    }

    #[inline]
    pub fn lod_block(&self, level: usize, block_index: usize) -> Option<LodBlock> {
        self.lod.block(level, block_index)
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        let len = self.len();
        len.saturating_mul(std::mem::size_of::<u64>() * 2 + std::mem::size_of::<StringId>() * 2)
            .saturating_add(
                self.parent_indices
                    .len()
                    .saturating_mul(std::mem::size_of::<usize>()),
            )
            .saturating_add(self.lod.estimated_bytes())
    }

    /// True when the slice at `index` lies strictly before `timestamp_ns` (a zero-duration
    /// point slice `[t, t]` is considered at `t`, not before `t`).
    #[inline]
    pub fn slice_precedes_time_at(&self, index: usize, timestamp_ns: u64) -> bool {
        let end = self.ends_ns[index];
        end < timestamp_ns || (end == timestamp_ns && self.starts_ns[index] < end)
    }

    /// True when `parent` ends before `child` and cannot contain it.
    ///
    /// Monotonic across a non-overlapping sorted [`DepthLane`], so callers may
    /// advance linearly or binary-search with `partition_point`.
    #[inline]
    pub fn parent_precedes_child(
        parent_start: u64,
        parent_end: u64,
        child_start: u64,
        child_end: u64,
    ) -> bool {
        parent_end < child_end || (parent_end == child_start && parent_start < parent_end)
    }

    /// True when `parent` contains `child` (including `[t, t]` inside `[t, t]`,
    /// while excluding an adjacent positive-duration sibling ending at `child_start`).
    #[inline]
    pub fn contains_child(
        parent_start: u64,
        parent_end: u64,
        child_start: u64,
        child_end: u64,
    ) -> bool {
        parent_start <= child_start
            && parent_end >= child_end
            && !(parent_end == child_start && parent_start < parent_end)
    }

    /// Finds the slice index in this lane that contains `[child_start, child_end]` in O(log N).
    #[inline]
    pub fn find_parent_of(&self, child_start: u64, child_end: u64) -> Option<usize> {
        let mut lo = 0_usize;
        let mut hi = self.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if Self::parent_precedes_child(
                self.starts_ns[mid],
                self.ends_ns[mid],
                child_start,
                child_end,
            ) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.len()
            && Self::contains_child(self.starts_ns[lo], self.ends_ns[lo], child_start, child_end)
        {
            Some(lo)
        } else {
            None
        }
    }

    /// Returns the exact index range of slices overlapping `[start_ns, end_ns)`
    /// (including zero-duration slices at `start_ns`) in O(log N).
    #[inline]
    pub fn interval_range(&self, start_ns: u64, end_ns: u64) -> Range<usize> {
        let len = self.len();
        if start_ns >= end_ns || len == 0 {
            return 0..0;
        }
        let mut lo = 0_usize;
        let mut hi = len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.slice_precedes_time_at(mid, start_ns) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let start = lo;
        let end = start + self.starts_ns[start..].partition_point(|&s| s < end_ns);
        start..end
    }

    /// Finds the slice covering `timestamp_ns`, or the nearest slice within `tolerance_ns`, in O(log N).
    pub fn find_slice_at(&self, timestamp_ns: u64, tolerance_ns: u64) -> Option<usize> {
        let len = self.len();
        if len == 0 {
            return None;
        }
        let mut lo = 0_usize;
        let mut hi = len;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.slice_precedes_time_at(mid, timestamp_ns) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let idx = lo;
        if idx < len && self.starts_ns[idx] <= timestamp_ns && timestamp_ns <= self.ends_ns[idx] {
            return Some(idx);
        }
        let mut best: Option<(u64, usize)> = None;
        for candidate in [idx.checked_sub(1), Some(idx)].into_iter().flatten() {
            if candidate >= len {
                continue;
            }
            let s = self.starts_ns[candidate];
            let e = self.ends_ns[candidate];
            let dist = if timestamp_ns < s {
                s - timestamp_ns
            } else {
                timestamp_ns.saturating_sub(e)
            };
            if dist <= tolerance_ns && best.is_none_or(|(best_dist, _)| dist < best_dist) {
                best = Some((dist, candidate));
            }
        }
        best.map(|(_, candidate)| candidate)
    }

    /// Remaps strings and shifts timestamps for a freshly cloned lane, rebuilding LoD once.
    pub fn remap_shifted(&mut self, string_ids: &[StringId], offset_ns: u64) {
        if offset_ns > 0 {
            for s in &mut self.starts_ns {
                *s = offset_ns.saturating_add(*s);
            }
            for e in &mut self.ends_ns {
                *e = offset_ns.saturating_add(*e);
            }
        }
        for n in &mut self.name_ids {
            *n = string_ids[*n as usize];
        }
        for c in &mut self.category_ids {
            *c = string_ids[*c as usize];
        }
        self.rebuild_lod();
    }

    /// Appends another chronological non-overlapping lane and extends LoD incrementally in O(delta).
    pub fn extend_shifted(
        &mut self,
        source: &DepthLane,
        string_ids: &[StringId],
        offset_ns: u64,
        parent_offset: usize,
    ) {
        let old_len = self.len();
        let add_len = source.len();
        if add_len == 0 {
            return;
        }
        self.starts_ns.reserve(add_len);
        self.ends_ns.reserve(add_len);
        self.name_ids.reserve(add_len);
        self.category_ids.reserve(add_len);

        if offset_ns == 0 {
            self.starts_ns.extend_from_slice(&source.starts_ns);
            self.ends_ns.extend_from_slice(&source.ends_ns);
        } else {
            self.starts_ns.extend(
                source
                    .starts_ns
                    .iter()
                    .map(|&s| offset_ns.saturating_add(s)),
            );
            self.ends_ns
                .extend(source.ends_ns.iter().map(|&e| offset_ns.saturating_add(e)));
        }
        self.name_ids
            .extend(source.name_ids.iter().map(|&n| string_ids[n as usize]));
        self.category_ids
            .extend(source.category_ids.iter().map(|&c| string_ids[c as usize]));
        if !source.parent_indices.is_empty() {
            self.parent_indices.extend(
                source
                    .parent_indices
                    .iter()
                    .map(|&index| index.saturating_add(parent_offset)),
            );
        }
        self.lod
            .extend_from(old_len, &self.starts_ns, &self.ends_ns, &self.name_ids);
    }
}
