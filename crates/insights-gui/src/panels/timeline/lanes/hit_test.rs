use gpui_kit::Context;
use insights_i18n::{t, tf};
use insights_model::{StringId, TraceSession, TrackDomain};
use insights_query::comparison::Instance;

use crate::workspace::{GpuGaps, MarkerKey, SelectedSlice, TimelineTarget};

use super::super::{HoverInfo, TimelinePanel};
use super::{HitTarget, ROW_PITCH};

impl TimelinePanel {
    fn select_hit(&self, hit: Option<HitTarget>, cx: &mut Context<Self>) {
        let target = self.target;
        let ws = self.workspace.clone();
        cx.defer(move |cx| {
            let _ = ws.update(cx, |ws, cx| {
                if let TimelineTarget::Source(id) = target
                    && !ws.activate_source(id, cx)
                {
                    return;
                }
                match hit {
                    Some(HitTarget::Slice(hit, _)) => {
                        if let Some(slice) = ws
                            .timeline_slot(target)
                            .and_then(|slot| SelectedSlice::from_hit(&slot.session, hit))
                        {
                            match target {
                                TimelineTarget::Compare(i) => ws.pick_pair(i, Some(slice), cx),
                                TimelineTarget::Source(_) => ws.select_slice_instance(slice, cx),
                            }
                        }
                    }
                    None => match target {
                        TimelineTarget::Compare(i) => ws.pick_pair(i, None, cx),
                        TimelineTarget::Source(_) => ws.clear_selection(cx),
                    },
                    Some(HitTarget::Aggregate {
                        marker_path: Some(key),
                        ..
                    }) if matches!(target, TimelineTarget::Source(_)) => ws.select_marker(key, cx),
                    _ => {}
                }
            });
        });
    }

    pub(super) fn click_lane(
        &mut self,
        x: f32,
        y: f32,
        width: u32,
        zoom: bool,
        cx: &mut Context<Self>,
    ) {
        let row = (y / ROW_PITCH).floor().max(0.) as usize;
        let Ok(hit) = self.workspace.read_with(cx, |ws, _| {
            let slot = ws.timeline_slot(self.target)?;
            self.hit_test_at(&slot.session, &slot.gpu_bubbles, row, x, y, width)
        }) else {
            return;
        };
        let sample = hit.as_ref().is_some_and(|(_, info)| info.sample);
        let hit = hit.map(|(target, _)| target);
        match &hit {
            Some(HitTarget::Slice(s, _)) if zoom && sample => {
                self.viewport.focus_sample(s.start_ns)
            }
            Some(HitTarget::Slice(s, end)) if zoom => {
                self.viewport.focus_range(s.start_ns, *end, 0.15)
            }
            Some(HitTarget::Aggregate {
                start_ns, end_ns, ..
            })
            | Some(HitTarget::Bubble { start_ns, end_ns }) => {
                self.viewport.focus_range(*start_ns, *end_ns, 0.15)
            }
            _ => {}
        }
        self.hovered = None;
        self.select_hit(hit, cx);
    }

    /// O(log N) single-lane hit test at `(x_px, row_index)` using `DepthLane::find_slice_at`,
    /// falling back to GPU bubble hover detection on idle gaps.
    pub(super) fn hit_test_at(
        &self,
        session: &TraceSession,
        gpu_bubbles: &GpuGaps,
        row_index: usize,
        x_px: f32,
        y_px: f32,
        width_px: u32,
    ) -> Option<(HitTarget, HoverInfo)> {
        let (track, depth) = self.resolve_row(session, row_index)?;
        let ns = self.viewport.local_time_at(x_px)?;
        let ns_per_px = self.viewport.visible_duration() as f64 / width_px.max(1) as f64;
        let tol_ns = (ns_per_px * 2.0).ceil() as u64;
        let track_name = session
            .strings
            .get(track.name_id)
            .unwrap_or(t!("ui.common.track"))
            .to_owned();

        if let Some((_, sample_lane)) = track.as_samples() {
            if depth != 0 {
                return None;
            }
            let sample_idx = sample_lane.find_sample_at(ns, tol_ns)?;
            let bucket_start = self.viewport.timestamp_at(x_px.floor());
            let bucket_end = self
                .viewport
                .timestamp_at(x_px.floor() + 1.)
                .max(bucket_start.saturating_add(1));
            let range = sample_lane.interval_range(bucket_start, bucket_end);
            if range.len() > 1 {
                let min_start = sample_lane.timestamp_ns(range.start);
                let max_end = sample_lane.timestamp_ns(range.end - 1);
                let mut common_name = session.stacks.frame_name(sample_lane.stack_id(range.start));
                for idx in range.clone() {
                    if common_name != session.stacks.frame_name(sample_lane.stack_id(idx)) {
                        common_name = None;
                        break;
                    }
                }
                let name = common_name
                    .and_then(|id| session.strings.get(id))
                    .map(str::to_owned);
                let title = match &name {
                    Some(n) => format!("{n} (×{})", range.len()),
                    None => tf!("ui.timeline.aggregated_x", v = range.len()),
                };
                let hover = HoverInfo {
                    x_px,
                    y_px,
                    title,
                    track_name,
                    depth: 0,
                    start_ns: min_start,
                    dur_ns: max_end.saturating_sub(min_start).max(1),
                    sample: true,
                    aggregate_count: Some(range.len()),
                    active_duration_ns: None,
                };
                return Some((
                    HitTarget::Aggregate {
                        start_ns: min_start,
                        end_ns: max_end,
                        marker_path: None,
                    },
                    hover,
                ));
            }
            let ts = sample_lane.timestamp_ns(sample_idx);
            let name = session
                .stacks
                .frame_name(sample_lane.stack_id(sample_idx))
                .and_then(|id| session.strings.get(id))
                .unwrap_or(t!("ui.common.slice"))
                .to_owned();
            let hover = HoverInfo {
                x_px,
                y_px,
                title: name,
                track_name,
                depth: 0,
                start_ns: ts,
                dur_ns: 0,
                sample: true,
                aggregate_count: None,
                active_duration_ns: None,
            };
            return Some((
                HitTarget::Slice(
                    Instance {
                        track_id: track.id,
                        depth: 0,
                        slice_index: sample_idx,
                        start_ns: ts,
                    },
                    ts,
                ),
                hover,
            ));
        }

        let lane = track.lanes().get(depth as usize)?;

        let Some(slice_idx) = lane.find_slice_at(ns, tol_ns) else {
            if self.show_bubbles
                && track.domain() == TrackDomain::Gpu
                && let Some(bubble) = gpu_bubbles
                    .in_range(track.id, depth, ns, ns.saturating_add(1))
                    .next()
            {
                let hover = HoverInfo {
                    x_px,
                    y_px,
                    title: t!("ui.timeline.gpu_track_gap").to_owned(),
                    track_name: format!(
                        "{} · {} → {}",
                        bubble.track_name, bubble.prev_slice_name, bubble.next_slice_name
                    ),
                    depth,
                    start_ns: bubble.start_ns,
                    dur_ns: bubble.duration_ns,
                    sample: false,
                    aggregate_count: None,
                    active_duration_ns: None,
                };
                return Some((
                    HitTarget::Bubble {
                        start_ns: bubble.start_ns,
                        end_ns: bubble.end_ns,
                    },
                    hover,
                ));
            }
            return None;
        };
        let slice_start = lane.start_ns(slice_idx);
        let slice_end = lane.end_ns(slice_idx);
        let slice_dur = slice_end.saturating_sub(slice_start);
        let slice_name_id = lane.name_id(slice_idx);
        let slice_width_px = slice_dur as f64 / ns_per_px;

        // If the slice is narrower than 1.5px, summarize its pixel bucket with active busy duration.
        if slice_width_px < 1.5 {
            let bucket_start = self.viewport.timestamp_at(x_px.floor());
            let bucket_end = self
                .viewport
                .timestamp_at(x_px.floor() + 1.)
                .max(bucket_start.saturating_add(1));
            let range = lane.interval_range(bucket_start, bucket_end);
            if range.len() > 1 {
                let mut active_ns = 0_u64;
                let mut min_start = u64::MAX;
                let mut max_end = 0_u64;
                let mut common_name: Option<StringId> = Some(lane.name_id(range.start));
                for idx in range.clone() {
                    let s_start = lane.start_ns(idx);
                    let s_end = lane.end_ns(idx);
                    min_start = min_start.min(s_start);
                    max_end = max_end.max(s_end);
                    let clipped_s = s_start.max(bucket_start);
                    let clipped_e = s_end.min(bucket_end);
                    active_ns = active_ns.saturating_add(clipped_e.saturating_sub(clipped_s));
                    if common_name != Some(lane.name_id(idx)) {
                        common_name = None;
                    }
                }
                let span_ns = max_end.saturating_sub(min_start).max(1);
                let name = common_name
                    .and_then(|id| session.strings.get(id))
                    .map(str::to_owned);
                let marker_path = name
                    .as_deref()
                    .filter(|_| !track.is_sample())
                    .filter(|_| {
                        // An aggregate spanning different parents has no single marker path.
                        let d = depth as usize;
                        d == 0
                            || track.parent_index(d, range.start).is_some_and(|first| {
                                Some(first) == track.parent_index(d, range.end - 1)
                            })
                    })
                    .map(|_| MarkerKey {
                        domain: track.domain(),
                        path: session.marker_path(track, depth as usize, range.start),
                    });
                let title = match &name {
                    Some(n) => format!("{n} (×{})", range.len()),
                    None => tf!("ui.timeline.aggregated_x", v = range.len()),
                };
                let hover = HoverInfo {
                    x_px,
                    y_px,
                    title,
                    track_name,
                    depth,
                    start_ns: min_start,
                    dur_ns: span_ns,
                    sample: track.is_sample(),
                    aggregate_count: Some(range.len()),
                    active_duration_ns: (!track.is_sample()).then_some(active_ns),
                };
                return Some((
                    HitTarget::Aggregate {
                        start_ns: min_start,
                        end_ns: max_end,
                        marker_path,
                    },
                    hover,
                ));
            }
        }

        let name = session
            .strings
            .get(slice_name_id)
            .unwrap_or(t!("ui.common.slice"))
            .to_owned();
        let hover = HoverInfo {
            x_px,
            y_px,
            title: name,
            track_name,
            depth,
            start_ns: slice_start,
            dur_ns: slice_dur,
            sample: track.is_sample(),
            aggregate_count: None,
            active_duration_ns: None,
        };
        Some((
            HitTarget::Slice(
                Instance {
                    track_id: track.id,
                    depth,
                    slice_index: slice_idx,
                    start_ns: slice_start,
                },
                slice_end,
            ),
            hover,
        ))
    }
}
