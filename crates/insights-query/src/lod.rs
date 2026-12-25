use insights_model::{DepthLane, StringId, Track};
use serde::Serialize;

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
    let inv_duration = viewport_px as f64 / duration;
    let min_visible_ns = 1.5 / inv_duration;
    let max_bucket = viewport_px - 1;
    let max_level = lane.max_lod_level();
    let slices = lane.slices.as_slice();
    let range = lane.interval_range(t_start, t_end);
    let mut aggregate: Option<PendingAggregate> = None;

    let mut slice_index = range.start;
    while slice_index < range.end {
        let mut accepted_block = None;
        if max_level > 0 {
            // Only power-of-two levels dividing `slice_index` can start here; odd indices
            // immediately skip the LoD probe.
            let max_aligned = if slice_index == 0 {
                max_level
            } else {
                (slice_index.trailing_zeros() as usize).min(max_level)
            };
            let remaining = range.end - slice_index;
            let max_fit = (usize::BITS - 1 - remaining.leading_zeros()) as usize;
            let top_level = max_aligned.min(max_fit);

            for level in (1..=top_level).rev() {
                let width = 1_usize << level;
                let Some(block) = lane.lod_block(level, slice_index >> level) else {
                    continue;
                };
                if (block.max_duration_ns as f64) >= min_visible_ns {
                    continue;
                }
                let first = slices[slice_index];
                let last = slices[slice_index + width - 1];
                let block_end_ns = last.end_ns();
                if first.start_ns < t_start || block_end_ns > t_end {
                    continue;
                }
                let first_bucket = pixel_bucket(first.start_ns, t_start, inv_duration, max_bucket);
                let last_bucket = pixel_bucket(last.start_ns, t_start, inv_duration, max_bucket);
                let block_span_ns = block_end_ns.saturating_sub(first.start_ns) as f64;
                if first_bucket == last_bucket || block_span_ns < min_visible_ns {
                    accepted_block =
                        Some((width, block, first.start_ns, block_end_ns, first_bucket));
                    break;
                }
            }
        }

        if let Some((width, block, start_ns, block_end_ns, bucket)) = accepted_block {
            let x_start = ((start_ns - t_start) as f64 * inv_duration) as f32;
            let end_ns = block_end_ns.min(t_end);
            let x_end = ((end_ns - t_start) as f64 * inv_duration) as f32;
            append_aggregate(
                &mut aggregate,
                out,
                AggregateSpan {
                    depth,
                    start_ns,
                    end_ns,
                    active_duration_ns: block.total_duration_ns,
                    count: width,
                    name_id: block.name_id,
                    pixel_bucket: bucket,
                    x_start,
                    x_end,
                },
            );
            slice_index += width;
            continue;
        }

        let slice = slices[slice_index];
        let slice_end = slice.end_ns();
        if slice_end > t_start && slice.start_ns < t_end {
            let visible_start = slice.start_ns.max(t_start);
            let visible_end = slice_end.min(t_end);
            let x_start = ((visible_start - t_start) as f64 * inv_duration) as f32;
            let x_end = ((visible_end - t_start) as f64 * inv_duration) as f32;
            if (x_end - x_start).max(0.0) < 1.5 {
                append_aggregate(
                    &mut aggregate,
                    out,
                    AggregateSpan {
                        depth,
                        start_ns: visible_start,
                        end_ns: visible_end,
                        active_duration_ns: visible_end.saturating_sub(visible_start),
                        count: 1,
                        name_id: Some(slice.name_id),
                        pixel_bucket: pixel_bucket(
                            visible_start,
                            t_start,
                            inv_duration,
                            max_bucket,
                        ),
                        x_start,
                        x_end,
                    },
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

#[inline]
pub(crate) fn pixel_bucket(
    timestamp_ns: u64,
    t_start: u64,
    inv_duration: f64,
    max_bucket: u32,
) -> u32 {
    (((timestamp_ns - t_start) as f64 * inv_duration) as u32).min(max_bucket)
}

#[derive(Clone, Copy)]
struct AggregateSpan {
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

#[inline]
fn append_aggregate(
    aggregate: &mut Option<PendingAggregate>,
    primitives: &mut Vec<DrawPrimitive>,
    span: AggregateSpan,
) {
    match aggregate {
        Some(current)
            if current.pixel_bucket == span.pixel_bucket && current.depth == span.depth =>
        {
            current.end_ns = current.end_ns.max(span.end_ns);
            current.x_end = current.x_end.max(span.x_end);
            current.active_duration_ns = current
                .active_duration_ns
                .saturating_add(span.active_duration_ns);
            current.count += span.count;
            if current.name_id != span.name_id {
                current.name_id = None;
            }
        }
        Some(_) => {
            primitives.push(aggregate.take().expect("aggregate exists").finish());
            *aggregate = Some(PendingAggregate::from_span(span));
        }
        None => {
            *aggregate = Some(PendingAggregate::from_span(span));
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
    #[inline]
    fn from_span(span: AggregateSpan) -> Self {
        Self {
            depth: span.depth,
            start_ns: span.start_ns,
            end_ns: span.end_ns,
            active_duration_ns: span.active_duration_ns,
            count: span.count,
            name_id: span.name_id,
            pixel_bucket: span.pixel_bucket,
            x_start: span.x_start,
            x_end: span.x_end,
        }
    }

    #[inline]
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
