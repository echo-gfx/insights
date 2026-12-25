use insights_model::CounterTrack;
use serde::Serialize;

use crate::lod::pixel_bucket;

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
    let raw_end =
        raw_start + track.samples[raw_start..].partition_point(|s| s.timestamp_ns <= t_end);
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

    let inv_duration = viewport_px as f64 / (t_end - t_start) as f64;
    let max_bucket = viewport_px - 1;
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
        let x = ((clamped_ts - t_start) as f64 * inv_duration) as f32;
        let bucket_idx = pixel_bucket(clamped_ts, t_start, inv_duration, max_bucket);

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
