//! Clock translation, shared time axes, frames, and checkpoints.

use serde::{Deserialize, Serialize};

use crate::{MAX_CLOCK_ERROR_NS, TraceSession};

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

    /// Advance the source anchor when a live window rebases its clock origin earlier.
    pub const fn shift_source(self, delta_ns: u64) -> Self {
        Self {
            source_anchor_ns: self.source_anchor_ns.saturating_add(delta_ns),
            axis_anchor_ns: self.axis_anchor_ns,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FrameRecord {
    pub frame_number: u64,
    pub start_ns: u64,
    pub end_ns: u64,
}

impl FrameRecord {
    #[inline]
    pub fn duration_ns(self) -> u64 {
        self.end_ns.saturating_sub(self.start_ns)
    }
}

/// Named positions, e.g. level load, first encounter and steady-state boundaries.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub timestamp_ns: u64,
    pub name: String,
}
