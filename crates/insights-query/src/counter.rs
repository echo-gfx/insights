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
    if t_start >= t_end || viewport_px == 0 {
        return CounterLodResult::default();
    }
    let Some((track_min, track_max)) = track.value_range() else {
        return CounterLodResult::default();
    };
    let samples = track.samples_in(t_start, t_end);
    let Some(first) = samples.first() else {
        return CounterLodResult {
            track_min,
            track_max,
            ..Default::default()
        };
    };

    let inv_duration = viewport_px as f64 / (t_end - t_start) as f64;
    let mut buckets: Vec<CounterBucket> =
        Vec::with_capacity((viewport_px as usize).min(samples.len()));
    let (mut visible_min, mut visible_max) = (first.value, first.value);
    let mut last_pixel = None;

    for sample in samples {
        visible_min = visible_min.min(sample.value);
        visible_max = visible_max.max(sample.value);
        let x = ((sample.timestamp_ns - t_start) as f64 * inv_duration) as f32;
        let pixel = pixel_bucket(sample.timestamp_ns, t_start, inv_duration, viewport_px - 1);
        if last_pixel == Some(pixel)
            && let Some(bucket) = buckets.last_mut()
        {
            bucket.x_end = x;
            bucket.timestamp_ns = sample.timestamp_ns;
            bucket.min_value = bucket.min_value.min(sample.value);
            bucket.max_value = bucket.max_value.max(sample.value);
            bucket.last_value = sample.value;
            bucket.sample_count += 1;
        } else {
            buckets.push(CounterBucket {
                x_start: x,
                x_end: x,
                timestamp_ns: sample.timestamp_ns,
                min_value: sample.value,
                max_value: sample.value,
                last_value: sample.value,
                sample_count: 1,
            });
            last_pixel = Some(pixel);
        }
    }

    CounterLodResult {
        buckets,
        visible_min,
        visible_max,
        track_min,
        track_max,
    }
}
