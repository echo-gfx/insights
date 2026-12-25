//! Flamegraph lane rows: unified virtualized track gutter with CPU/GPU badges,
//! semantic LoD aggregates with active busy duration, O(log N) binary-search
//! hit testing, floating hover tooltip, and interactive canvas.

use insights_i18n::{t, tf};
use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    ClickEvent, Context, Font, FontWeight, Hsla, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ScrollEvent, SharedString, TextAlign, TextRun, bounds, canvas,
    div, fill, hsla, point, prelude::*, px, size,
};
use insights_ir::{FlowKind, StringId, TraceSession, Track, TrackDomain, TrackId, TrackKind};
use insights_query::{
    DrawPrimitive, comparison::Instance, flows_for_slice, query_lane_lod, query_visible_flows,
};

use crate::session::{format_duration, format_tick};
use crate::theme::TimeUnit;
use crate::workspace::{GpuGaps, SelectedSlice, resolve_marker_path};

use super::{FlowMode, HoverInfo, TimelinePanel};
use crate::workspace::MarkerKey;

/// Compact flamegraph row pitch: 18px bar + 4px vertical breathing room.
const ROW_PITCH: f32 = 22.0;
/// Slice bar height inside a row.
const BAR_HEIGHT: f32 = 18.0;
/// Minimum bar pixel width required to paint an in-bar text label.
const MIN_LABEL_PX: f32 = 42.0;
/// Extra rows rendered above and below the scroll viewport for smooth scrolling.
const OVERSCAN_ROWS: usize = 4;

/// Logical row entry in the unified virtualized timeline layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RowPlan {
    ProcessGroup {
        track_index: usize,
        track_id: TrackId,
        pid: u32,
        child_count: usize,
        collapsed: bool,
    },
    Lane {
        track_index: usize,
        track_id: TrackId,
        depth: u16,
        indented: bool,
        pinned: bool,
        is_track_start: bool,
    },
}

pub(super) enum LaneRowKind {
    ProcessGroup {
        pid: u32,
        child_count: usize,
        collapsed: bool,
    },
    Lane {
        is_gpu: bool,
        depth: u16,
        track_depth_count: usize,
        has_children: bool,
        collapsed: bool,
        indented: bool,
        pinned: bool,
        is_track_start: bool,
        primitives: Vec<DrawPrimitive>,
    },
}

/// One rendered row: its absolute row index, track metadata, and visible LoD primitives.
pub(super) struct LaneRow {
    row_index: usize,
    track_id: TrackId,
    track_name: String,
    kind: LaneRowKind,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::panels) enum DragMode {
    Pan { last_x: f32, moved: bool },
    Measure { anchor_ns: u64 },
}

/// View inputs shared by the lane canvas, bundled to keep signatures short.
pub(super) struct LaneView<'a> {
    pub selection: Option<&'a MarkerKey>,
    pub colors: &'a [u8],
    pub search_active: bool,
    pub selected_slice: Option<&'a SelectedSlice>,
    pub gpu_bubbles: &'a GpuGaps,
    pub search_matching_ids: &'a HashSet<StringId>,
    pub label_width: f32,
    pub time_unit: TimeUnit,
    pub wheel_zoom: bool,
}

/// A single slice/aggregate bar queued for the paint pass.
struct PaintBar {
    x_start: f32,
    x_end: f32,
    color: Hsla,
    selected: bool,
    exact: bool,
    height: f32,
    search_hit: bool,
    label: Option<String>,
}

/// A GPU track gap highlight queued for the paint pass.
struct PaintBubble {
    row_index: usize,
    x_start: f32,
    x_end: f32,
    label: Option<String>,
}

/// A stepped flow connector queued for the paint pass.
struct PaintFlow {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: Hsla,
    thickness: f32,
    highlighted: bool,
}

enum HitTarget {
    Slice(Instance, u64),
    Aggregate {
        start_ns: u64,
        end_ns: u64,
        marker_path: Option<MarkerKey>,
    },
    Bubble {
        start_ns: u64,
        end_ns: u64,
    },
}

pub(super) struct FlowCache {
    key: (u64, u64, FlowMode, Option<(TrackId, u16, usize)>),
    edges: Vec<insights_ir::FlowEdge>,
}

impl TimelinePanel {
    pub(crate) fn reveal(&mut self, session: &TraceSession, slice: &SelectedSlice) {
        self.hidden_tracks.remove(&slice.track_id);
        self.collapsed_tracks.remove(&slice.track_id);
        if let Some(parent) = session
            .tracks
            .iter()
            .find(|t| t.id == slice.track_id)
            .and_then(|t| t.parent_id)
        {
            self.collapsed_groups.remove(&parent);
        }
        self.collapse_version += 1;
        self.hovered = None;
        let rows = self.build_row_plan(session);
        let selected_lane = rows.iter().position(|row| {
            matches!(row, RowPlan::Lane { track_id, depth, .. }
                if *track_id == slice.track_id && *depth == slice.depth)
        });
        if let Some(idx) = selected_lane {
            let height = f32::from(self.track_scroll.bounds().size.height);
            let top = (idx as f32 * ROW_PITCH - (height * 0.4).max(ROW_PITCH)).max(0.);
            self.track_scroll.set_offset(point(px(0.), px(-top)));
        }
        self.row_plan = Some((self.collapse_version, rows));
    }
    fn select_hit(&self, hit: Option<HitTarget>, cx: &mut Context<Self>) {
        let side = self.side;
        let ws = self.workspace.clone();
        cx.defer(move |cx| {
            let _ = ws.update(cx, |ws, cx| match (side, hit) {
                (side, Some(HitTarget::Slice(hit, _))) => {
                    if let Some(slice) = SelectedSlice::from_hit(&ws.slot(side).session, hit) {
                        match side {
                            Some(i) => ws.pick_pair(i, Some(slice), cx),
                            None => ws.select_slice_instance(slice, cx),
                        }
                    }
                }
                (Some(i), None) => ws.pick_pair(i, None, cx),
                (None, None) => ws.clear_selection(cx),
                (
                    None,
                    Some(HitTarget::Aggregate {
                        marker_path: Some(key),
                        ..
                    }),
                ) => ws.select_marker(key, cx),
                _ => {}
            });
        });
    }
    fn click_lane(&mut self, x: f32, y: f32, width: u32, zoom: bool, cx: &mut Context<Self>) {
        let row = (y / ROW_PITCH).floor().max(0.) as usize;
        let Ok(hit) = self.workspace.read_with(cx, |ws, _| {
            let slot = ws.slot(self.side);
            self.hit_test_at(&slot.session, &slot.gpu_bubbles, row, x, y, width)
                .map(|(target, _)| target)
        }) else {
            return;
        };
        match &hit {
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

    /// Builds the ordered list of visible rows (pinned tracks first, then process groups and
    /// ungrouped tracks, excluding hidden tracks) without running any LoD queries.
    pub(super) fn build_row_plan(&self, session: &TraceSession) -> Vec<RowPlan> {
        let mut plan = Vec::new();
        let mut emitted_tracks: HashSet<TrackId> = HashSet::new();
        let mut emitted_groups: HashSet<TrackId> = HashSet::new();

        let process_index_by_id: HashMap<TrackId, (usize, u32)> = session
            .tracks
            .iter()
            .enumerate()
            .filter_map(|(idx, track)| match track.kind {
                TrackKind::Process { pid } => Some((track.id, (idx, pid))),
                _ => None,
            })
            .collect();

        let visible_depths_of = |track: &Track| -> usize {
            if self.collapsed_tracks.contains(&track.id) {
                track.lanes.len().min(1)
            } else {
                track.lanes.len()
            }
        };

        let emit_track_lanes = |plan: &mut Vec<RowPlan>,
                                track_index: usize,
                                track: &Track,
                                indented: bool,
                                pinned: bool| {
            let visible_depths = visible_depths_of(track);
            for depth in 0..visible_depths {
                let Ok(depth_u16) = u16::try_from(depth) else {
                    break;
                };
                plan.push(RowPlan::Lane {
                    track_index,
                    track_id: track.id,
                    depth: depth_u16,
                    indented,
                    pinned,
                    is_track_start: depth == 0,
                });
            }
        };

        // 1. Pinned tracks floated to the top in pin order
        for &pinned_id in &self.pinned_tracks {
            if self.hidden_tracks.contains(&pinned_id) {
                continue;
            }
            if let Some((track_index, track)) = session
                .tracks
                .iter()
                .enumerate()
                .find(|(_, t)| t.id == pinned_id)
                && !track.lanes.is_empty()
            {
                emit_track_lanes(&mut plan, track_index, track, false, true);
                emitted_tracks.insert(track.id);
            }
        }

        // Helper to emit a Process group and its unpinned visible children at the first point
        // either the Process track or any of its children is encountered.
        let emit_process_group =
            |proc_id: TrackId,
             plan: &mut Vec<RowPlan>,
             emitted_tracks: &mut HashSet<TrackId>,
             emitted_groups: &mut HashSet<TrackId>| {
                if !emitted_groups.insert(proc_id) {
                    return;
                }
                let Some(&(proc_idx, pid)) = process_index_by_id.get(&proc_id) else {
                    return;
                };
                let children: Vec<(usize, &Track)> = session
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| {
                        t.parent_id == Some(proc_id)
                            && !self.hidden_tracks.contains(&t.id)
                            && !emitted_tracks.contains(&t.id)
                            && !t.lanes.is_empty()
                    })
                    .collect();
                if children.is_empty() {
                    return;
                }
                let collapsed = self.collapsed_groups.contains(&proc_id);
                plan.push(RowPlan::ProcessGroup {
                    track_index: proc_idx,
                    track_id: proc_id,
                    pid,
                    child_count: children.len(),
                    collapsed,
                });
                for (child_idx, child) in children {
                    emitted_tracks.insert(child.id);
                    if !collapsed {
                        emit_track_lanes(plan, child_idx, child, true, false);
                    }
                }
            };

        // 2. Process groups and ungrouped tracks in session order
        for (track_index, track) in session.tracks.iter().enumerate() {
            if self.hidden_tracks.contains(&track.id) || emitted_tracks.contains(&track.id) {
                continue;
            }
            if matches!(track.kind, TrackKind::Process { .. }) {
                emit_process_group(
                    track.id,
                    &mut plan,
                    &mut emitted_tracks,
                    &mut emitted_groups,
                );
                if !track.lanes.is_empty() && emitted_tracks.insert(track.id) {
                    emit_track_lanes(&mut plan, track_index, track, false, false);
                }
                continue;
            }
            if let Some(parent_id) = track.parent_id
                && process_index_by_id.contains_key(&parent_id)
            {
                emit_process_group(
                    parent_id,
                    &mut plan,
                    &mut emitted_tracks,
                    &mut emitted_groups,
                );
                continue;
            }
            if !track.lanes.is_empty() {
                emit_track_lanes(&mut plan, track_index, track, false, false);
                emitted_tracks.insert(track.id);
            }
        }

        plan
    }

    /// Computes `[first_row, last_row)` currently intersecting the vertical scroll viewport.
    pub(super) fn visible_row_window(&self, total_rows: usize) -> (usize, usize) {
        if total_rows == 0 {
            return (0, 0);
        }
        let scroll_y = (-f32::from(self.track_scroll.offset().y)).max(0.0);
        let bounds_h = f32::from(self.track_scroll.bounds().size.height);
        let view_h = if bounds_h > 10.0 { bounds_h } else { 800.0 };
        let first = ((scroll_y / ROW_PITCH).floor() as usize)
            .saturating_sub(OVERSCAN_ROWS)
            .min(total_rows);
        let last = (((scroll_y + view_h) / ROW_PITCH).ceil() as usize)
            .saturating_add(OVERSCAN_ROWS)
            .min(total_rows);
        (first, last.max(first))
    }

    /// Builds LoD primitives only for rows in `[first_row, last_row)`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lane_rows_window(
        &self,
        session: &TraceSession,
        row_plan: &[RowPlan],
        start: u64,
        end: u64,
        width_px: u32,
        first_row: usize,
        last_row: usize,
    ) -> Vec<LaneRow> {
        let mut rows = Vec::with_capacity(last_row.saturating_sub(first_row));
        for (offset, entry) in row_plan[first_row..last_row.min(row_plan.len())]
            .iter()
            .enumerate()
        {
            let row_index = first_row + offset;
            match *entry {
                RowPlan::ProcessGroup {
                    track_index,
                    track_id,
                    pid,
                    child_count,
                    collapsed,
                } => {
                    let track = &session.tracks[track_index];
                    let track_name = session
                        .strings
                        .get(track.name_id)
                        .unwrap_or(t!("ui.timeline.process"))
                        .to_owned();
                    rows.push(LaneRow {
                        row_index,
                        track_id,
                        track_name,
                        kind: LaneRowKind::ProcessGroup {
                            pid,
                            child_count,
                            collapsed,
                        },
                    });
                }
                RowPlan::Lane {
                    track_index,
                    track_id,
                    depth,
                    indented,
                    pinned,
                    is_track_start,
                } => {
                    let track = &session.tracks[track_index];
                    let track_name = session
                        .strings
                        .get(track.name_id)
                        .unwrap_or(t!("ui.common.track"))
                        .to_owned();
                    let is_gpu = track.domain() == TrackDomain::Gpu;
                    let track_depth_count = track.lanes.len();
                    let has_children = track_depth_count > 1;
                    let collapsed = self.collapsed_tracks.contains(&track_id);
                    let mut primitives = Vec::new();
                    if let Some(lane) = track.lanes.get(depth as usize) {
                        query_lane_lod(lane, depth, start, end, width_px, &mut primitives);
                    }
                    rows.push(LaneRow {
                        row_index,
                        track_id,
                        track_name,
                        kind: LaneRowKind::Lane {
                            is_gpu,
                            depth,
                            track_depth_count,
                            has_children,
                            collapsed,
                            indented,
                            pinned,
                            is_track_start,
                            primitives,
                        },
                    });
                }
            }
        }
        rows
    }

    /// Maps a visual row index directly to `(track, depth)` through the active row plan.
    fn resolve_row<'a>(
        &self,
        session: &'a TraceSession,
        row_index: usize,
    ) -> Option<(&'a Track, u16)> {
        let plan = &self.row_plan.as_ref()?.1;
        match *plan.get(row_index)? {
            RowPlan::Lane {
                track_index, depth, ..
            } => Some((&session.tracks[track_index], depth)),
            RowPlan::ProcessGroup { .. } => None,
        }
    }

    /// O(log N) single-lane hit test at `(x_px, row_index)` using `DepthLane::find_slice_at`,
    /// falling back to GPU bubble hover detection on idle gaps.
    fn hit_test_at(
        &self,
        session: &TraceSession,
        gpu_bubbles: &GpuGaps,
        row_index: usize,
        x_px: f32,
        y_px: f32,
        width_px: u32,
    ) -> Option<(HitTarget, HoverInfo)> {
        let (track, depth) = self.resolve_row(session, row_index)?;
        let lane = track.lanes.get(depth as usize)?;
        let (start, end) = self.viewport.visible_range();
        let axis_ns = self.viewport.time_on_axis(x_px);
        if axis_ns < start as i128 || axis_ns >= end as i128 {
            return None;
        }
        let ns_per_px = self.viewport.visible_duration() as f64 / width_px.max(1) as f64;
        let ns = axis_ns as u64;
        let tol_ns = (ns_per_px * 2.0).ceil() as u64;
        let track_name = session
            .strings
            .get(track.name_id)
            .unwrap_or(t!("ui.common.track"))
            .to_owned();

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
        let slice = lane.slices.get(slice_idx)?;
        let slice_width_px = slice.dur_ns as f64 / ns_per_px;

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
                let mut common_name: Option<StringId> = Some(lane.slices[range.start].name_id);
                for s in &lane.slices[range.clone()] {
                    let s_end = s.end_ns();
                    min_start = min_start.min(s.start_ns);
                    max_end = max_end.max(s_end);
                    let clipped_s = s.start_ns.max(bucket_start);
                    let clipped_e = s_end.min(bucket_end);
                    active_ns = active_ns.saturating_add(clipped_e.saturating_sub(clipped_s));
                    if common_name != Some(s.name_id) {
                        common_name = None;
                    }
                }
                let span_ns = max_end.saturating_sub(min_start).max(1);
                let name = common_name
                    .and_then(|id| session.strings.get(id))
                    .map(str::to_owned);
                let marker_path = name.as_deref().map(|leaf| MarkerKey {
                    domain: track.domain(),
                    path: resolve_marker_path(session, track, depth, min_start, max_end, leaf),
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
                    aggregate_count: Some(range.len()),
                    active_duration_ns: Some(active_ns),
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
            .get(slice.name_id)
            .unwrap_or(t!("ui.common.slice"))
            .to_owned();
        let hover = HoverInfo {
            x_px,
            y_px,
            title: name,
            track_name,
            depth,
            start_ns: slice.start_ns,
            dur_ns: slice.dur_ns,
            aggregate_count: None,
            active_duration_ns: None,
        };
        Some((
            HitTarget::Slice(
                Instance {
                    track_id: track.id,
                    depth,
                    slice_index: slice_idx,
                    start_ns: slice.start_ns,
                },
                slice.end_ns(),
            ),
            hover,
        ))
    }

    /// Scrollable virtualized unified track-label column + interactive flamegraph canvas.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lanes(
        &self,
        session: &TraceSession,
        row_plan: &[RowPlan],
        rows: &[LaneRow],
        total_rows: usize,
        first_row: usize,
        last_row: usize,
        ticks: &[(i128, f32)],
        view: LaneView<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let LaneView {
            selection,
            colors,
            search_active,
            selected_slice,
            gpu_bubbles,
            search_matching_ids,
            label_width,
            time_unit,
            wheel_zoom,
        } = view;
        let theme = cx.theme().clone();
        let content_height = px((ROW_PITCH * total_rows as f32 + 16.0).max(200.0));
        let top_spacer_h = px(first_row as f32 * ROW_PITCH);
        let bottom_spacer_h = px(total_rows.saturating_sub(last_row) as f32 * ROW_PITCH + 16.0);
        let dark = theme.is_dark();
        let grid = theme.foreground.opacity(0.055);
        let track_sep = theme.border;
        let row_alt = theme.sidebar.opacity(if dark { 0.42 } else { 0.55 });
        let palette = crate::palette::TimelinePalette::get(dark);
        let mixed_agg = palette.mixed;
        let crosshair_color = theme.cyan.opacity(0.85);
        let select_border = if dark {
            hsla(0.0, 0.0, 0.98, 0.95)
        } else {
            hsla(210.0 / 360.0, 0.92, 0.24, 0.95)
        };
        let label_ink = palette.ink;
        let label_font_family = theme.font_family.clone();
        let frame_boundary_color = if dark {
            theme.cyan.opacity(0.20)
        } else {
            theme.cyan.opacity(0.24)
        };
        let search_border = theme.warning;
        let has_search = search_active;
        let measure_fill = theme.cyan.opacity(0.12);
        let measure_edge = theme.cyan.opacity(0.92);
        let crosshair = self.viewport.crosshair();
        let world_start = self.viewport.world_start();
        let (vis_start, vis_end) = self.viewport.visible_range();
        let first_frame_idx = session
            .frames
            .partition_point(|frame| frame.end_ns < vis_start);
        let mut frame_line_xs: Vec<f32> = Vec::new();
        for frame in &session.frames[first_frame_idx..] {
            if frame.start_ns > vis_end {
                break;
            }
            if let Some(x) = self.viewport.x_at(frame.start_ns) {
                frame_line_xs.push(x);
            }
            if frame_line_xs.len() > 48 {
                frame_line_xs.clear();
                break;
            }
        }
        let measure_px = self.viewport.measure_range().and_then(|(a, b)| {
            if b <= vis_start || a >= vis_end {
                return None;
            }
            let x0 = self.viewport.project(a.max(vis_start) as i128);
            let x1 = self.viewport.project(b.min(vis_end) as i128);
            Some((x0, x1))
        });

        let track_sep_rows: Vec<usize> = rows
            .iter()
            .filter_map(|row| {
                let is_sep = match row.kind {
                    LaneRowKind::ProcessGroup { .. } => row.row_index > 0,
                    LaneRowKind::Lane { is_track_start, .. } => is_track_start && row.row_index > 0,
                };
                is_sep.then_some(row.row_index)
            })
            .collect();

        let group_band_rows: Vec<usize> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.kind, LaneRowKind::ProcessGroup { .. }).then_some(row.row_index)
            })
            .collect();
        let group_band_fill = theme.tab_bar.opacity(if dark { 0.55 } else { 0.65 });
        let bubble_fill = theme.warning.opacity(if dark { 0.20 } else { 0.18 });
        let bubble_edge = theme.warning.opacity(0.85);
        let bubble_ink = theme.warning;

        let view_w = self.viewport.width_px();
        let ts_to_x = |t: u64| self.viewport.project(t as i128);
        let x_offset = ts_to_x(vis_start);

        let mut paint_bubbles: Vec<PaintBubble> = Vec::new();
        if self.show_bubbles && !gpu_bubbles.report.bubbles.is_empty() {
            for row in rows {
                let LaneRowKind::Lane {
                    is_gpu: true,
                    depth,
                    ..
                } = row.kind
                else {
                    continue;
                };
                for bubble in gpu_bubbles.in_range(row.track_id, depth, vis_start, vis_end) {
                    let x0 = ts_to_x(bubble.start_ns.max(vis_start));
                    let x1 = ts_to_x(bubble.end_ns.min(vis_end));
                    let w = x1 - x0;
                    if w < 1.0 {
                        continue;
                    }
                    let label = (w >= 56.0).then(|| {
                        let duration = format_duration(bubble.duration_ns as f64, time_unit);
                        if w >= 84. {
                            tf!("ui.timeline.gap", duration = duration)
                        } else {
                            duration
                        }
                    });
                    paint_bubbles.push(PaintBubble {
                        row_index: row.row_index,
                        x_start: x0,
                        x_end: x1,
                        label,
                    });
                }
            }
        }

        let mut paint_flows: Vec<PaintFlow> = Vec::new();
        if self.flow_mode != FlowMode::Off
            && !session.flows.is_empty()
            && (self.flow_mode == FlowMode::All || selected_slice.is_some())
        {
            let mut row_by_lane: HashMap<(TrackId, u16), usize> =
                HashMap::with_capacity(row_plan.len());
            for (idx, entry) in row_plan.iter().enumerate() {
                if let RowPlan::Lane {
                    track_id, depth, ..
                } = *entry
                {
                    row_by_lane.insert((track_id, depth), idx);
                }
            }
            let selected = selected_slice.map(|s| (s.track_id, s.depth, s.slice_index));
            let key = (vis_start, vis_end, self.flow_mode, selected);
            let mut cache = self.flow_cache.borrow_mut();
            if cache.as_ref().is_none_or(|c| c.key != key) {
                let mut edges = if self.flow_mode == FlowMode::All {
                    query_visible_flows(session, vis_start, vis_end, 160)
                } else {
                    Vec::new()
                };
                if let Some((track, depth, index)) = selected {
                    for edge in flows_for_slice(session, track, depth, index) {
                        if !edges.contains(&edge)
                            && edge.src_ts_ns.max(edge.dst_ts_ns) >= vis_start
                            && edge.src_ts_ns.min(edge.dst_ts_ns) <= vis_end
                        {
                            edges.push(edge);
                        }
                    }
                }
                *cache = Some(FlowCache { key, edges });
            }
            for edge in &cache.as_ref().unwrap().edges {
                let (Some(&src_row), Some(&dst_row)) = (
                    row_by_lane.get(&(edge.src_track_id, edge.src_depth)),
                    row_by_lane.get(&(edge.dst_track_id, edge.dst_depth)),
                ) else {
                    continue;
                };
                if (src_row < first_row && dst_row < first_row)
                    || (src_row >= last_row && dst_row >= last_row)
                {
                    continue;
                }
                let highlighted = selected_slice.is_some_and(|sel| {
                    (edge.src_track_id == sel.track_id
                        && edge.src_depth == sel.depth
                        && edge.src_slice_index as usize == sel.slice_index)
                        || (edge.dst_track_id == sel.track_id
                            && edge.dst_depth == sel.depth
                            && edge.dst_slice_index as usize == sel.slice_index)
                });
                let color = if highlighted {
                    theme.warning.opacity(0.95)
                } else if edge.kind == FlowKind::CpuToGpu {
                    theme.cyan.opacity(0.58)
                } else {
                    theme.blue.opacity(0.45)
                };
                paint_flows.push(PaintFlow {
                    x0: ts_to_x(edge.src_ts_ns).clamp(-4.0, view_w + 4.0),
                    y0: src_row as f32 * ROW_PITCH + ROW_PITCH * 0.5,
                    x1: ts_to_x(edge.dst_ts_ns).clamp(-4.0, view_w + 4.0),
                    y1: dst_row as f32 * ROW_PITCH + ROW_PITCH * 0.5,
                    color,
                    thickness: if highlighted { 2.0 } else { 1.25 },
                    highlighted,
                });
            }
            // Paint highlighted flows last so they sit clearly above background connectors
            paint_flows.sort_by_key(|f| f.highlighted);
        }

        let grid_xs: Vec<f32> = ticks.iter().map(|(_, x)| *x).collect();
        let paint_rows: Vec<(usize, Vec<PaintBar>)> = rows
            .iter()
            .filter_map(|row| {
                let LaneRowKind::Lane {
                    depth,
                    has_children,
                    primitives,
                    ..
                } = &row.kind
                else {
                    return None;
                };
                let RowPlan::Lane { track_index, .. } = row_plan[row.row_index] else {
                    return None;
                };
                let track = &session.tracks[track_index];
                let domain = track.domain();
                let base_ink =
                    |id: u32| palette.slice(domain, colors.get(id as usize).copied().unwrap_or(0));
                let is_container = *depth == 0 && *has_children;
                let bars = primitives
                    .iter()
                    .map(|primitive| match primitive {
                        DrawPrimitive::Slice {
                            name_id,
                            slice_index,
                            x_start,
                            x_end,
                            ..
                        } => {
                            let width_px = (*x_end - *x_start).max(1.0);
                            let name = session.strings.get(*name_id);
                            let exact = selected_slice.is_some_and(|s| {
                                s.track_id == row.track_id
                                    && s.depth == *depth
                                    && s.slice_index == *slice_index
                            });
                            let selected = exact
                                || selection.is_some_and(|key| {
                                    key.domain == domain
                                        && key.path.last().map(String::as_str) == name
                                        && insights_query::comparison::matches_path(
                                            session,
                                            track,
                                            *depth,
                                            *slice_index,
                                            &key.path,
                                        )
                                });
                            let search_hit = has_search && search_matching_ids.contains(name_id);
                            let base_color = if is_container {
                                palette.container
                            } else {
                                base_ink(*name_id)
                            };
                            let color = if has_search && !search_hit && !selected {
                                base_color.opacity(0.24)
                            } else {
                                base_color
                            };
                            let label = if width_px >= MIN_LABEL_PX {
                                name.map(|n| {
                                    if width_px >= 120.0 {
                                        format!(
                                            "{n} ({})",
                                            format_tick(
                                                track.lanes[*depth as usize].slices[*slice_index]
                                                    .dur_ns,
                                                time_unit
                                            )
                                        )
                                    } else {
                                        n.to_owned()
                                    }
                                })
                            } else {
                                None
                            };
                            PaintBar {
                                exact,
                                height: BAR_HEIGHT,
                                x_start: x_offset + *x_start,
                                x_end: x_offset + *x_end,
                                color,
                                selected,
                                search_hit,
                                label,
                            }
                        }
                        DrawPrimitive::Aggregate {
                            count,
                            active_duration_ns,
                            start_ns,
                            end_ns,
                            name_id,
                            x_start,
                            x_end,
                            ..
                        } => {
                            let width_px = (*x_end - *x_start).max(1.0);
                            let name = name_id.and_then(|id| session.strings.get(id));
                            let selected = false;
                            let search_hit = has_search
                                && name_id.is_some_and(|id| search_matching_ids.contains(&id));
                            let base_color = match name_id {
                                Some(id) => base_ink(*id),
                                None => mixed_agg,
                            };
                            let color = if has_search && !search_hit && !selected {
                                base_color.opacity(0.22)
                            } else {
                                base_color
                            };
                            let label = if width_px >= 48.0 {
                                Some(match name {
                                    Some(n) if width_px >= 100.0 => format!("{n} ×{count}"),
                                    _ => format!("×{count}"),
                                })
                            } else {
                                None
                            };
                            let busy = (*active_duration_ns as f64
                                / end_ns.saturating_sub(*start_ns).max(1) as f64)
                                .clamp(0., 1.);
                            PaintBar {
                                exact: false,
                                height: (BAR_HEIGHT * busy as f32).max(2.),
                                x_start: x_offset + *x_start,
                                x_end: x_offset + *x_end,
                                color,
                                selected,
                                search_hit,
                                label,
                            }
                        }
                    })
                    .collect();
                Some((row.row_index, bars))
            })
            .collect();

        // Compute edge-flipping floating hover tooltip element
        let tooltip_el =
            self.hovered.as_ref().map(|info| {
                let canvas_w = self
                    .lane_bounds
                    .get()
                    .map(|b| f32::from(b.size.width))
                    .unwrap_or_else(|| self.viewport.width_px())
                    .max(1.0);
                let canvas_h = f32::from(content_height);
                let tip_w = 264.0_f32;
                let tip_x = if info.x_px + 14.0 + tip_w > canvas_w {
                    (info.x_px - tip_w - 10.0).max(4.0)
                } else {
                    info.x_px + 14.0
                };
                let tip_y = if info.y_px + 104.0 > canvas_h {
                    (info.y_px - 88.0).max(4.0)
                } else {
                    info.y_px + 12.0
                };
                let busy_line = info.active_duration_ns.map(|active| {
                    let span = info.dur_ns.max(1);
                    let pct = (active as f64 / span as f64 * 100.0).clamp(0.0, 100.0);
                    tf!(
                        "ui.timeline.active_span_pct_busy",
                        p0 = format_duration(active as f64, time_unit),
                        p1 = format_duration(span as f64, time_unit),
                        pct = format!("{:.0}", pct)
                    )
                });
                crate::style::floating(div(), &theme)
                    .absolute()
                    .left(px(tip_x))
                    .top(px(tip_y))
                    .w(px(tip_w))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.popover_foreground)
                            .text_ellipsis()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(info.title.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(tf!(
                                        "ui.timeline.depth",
                                        p0 = info.track_name,
                                        p1 = info.depth
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.cyan)
                                    .whitespace_nowrap()
                                    .child(format_duration(info.dur_ns as f64, time_unit)),
                            ),
                    )
                    .when_some(busy_line, |this, line| {
                        this.child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_size(px(10.))
                                .text_color(theme.foreground)
                                .child(line),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(div().font_family(theme.mono_font_family.clone()).child(
                                format!(
                                    "@ {}",
                                    format_tick(
                                        info.start_ns.saturating_sub(world_start),
                                        time_unit
                                    )
                                ),
                            ))
                            .when(info.aggregate_count.is_some(), |this| {
                                this.child(
                                    div()
                                        .text_color(theme.cyan)
                                        .child(t!("ui.timeline.click_to_zoom")),
                                )
                            }),
                    )
            });

        let bounds_cell = self.lane_bounds.clone();
        let panel = cx.entity_id();
        let lane_area = div()
            .id("timeline-lanes")
            .relative()
            .flex_1()
            .h(content_height)
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(bounds) = this.lane_bounds.get() else {
                    return;
                };
                let x = f32::from(event.position.x - bounds.origin.x);
                let y = f32::from(event.position.y - bounds.origin.y);
                this.viewport.set_crosshair(Some(x));
                match this.drag {
                    Some(DragMode::Pan { last_x, moved }) => {
                        let dx = x - last_x;
                        if dx.abs() > 1.0 {
                            this.viewport.pan_pixels(-dx);
                            this.drag = Some(DragMode::Pan {
                                last_x: x,
                                moved: moved || dx.abs() > 2.0,
                            });
                        }
                        this.hovered = None;
                    }
                    Some(DragMode::Measure { anchor_ns }) => {
                        let current_ns = this.viewport.timestamp_at(x);
                        this.viewport
                            .set_measure_range(Some((anchor_ns, current_ns)));
                        this.hovered = None;
                    }
                    None => {
                        let row = (y / ROW_PITCH).floor().max(0.0) as usize;
                        let width = f32::from(bounds.size.width).max(1.0) as u32;
                        let hovered = this
                            .workspace
                            .read_with(cx, |ws, _| {
                                this.hit_test_at(
                                    &ws.slot(this.side).session,
                                    &ws.slot(this.side).gpu_bubbles,
                                    row,
                                    x,
                                    y,
                                    width,
                                )
                                .map(|(_, info)| info)
                            })
                            .ok()
                            .flatten();
                        this.hovered = hovered;
                    }
                }
                this.viewport_changed(cx);
            }))
            .on_hover(cx.listener(|this, hovered, _, cx| {
                if !*hovered {
                    this.viewport.set_crosshair(None);
                    this.drag = None;
                    this.hovered = None;
                    this.viewport_changed(cx);
                }
            }))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
                let (dx, dy) = match event.delta {
                    gpui_kit::ScrollDelta::Pixels(point) => {
                        (f32::from(point.x), f32::from(point.y))
                    }
                    gpui_kit::ScrollDelta::Lines(point) => (point.x * 40.0, point.y * 40.0),
                };
                if dx.abs() > dy.abs() && dx.abs() > 0.5 {
                    this.viewport.pan_pixels(-dx);
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                } else if event.modifiers.control || (wheel_zoom && !event.modifiers.shift) {
                    let anchor = this
                        .lane_bounds
                        .get()
                        .map(|bounds| f32::from(event.position.x - bounds.origin.x));
                    let factor = if dy < 0.0 { 0.84 } else { 1.18 };
                    if let Some(x) = anchor {
                        this.viewport
                            .zoom_at_ratio((x / this.viewport.width_px()) as f64, factor);
                    } else {
                        this.viewport.zoom_centered(factor);
                    }
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                } else if !wheel_zoom && event.modifiers.shift {
                    this.viewport.pan_pixels(-dy);
                    this.hovered = None;
                    cx.stop_propagation();
                    this.viewport_changed(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    let Some(bounds) = this.lane_bounds.get() else {
                        return;
                    };
                    let x = f32::from(event.position.x - bounds.origin.x);
                    this.drag = Some(DragMode::Pan {
                        last_x: x,
                        moved: true,
                    });
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let Some(bounds) = this.lane_bounds.get() else {
                        return;
                    };
                    let x = f32::from(event.position.x - bounds.origin.x);
                    let y = f32::from(event.position.y - bounds.origin.y);
                    this.focus.focus(window, cx);
                    if event.click_count >= 2 && !event.modifiers.shift {
                        this.click_lane(
                            x,
                            y,
                            f32::from(bounds.size.width).max(1.) as u32,
                            true,
                            cx,
                        );
                        this.drag = None;
                        this.viewport_changed(cx);
                        return;
                    }
                    if event.modifiers.shift {
                        let anchor_ns = this.viewport.timestamp_at(x);
                        this.viewport
                            .set_measure_range(Some((anchor_ns, anchor_ns)));
                        this.drag = Some(DragMode::Measure { anchor_ns });
                    } else {
                        this.viewport.set_measure_range(None);
                        if this.side.is_none() {
                            let ws = this.workspace.clone();
                            cx.defer(move |cx| {
                                let _ = ws.update(cx, |ws, cx| ws.set_active_time_range(None, cx));
                            });
                        }
                        this.drag = Some(DragMode::Pan {
                            last_x: x,
                            moved: false,
                        });
                    }
                    this.viewport_changed(cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    match this.drag.take() {
                        Some(DragMode::Measure { .. }) if this.side.is_none() => {
                            let range = this.viewport.measure_range();
                            let ws = this.workspace.clone();
                            cx.defer(move |cx| {
                                let _ = ws.update(cx, |ws, cx| ws.set_active_time_range(range, cx));
                            });
                        }
                        Some(DragMode::Pan { moved: false, .. }) => {
                            let Some(bounds) = this.lane_bounds.get() else {
                                return;
                            };
                            let x = f32::from(event.position.x - bounds.origin.x);
                            let y = f32::from(event.position.y - bounds.origin.y);
                            this.click_lane(
                                x,
                                y,
                                f32::from(bounds.size.width).max(1.) as u32,
                                false,
                                cx,
                            );
                        }
                        _ => {}
                    }
                    this.viewport_changed(cx);
                }),
            )
            .child(
                canvas(
                    move |view_bounds, window, _| {
                        let previous = bounds_cell.replace(Some(view_bounds));
                        if previous.is_none_or(|b| b.size.width != view_bounds.size.width) {
                            window.on_next_frame(move |_, cx| cx.notify(panel));
                        }
                    },
                    move |view_bounds, _, window, cx| {
                        let top = view_bounds.origin.y;
                        let left = view_bounds.origin.x;
                        let width = view_bounds.size.width;
                        let height = view_bounds.size.height;

                        // Subtle vertical time grid
                        for x in &grid_xs {
                            window.paint_quad(fill(
                                bounds(point(left + px(*x), top), size(px(1.), height)),
                                grid,
                            ));
                        }

                        // Subtle frame boundary guides when zoomed to readable frame density
                        for x in &frame_line_xs {
                            window.paint_quad(fill(
                                bounds(point(left + px(*x), top), size(px(1.), height)),
                                frame_boundary_color,
                            ));
                        }

                        // Process group band shading across the lane canvas
                        for row_index in &group_band_rows {
                            let row_top = top + px(*row_index as f32 * ROW_PITCH);
                            window.paint_quad(fill(
                                bounds(point(left, row_top), size(width, px(ROW_PITCH))),
                                group_band_fill,
                            ));
                        }

                        let font = Font {
                            family: label_font_family.clone(),
                            weight: FontWeight::MEDIUM,
                            ..Font::default()
                        };
                        let font_size = px(11.0);

                        let mut wrapper =
                            window.text_system().line_wrapper(font.clone(), font_size);
                        for (row_index, row_bars) in &paint_rows {
                            let row_top = top + px(*row_index as f32 * ROW_PITCH);
                            if row_index % 2 == 1 {
                                window.paint_quad(fill(
                                    bounds(point(left, row_top), size(width, px(ROW_PITCH))),
                                    row_alt,
                                ));
                            }
                            let bar_y = row_top + px(2.0);
                            for bar in row_bars {
                                let raw_w = bar.x_end - bar.x_start;
                                let bar_w = if raw_w >= 4.0 {
                                    (raw_w - 1.0).max(1.5)
                                } else {
                                    raw_w.max(1.5)
                                };
                                let bar_bounds = bounds(
                                    point(
                                        left + px(bar.x_start),
                                        bar_y + px(BAR_HEIGHT - bar.height),
                                    ),
                                    size(px(bar_w), px(bar.height)),
                                );
                                window.paint_quad(fill(bar_bounds, bar.color));
                                if bar_w > 4. && bar.height == BAR_HEIGHT {
                                    window.paint_quad(fill(
                                        bounds(bar_bounds.origin, size(px(bar_w), px(1.))),
                                        label_ink.opacity(0.10),
                                    ));
                                }

                                // Highlight outline on selected slice or Ctrl+F search hit
                                if bar.selected || bar.search_hit {
                                    let border = if bar.exact {
                                        select_border
                                    } else if bar.search_hit {
                                        search_border
                                    } else {
                                        select_border
                                    };
                                    let thickness = if bar.exact { 2. } else { 1. };
                                    window.paint_quad(fill(
                                        bounds(
                                            point(left + px(bar.x_start), bar_y),
                                            size(px(bar_w), px(thickness)),
                                        ),
                                        border,
                                    ));
                                    window.paint_quad(fill(
                                        bounds(
                                            point(
                                                left + px(bar.x_start),
                                                bar_y + px(BAR_HEIGHT - thickness),
                                            ),
                                            size(px(bar_w), px(thickness)),
                                        ),
                                        border,
                                    ));
                                }

                                // In-bar truncated slice label when wide enough
                                if let Some(text) = &bar.label {
                                    let runs = [TextRun {
                                        len: text.len(),
                                        font: font.clone(),
                                        color: label_ink.opacity(if bar.color.a < 0.5 {
                                            0.45
                                        } else {
                                            1.
                                        }),
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    }];
                                    let (display, runs) = wrapper.truncate_line(
                                        text.clone().into(),
                                        px(bar_w - 10.),
                                        "…",
                                        &runs,
                                        gpui_kit::TruncateFrom::Middle,
                                    );
                                    let shaped = window
                                        .text_system()
                                        .shape_line(display, font_size, &runs, None);
                                    let _ = shaped.paint(
                                        point(left + px(bar.x_start + 5.0), bar_y),
                                        px(BAR_HEIGHT),
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    );
                                }
                            }
                        }

                        // GPU track gap warning bands
                        for bubble in &paint_bubbles {
                            let row_top = top + px(bubble.row_index as f32 * ROW_PITCH) + px(2.0);
                            let bw = (bubble.x_end - bubble.x_start).max(2.0);
                            window.paint_quad(fill(
                                bounds(
                                    point(left + px(bubble.x_start), row_top),
                                    size(px(bw), px(BAR_HEIGHT)),
                                ),
                                bubble_fill,
                            ));
                            window.paint_quad(fill(
                                bounds(
                                    point(left + px(bubble.x_start), row_top),
                                    size(px(bw), px(1.5)),
                                ),
                                bubble_edge,
                            ));
                            window.paint_quad(fill(
                                bounds(
                                    point(
                                        left + px(bubble.x_start),
                                        row_top + px(BAR_HEIGHT - 1.5),
                                    ),
                                    size(px(bw), px(1.5)),
                                ),
                                bubble_edge,
                            ));
                            for i in (0..bw as usize).step_by(9) {
                                for k in 0..6 {
                                    let x = i as f32 + k as f32 * 1.5;
                                    if x + 1. < bw {
                                        window.paint_quad(fill(
                                            bounds(
                                                point(
                                                    left + px(bubble.x_start + x),
                                                    row_top + px(15. - k as f32 * 3.),
                                                ),
                                                size(px(1.), px(3.)),
                                            ),
                                            bubble_edge.opacity(0.25),
                                        ));
                                    }
                                }
                            }
                            if let Some(text) = &bubble.label {
                                let run = TextRun {
                                    len: text.len(),
                                    font: font.clone(),
                                    color: bubble_ink,
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let shaped = window.text_system().shape_line(
                                    SharedString::from(text.clone()),
                                    px(10.0),
                                    &[run],
                                    None,
                                );
                                if shaped.width > px(bw - 8.) {
                                    continue;
                                }
                                let _ = shaped.paint(
                                    point(left + px(bubble.x_start + 4.0), row_top),
                                    px(BAR_HEIGHT),
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }
                        }

                        // Stepped 3-segment CPU→GPU and cross-track causal flow connectors
                        for flow in &paint_flows {
                            let t = flow.thickness;
                            let mid_x = (flow.x0 + flow.x1) * 0.5;
                            let h1_x = flow.x0.min(mid_x);
                            let h1_w = (mid_x - flow.x0).abs().max(t);
                            window.paint_quad(fill(
                                bounds(
                                    point(left + px(h1_x), top + px(flow.y0 - t * 0.5)),
                                    size(px(h1_w), px(t)),
                                ),
                                flow.color,
                            ));
                            let v_y = flow.y0.min(flow.y1);
                            let v_h = (flow.y1 - flow.y0).abs().max(t);
                            window.paint_quad(fill(
                                bounds(
                                    point(left + px(mid_x - t * 0.5), top + px(v_y)),
                                    size(px(t), px(v_h)),
                                ),
                                flow.color,
                            ));
                            let h2_x = mid_x.min(flow.x1);
                            let h2_w = (flow.x1 - mid_x).abs().max(t);
                            window.paint_quad(fill(
                                bounds(
                                    point(left + px(h2_x), top + px(flow.y1 - t * 0.5)),
                                    size(px(h2_w), px(t)),
                                ),
                                flow.color,
                            ));
                            // Source dot and destination anchor
                            let dot = if flow.highlighted { 5.0 } else { 3.5 };
                            window.paint_quad(fill(
                                bounds(
                                    point(
                                        left + px(flow.x0 - dot * 0.5),
                                        top + px(flow.y0 - dot * 0.5),
                                    ),
                                    size(px(dot), px(dot)),
                                ),
                                flow.color,
                            ));
                            let tip = if flow.highlighted { 6.0 } else { 4.5 };
                            window.paint_quad(fill(
                                bounds(
                                    point(
                                        left + px(flow.x1 - tip * 0.5),
                                        top + px(flow.y1 - tip * 0.5),
                                    ),
                                    size(px(tip), px(tip)),
                                ),
                                flow.color,
                            ));
                        }

                        // Track separator rules across the lane canvas
                        for row_index in &track_sep_rows {
                            let sep_y = top + px(*row_index as f32 * ROW_PITCH);
                            window.paint_quad(fill(
                                bounds(point(left, sep_y), size(width, px(1.))),
                                track_sep,
                            ));
                        }

                        // Shift+Drag measurement range overlay
                        if let Some((mx0, mx1)) = measure_px {
                            let mw = (mx1 - mx0).max(1.5);
                            window.paint_quad(fill(
                                bounds(point(left + px(mx0), top), size(px(mw), height)),
                                measure_fill,
                            ));
                            window.paint_quad(fill(
                                bounds(point(left + px(mx0), top), size(px(1.5), height)),
                                measure_edge,
                            ));
                            window.paint_quad(fill(
                                bounds(point(left + px(mx1), top), size(px(1.5), height)),
                                measure_edge,
                            ));
                        }

                        // Crosshair cursor line
                        if let Some(x) = crosshair {
                            window.paint_quad(fill(
                                bounds(point(left + px(x), top), size(px(1.), height)),
                                crosshair_color,
                            ));
                        }
                    },
                )
                .size_full(),
            )
            .when_some(tooltip_el, |this, el| this.child(el));

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("timeline-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.track_scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .child(
                                div()
                                    .w(px(label_width))
                                    .h(content_height)
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_col()
                                    .bg(theme.sidebar)
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .child(div().h(top_spacer_h).flex_shrink_0())
                                    .children(rows.iter().enumerate().map(|(idx, row)| {
                                        let track_id = row.track_id;
                                        match &row.kind {
                                            LaneRowKind::ProcessGroup {
                                                pid,
                                                child_count,
                                                collapsed,
                                            } => {
                                                let is_collapsed = *collapsed;
                                                div()
                                                    .id(format!("proc-group-row-{}", row.row_index))
                                                    .h(px(ROW_PITCH))
                                                    .flex_shrink_0()
                                                    .px_2()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .bg(theme.tab_bar)
                                                    .when(row.row_index > 0, |this| {
                                                        this.border_t_1().border_color(theme.border)
                                                    })
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(theme.accent))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.toggle_group_collapse(track_id, cx);
                                                    }))
                                                    .child(
                                                        Icon::new(if is_collapsed {
                                                            IconName::ChevronRight
                                                        } else {
                                                            IconName::ChevronDown
                                                        })
                                                        .size_3()
                                                        .text_color(theme.muted_foreground),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .flex_1()
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .text_ellipsis()
                                                            .overflow_hidden()
                                                            .whitespace_nowrap()
                                                            .child(row.track_name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .font_family(
                                                                theme.mono_font_family.clone(),
                                                            )
                                                            .text_size(px(10.))
                                                            .text_color(theme.muted_foreground)
                                                            .child(format!(
                                                                "PID {pid} · {child_count}"
                                                            )),
                                                    )
                                                    .into_any_element()
                                            }
                                            LaneRowKind::Lane {
                                                is_gpu,
                                                depth,
                                                track_depth_count,
                                                has_children,
                                                collapsed,
                                                indented,
                                                pinned,
                                                is_track_start,
                                                ..
                                            } => {
                                                let is_gpu = *is_gpu;
                                                let domain=match row_plan[row.row_index]{
                                                    RowPlan::Lane{track_index,..}=>session.tracks[track_index].domain(),
                                                    _=>TrackDomain::Other
                                                };
                                                let is_root = *depth == 0;
                                                let has_children = *has_children;
                                                let collapsed = *collapsed;
                                                let indented = *indented;
                                                let pinned = *pinned;
                                                let show_sep = *is_track_start && row.row_index > 0;
                                                let domain_transition = is_root
                                                    && idx > 0
                                                    && rows.get(idx - 1).is_some_and(|prev| {
                                                        matches!(
                                                            prev.kind,
                                                            LaneRowKind::Lane {
                                                                is_gpu: prev_gpu,
                                                                ..
                                                            } if prev_gpu != is_gpu
                                                        )
                                                    });
                                                let accent_color =
                                                    crate::palette::domain_ink(&theme,domain);
                                                let badge_bg = accent_color.opacity(if dark {
                                                    0.16
                                                } else {
                                                    0.12
                                                });
                                                let collapsed_extra =
                                                    track_depth_count.saturating_sub(1);
                                                let left_pad = if indented { 16.0 } else { 8.0 };

                                                div()
                                                    .id(format!("track-row-{}", row.row_index))
                                                    .relative()
                                                    .h(px(ROW_PITCH))
                                                    .flex_shrink_0()
                                                    .pl(px(left_pad))
                                                    .pr_1p5()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .when(domain_transition, |this| {
                                                        this.border_t_2().border_color(theme.border)
                                                    })
                                                    .when(show_sep && !domain_transition, |this| {
                                                        this.border_t_1().border_color(theme.border)
                                                    })
                                                    .when(pinned, |this| {
                                                        this.bg(theme.cyan.opacity(if dark {
                                                            0.07
                                                        } else {
                                                            0.06
                                                        }))
                                                    })
                                                    .when(!pinned && is_gpu, |this| {
                                                        this.bg(theme.cyan.opacity(if dark {
                                                            0.035
                                                        } else {
                                                            0.04
                                                        }))
                                                    })
                                                    .when(
                                                        !pinned
                                                            && !is_gpu
                                                            && !is_root
                                                            && row.row_index % 2 == 1,
                                                        |this| {
                                                            this.bg(theme.background.opacity(0.25))
                                                        },
                                                    )
                                                    .when(is_root && has_children, |this| {
                                                        this.cursor_pointer()
                                                            .hover(|style| style.bg(theme.accent))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.toggle_track_collapse(
                                                                        track_id, cx,
                                                                    );
                                                                },
                                                            ))
                                                    })
                                                    // 2.5px left domain accent bar spanning the full track group
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .left_0()
                                                            .top_0()
                                                            .bottom_0()
                                                            .w(px(2.5))
                                                            .bg(accent_color.opacity(if is_root {
                                                                0.9
                                                            } else {
                                                                0.45
                                                            })),
                                                    )
                                                    .when(is_root, |this| {
                                                        this.child(
                                                            div()
                                                                .w(px(12.))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .when(has_children, |el| {
                                                                    el.child(
                                                                        Icon::new(if collapsed {
                                                                            IconName::ChevronRight
                                                                        } else {
                                                                            IconName::ChevronDown
                                                                        })
                                                                        .size_3()
                                                                        .text_color(
                                                                            theme.muted_foreground,
                                                                        ),
                                                                    )
                                                                }),
                                                        )
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .flex_1()
                                                                .text_xs()
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(theme.foreground)
                                                                .text_ellipsis()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .child(row.track_name.clone()),
                                                        )
                                                        .when(
                                                            collapsed && collapsed_extra > 0,
                                                            |el| {
                                                                el.child(
                                                                    div()
                                                                        .font_family(
                                                                            theme
                                                                                .mono_font_family
                                                                                .clone(),
                                                                        )
                                                                        .text_size(px(10.))
                                                                        .text_color(
                                                                            theme.muted_foreground,
                                                                        )
                                                                        .child(format!(
                                                                            "+{collapsed_extra}"
                                                                        )),
                                                                )
                                                            },
                                                        )
                                                        .child(
                                                            div()
                                                                .id(format!(
                                                                    "track-pin-{track_id}"
                                                                ))
                                                                .size(px(15.))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .rounded(theme.radius)
                                                                .cursor_pointer()
                                                                .hover(|s| s.bg(theme.accent))
                                                                .on_click(cx.listener(
                                                                    move |this,
                                                                          _: &ClickEvent,
                                                                          _,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        this.toggle_pin_track(
                                                                            track_id, cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(
                                                                    Icon::new(IconName::ArrowUp)
                                                                        .size_2p5()
                                                                        .text_color(if pinned {
                                                                            theme.cyan
                                                                        } else {
                                                                            theme
                                                                                .muted_foreground
                                                                                .opacity(0.6)
                                                                        }),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(format!(
                                                                    "track-hide-{track_id}"
                                                                ))
                                                                .size(px(15.))
                                                                .flex_shrink_0()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .rounded(theme.radius)
                                                                .cursor_pointer()
                                                                .hover(|s| s.bg(theme.accent))
                                                                .on_click(cx.listener(
                                                                    move |this,
                                                                          _: &ClickEvent,
                                                                          _,
                                                                          cx| {
                                                                        cx.stop_propagation();
                                                                        this.hide_track(
                                                                            track_id, cx,
                                                                        );
                                                                    },
                                                                ))
                                                                .child(
                                                                    Icon::new(IconName::X)
                                                                        .size_2p5()
                                                                        .text_color(
                                                                            theme
                                                                                .muted_foreground
                                                                                .opacity(0.6),
                                                                        ),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .px_1()
                                                                .rounded(theme.radius)
                                                                .bg(badge_bg)
                                                                .font_family(
                                                                    theme.mono_font_family.clone(),
                                                                )
                                                                .text_size(px(10.))
                                                                .text_color(accent_color)
                                                                .child(if domain==TrackDomain::Other{"SYS"}else if is_gpu {
                                                                    "GPU"
                                                                } else {
                                                                    "CPU"
                                                                }),
                                                        )
                                                    })
                                                    .into_any_element()
                                            }
                                        }
                                    }))
                                    .child(div().h(bottom_spacer_h).flex_shrink_0()),
                            )
                            .child(lane_area),
                    ),
            )
            .child(Scrollbar::vertical(&self.track_scroll))
    }
}
