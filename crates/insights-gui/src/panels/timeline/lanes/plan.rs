use gpui_kit::{point, px};
use insights_i18n::t;
use insights_model::{TraceSession, Track, TrackDomain, TrackId, TrackKind};
use insights_query::query_lane_lod;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::workspace::SelectedSlice;

use super::super::TimelinePanel;
use super::{LaneRow, LaneRowKind, LaneWindowQuery, OVERSCAN_ROWS, ROW_PITCH, RowPlan};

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

    /// Builds the ordered list of visible rows (pinned tracks first, then process groups and
    /// ungrouped tracks, excluding hidden tracks) without running any LoD queries.
    pub(in crate::panels::timeline) fn build_row_plan(
        &self,
        session: &TraceSession,
    ) -> Vec<RowPlan> {
        let mut plan = Vec::new();
        let mut emitted_tracks: FxHashSet<TrackId> = FxHashSet::default();
        let mut emitted_groups: FxHashSet<TrackId> = FxHashSet::default();

        let process_index_by_id: FxHashMap<TrackId, (usize, u32)> = session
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
             emitted_tracks: &mut FxHashSet<TrackId>,
             emitted_groups: &mut FxHashSet<TrackId>| {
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
    pub(in crate::panels::timeline) fn visible_row_window(
        &self,
        total_rows: usize,
    ) -> (usize, usize) {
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
    pub(in crate::panels::timeline) fn lane_rows_window(
        &self,
        query: LaneWindowQuery<'_>,
    ) -> Vec<LaneRow> {
        let LaneWindowQuery {
            session,
            row_plan,
            start,
            end,
            width_px,
            first_row,
            last_row,
        } = query;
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
    pub(super) fn resolve_row<'a>(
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
}
