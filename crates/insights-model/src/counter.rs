//! Columnar SoA counter tracks.

use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};

/// Input sample used when constructing or appending to a [`CounterTrack`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CounterSample {
    pub timestamp_ns: u64,
    pub value: f64,
}

/// Time-series counter stored in SoA columns (`timestamps_ns` + `values`).
#[derive(Clone, Debug, Serialize)]
pub struct CounterTrack {
    pub name: String,
    pub unit: Option<String>,
    timestamps_ns: Vec<u64>,
    values: Vec<f64>,
    #[serde(skip)]
    value_range: Option<(f64, f64)>,
}

impl CounterTrack {
    /// Builds a normalized [`CounterTrack`] whose samples are strictly finite and
    /// sorted by `timestamp_ns` (preserving relative order for equal timestamps).
    pub fn new(name: String, unit: Option<String>, samples: Vec<CounterSample>) -> Self {
        let mut timestamps_ns = Vec::with_capacity(samples.len());
        let mut values = Vec::with_capacity(samples.len());
        for sample in samples {
            timestamps_ns.push(sample.timestamp_ns);
            values.push(sample.value);
        }
        let mut track = Self {
            name,
            unit,
            timestamps_ns,
            values,
            value_range: None,
        };
        track.normalize();
        track
    }

    pub fn push_raw(&mut self, timestamp_ns: u64, value: f64) {
        self.timestamps_ns.push(timestamp_ns);
        self.values.push(value);
        self.value_range = None;
    }

    pub fn extend_shifted(&mut self, other: &CounterTrack, offset_ns: u64) {
        self.append_batch(other, offset_ns);
        self.finish_batch();
    }

    pub(crate) fn append_batch(&mut self, other: &CounterTrack, offset_ns: u64) {
        if other.is_empty() {
            return;
        }
        let ordered = self
            .timestamps_ns
            .last()
            .is_none_or(|&last| last <= offset_ns.saturating_add(other.timestamps_ns[0]));
        let empty = self.is_empty();
        self.timestamps_ns.extend(
            other
                .timestamps_ns
                .iter()
                .map(|&t| offset_ns.saturating_add(t)),
        );
        self.values.extend_from_slice(&other.values);
        // Normalized batches usually arrive in order. Only raw or late
        // samples need a pass over history.
        match (self.value_range, other.value_range) {
            (Some((lo, hi)), Some((a, b))) if ordered => {
                self.value_range = Some((lo.min(a), hi.max(b)));
            }
            (_, Some(range)) if empty => self.value_range = Some(range),
            _ => self.value_range = None,
        }
    }

    pub(crate) fn finish_batch(&mut self) {
        if !self.is_empty() && self.value_range.is_none() {
            self.normalize();
        }
    }

    pub fn shift_timestamps_sub(&mut self, delta_ns: u64) {
        for ts in &mut self.timestamps_ns {
            *ts = ts.saturating_sub(delta_ns);
        }
    }

    pub fn set_value(&mut self, index: usize, value: f64) {
        self.values[index] = value;
        self.value_range = None;
    }

    /// Drop non-finite samples, cache the vertical scale, and sort by timestamp.
    pub fn normalize(&mut self) {
        debug_assert_eq!(self.timestamps_ns.len(), self.values.len());
        let len = self.timestamps_ns.len();
        let mut write = 0;
        let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut sorted = true;
        let mut prev_ts = 0_u64;
        for read in 0..len {
            let v = self.values[read];
            if !v.is_finite() {
                continue;
            }
            let ts = self.timestamps_ns[read];
            if write > 0 && ts < prev_ts {
                sorted = false;
            }
            prev_ts = ts;
            min = min.min(v);
            max = max.max(v);
            self.timestamps_ns[write] = ts;
            self.values[write] = v;
            write += 1;
        }
        self.timestamps_ns.truncate(write);
        self.values.truncate(write);
        self.value_range = (write > 0).then_some((min, max));

        if !sorted {
            let mut order: Vec<usize> = (0..write).collect();
            order.sort_by_key(|&i| self.timestamps_ns[i]);
            let sorted_ts: Vec<u64> = order.iter().map(|&i| self.timestamps_ns[i]).collect();
            let sorted_val: Vec<f64> = order.iter().map(|&i| self.values[i]).collect();
            self.timestamps_ns = sorted_ts;
            self.values = sorted_val;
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
    pub fn values(&self) -> &[f64] {
        &self.values
    }

    #[inline]
    pub fn value_range(&self) -> Option<(f64, f64)> {
        self.value_range
    }

    #[inline]
    pub fn sample_range(&self, start_ns: u64, end_ns: u64) -> Range<usize> {
        let first = self.timestamps_ns.partition_point(|&ts| ts < start_ns);
        let rest = &self.timestamps_ns[first..];
        let count = rest.partition_point(|&ts| ts < end_ns);
        first..first + count
    }

    #[inline]
    pub fn estimated_bytes(&self) -> usize {
        self.len()
            .saturating_mul(std::mem::size_of::<u64>() + std::mem::size_of::<f64>())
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
            timestamps_ns: Vec<u64>,
            values: Vec<f64>,
        }
        let data = CounterTrackData::deserialize(deserializer)?;
        if data.timestamps_ns.len() != data.values.len() {
            return Err(serde::de::Error::custom(
                "counter track SoA columns have mismatched lengths",
            ));
        }
        let mut track = Self {
            name: data.name,
            unit: data.unit,
            timestamps_ns: data.timestamps_ns,
            values: data.values,
            value_range: None,
        };
        track.normalize();
        Ok(track)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_updates_range_and_normalizes_raw_or_late_values() {
        let mut series = CounterTrack::new("counter".into(), None, vec![]);
        let other = CounterTrack::new(
            "counter".into(),
            None,
            vec![
                CounterSample {
                    timestamp_ns: 1,
                    value: 4.,
                },
                CounterSample {
                    timestamp_ns: 3,
                    value: 2.,
                },
            ],
        );
        series.extend_shifted(&other, 3);
        series.extend_shifted(&other, 5);
        assert_eq!(series.timestamps(), &[4, 6, 6, 8]);
        assert_eq!(series.value_range(), Some((2., 4.)));
        series.set_value(0, f64::NAN);
        assert_eq!(series.value_range(), None);
        let mut raw = CounterTrack::new("counter".into(), None, vec![]);
        raw.push_raw(9, f64::INFINITY);
        raw.push_raw(6, 10.);
        raw.push_raw(2, -1.);
        series.extend_shifted(&raw, 0);
        assert_eq!(series.timestamps(), &[2, 6, 6, 6, 8]);
        assert_eq!(series.values(), &[-1., 2., 4., 10., 2.]);
        assert_eq!(series.value_range(), Some((-1., 10.)));
    }
}
