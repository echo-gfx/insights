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
    let range = track.sample_range(t_start, t_end);
    let timestamps = &track.timestamps()[range.clone()];
    let values = &track.values()[range];
    let Some(&first_val) = values.first() else {
        return CounterLodResult {
            track_min,
            track_max,
            ..Default::default()
        };
    };

    let inv_duration = viewport_px as f64 / (t_end - t_start) as f64;
    let mut buckets: Vec<CounterBucket> =
        Vec::with_capacity((viewport_px as usize).min(values.len()));
    let (mut visible_min, mut visible_max) = (first_val, first_val);
    let mut last_pixel = None;

    for (&timestamp_ns, &value) in timestamps.iter().zip(values.iter()) {
        visible_min = visible_min.min(value);
        visible_max = visible_max.max(value);
        let x = ((timestamp_ns - t_start) as f64 * inv_duration) as f32;
        let pixel = pixel_bucket(timestamp_ns, t_start, inv_duration, viewport_px - 1);
        if last_pixel == Some(pixel)
            && let Some(bucket) = buckets.last_mut()
        {
            bucket.x_end = x;
            bucket.timestamp_ns = timestamp_ns;
            bucket.min_value = bucket.min_value.min(value);
            bucket.max_value = bucket.max_value.max(value);
            bucket.last_value = value;
            bucket.sample_count += 1;
        } else {
            buckets.push(CounterBucket {
                x_start: x,
                x_end: x,
                timestamp_ns,
                min_value: value,
                max_value: value,
                last_value: value,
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
