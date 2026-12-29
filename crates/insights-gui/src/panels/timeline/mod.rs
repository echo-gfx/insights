//! Center workbench panel: Frame Strip overview + ruler + virtualized
//! unified-gutter multi-depth LoD flamegraph + collapsible counter tracks.

use insights_i18n::{t, tf};
mod counters;
mod frame_strip;
mod lanes;
mod ruler;
mod tile_cache;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    App, Bounds, Context, FocusHandle, Focusable, FontWeight, IntoElement, Pixels, Render,
    ScrollHandle, WeakEntity, Window, div, prelude::*, px,
};
use insights_model::{TraceSession, TrackDomain};

use ruler::nice_step;

use crate::session::{format_duration, format_tick};
use crate::viewport::TimelineViewport;
use crate::workspace::{SelectedSlice, SourceId, TimelineTarget, Workspace};

type TrackLayoutSignature = Vec<(u32, Option<u32>, usize, TrackDomain, Option<u32>)>;

fn track_layout_signature(session: &TraceSession) -> TrackLayoutSignature {
    session
        .tracks
        .iter()
        .map(|track| {
            let process_id = match &track.kind {
                insights_model::TrackKind::Process { pid } => Some(*pid),
                _ => None,
            };
            (
                track.id,
                track.parent_id,
                track.depth_count(),
                track.domain(),
                process_id,
            )
        })
        .collect()
}

/// Track-name column scales with window width between these bounds.
const LABEL_WIDTH_MIN: f32 = 142.0;
const LABEL_WIDTH_MAX: f32 = 168.0;

#[derive(Clone, Copy, Debug)]
pub(super) enum FrameStripDrag {
    PanViewport {
        anchor_ns: u64,
        initial_vis_start: i128,
    },
    Brush {
        anchor_ns: u64,
        current_ns: u64,
    },
}

/// Computes the initial readable 3-frame focus window centered on the slowest
/// frame. Uses strict `>` so equal-duration frames start deterministically at
/// frames `#0..#2`.
pub(super) fn default_focus_range(session: &TraceSession) -> Option<(u64, u64)> {
    let frames = &session.frames;
    if frames.len() <= 3 {
        return None;
    }
    let mut best_idx = 0_usize;
    let mut best_dur = frames[0].duration_ns();
    for (idx, frame) in frames.iter().enumerate().skip(1) {
        let dur = frame.duration_ns();
        if dur > best_dur {
            best_dur = dur;
            best_idx = idx;
        }
    }
    let lo = best_idx.saturating_sub(1).min(frames.len() - 3);
    let hi = (lo + 2).min(frames.len() - 1);
    Some((frames[lo].start_ns, frames[hi].end_ns))
}

#[derive(Clone, Debug)]
pub(super) struct HoverInfo {
    pub x_px: f32,
    pub y_px: f32,
    pub title: String,
    pub track_name: String,
    pub depth: u16,
    pub start_ns: u64,
    pub dur_ns: u64,
    pub aggregate_count: Option<usize>,
    pub sample: bool,
    pub active_duration_ns: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct LodCacheKey {
    session_ptr: usize,
    vis_start: u64,
    vis_end: u64,
    width_px: u32,
    collapse_version: u64,
    first_row: usize,
    last_row: usize,
}

struct CachedLaneRows {
    key: LodCacheKey,
    rows: Vec<lanes::LaneRow>,
    total_rows: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewportChanged {
    pub(crate) activate: bool,
}
impl gpui_kit::EventEmitter<ViewportChanged> for TimelinePanel {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FlowMode {
    Direct,
    All,
    Off,
}
impl FlowMode {
    fn label(self) -> &'static str {
        match self {
            Self::Direct => t!("ui.timeline.direct"),
            Self::All => t!("ui.timeline.all_flows"),
            Self::Off => t!("ui.timeline.flows_off"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::panels::timeline) struct RowPlanKey {
    pub session_ptr: usize,
    pub session_gen: u64,
    pub collapse_version: u64,
}

pub(crate) struct TimelinePanel {
    pub(crate) target: TimelineTarget,
    compact: bool,
    pub(in crate::panels::timeline) session_gen: u64,
    row_plan: Option<(RowPlanKey, lanes::RowLayout)>,
    track_layout: TrackLayoutSignature,
    frame_cache: RefCell<Option<frame_strip::FrameCache>>,
    counter_cache: RefCell<Option<counters::CounterCache>>,
    flow_cache: RefCell<Option<lanes::FlowCache>>,
    tile_cache: RefCell<tile_cache::TileCache>,
    label_cache: Rc<RefCell<lanes::LabelShapeCache>>,
    scene_cache: RefCell<Option<(lanes::SceneCacheKey, Rc<lanes::CachedLaneScene>)>>,
    pub(crate) gutter: Option<f32>,
    gutter_drag: Option<f32>,
    pub(super) workspace: WeakEntity<Workspace>,
    pub(crate) viewport: TimelineViewport,
    /// Lane-column bounds in window coordinates, captured during prepaint.
    pub(super) lane_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Frame-strip bounds in window coordinates for click/drag frame navigation.
    pub(super) frame_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Scroll handle tracking vertical lane scroll offset for row virtualization.
    pub(super) track_scroll: ScrollHandle,
    /// Cached visible-slice LoD primitives invalidated only when viewport/collapse/session changes.
    lod_cache: Option<CachedLaneRows>,
    /// Monotonic counter bumped whenever any track's collapse state changes.
    pub(super) collapse_version: u64,
    /// Whether the collapsible counter strip below the lanes is folded.
    pub(crate) counters_collapsed: bool,
    /// Active mouse drag interaction (left/middle-drag pan or Shift+drag range measure).
    pub(super) drag: Option<lanes::DragMode>,
    /// Active drag selection or viewport pan inside the Frame Strip.
    pub(super) frame_drag: Option<FrameStripDrag>,
    /// Tracks whose sub-depth lanes (`depth > 0`) are currently collapsed.
    pub(super) collapsed_tracks: HashSet<u32>,
    /// Process groups (`TrackKind::Process`) currently folded.
    pub(super) collapsed_groups: HashSet<u32>,
    /// Track IDs pinned to the top of the timeline, in pin order.
    pub(super) pinned_tracks: Vec<u32>,
    /// Track IDs hidden from the timeline view.
    pub(super) hidden_tracks: HashSet<u32>,
    /// Whether causal flow lines are overlaid on the timeline canvas.
    flow_mode: FlowMode,
    /// Whether GPU track gap highlights are overlaid on GPU pass rows.
    pub(super) show_bubbles: bool,
    /// Hover tooltip payload for the slice/aggregate currently under the cursor.
    pub(super) hovered: Option<HoverInfo>,
    focus: FocusHandle,
}

impl TimelinePanel {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        session: &TraceSession,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut viewport = TimelineViewport::new(session.start_ns, session.end_ns, 1000.0);
        if let Some((lo, hi)) = default_focus_range(session) {
            viewport.focus_range(lo, hi, 0.03);
        }
        Self {
            workspace,
            target: TimelineTarget::Source(SourceId::PRIMARY),
            compact: false,
            session_gen: 1,
            row_plan: None,
            track_layout: track_layout_signature(session),
            frame_cache: RefCell::default(),
            counter_cache: RefCell::default(),
            flow_cache: RefCell::default(),
            tile_cache: RefCell::default(),
            label_cache: Rc::new(RefCell::new(lanes::LabelShapeCache::default())),
            scene_cache: RefCell::default(),
            gutter: None,
            gutter_drag: None,
            viewport,
            lane_bounds: Rc::new(Cell::new(None)),
            frame_bounds: Rc::new(Cell::new(None)),
            track_scroll: ScrollHandle::new(),
            lod_cache: None,
            collapse_version: 0,
            counters_collapsed: false,
            drag: None,
            frame_drag: None,
            collapsed_tracks: HashSet::new(),
            collapsed_groups: HashSet::new(),
            pinned_tracks: Vec::new(),
            hidden_tracks: HashSet::new(),
            flow_mode: FlowMode::Direct,
            show_bubbles: true,
            hovered: None,
            focus: cx.focus_handle(),
        }
    }

    pub(crate) fn sync_session(&mut self, session: &TraceSession, cx: &mut Context<Self>) {
        let width_px = self
            .lane_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.width))
            .unwrap_or_else(|| self.viewport.width_px());
        let mut viewport = TimelineViewport::new(session.start_ns, session.end_ns, width_px);
        if let Some((lo, hi)) = default_focus_range(session) {
            viewport.focus_range(lo, hi, 0.03);
        }
        self.viewport = viewport;
        self.session_gen = self.session_gen.wrapping_add(1);
        self.lod_cache = None;
        self.row_plan = None;
        self.track_layout = track_layout_signature(session);
        self.frame_cache.take();
        self.counter_cache.take();
        self.tile_cache.borrow_mut().clear();
        self.scene_cache.take();
        if session.tracks.is_empty() && !session.counters.is_empty() {
            self.counters_collapsed = false;
        }
        self.flow_cache.take();
        self.track_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.drag = None;
        self.frame_drag = None;
        self.hovered = None;
        self.collapsed_tracks.clear();
        self.collapsed_groups.clear();
        self.pinned_tracks.clear();
        self.hidden_tracks.clear();
        cx.notify();
    }

    pub(crate) fn sync_live_session(&mut self, session: &TraceSession, cx: &mut Context<Self>) {
        let width = self
            .lane_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.width))
            .unwrap_or_else(|| self.viewport.width_px());
        self.viewport.set_world(session.start_ns, session.end_ns);
        self.viewport.set_width(width);
        self.session_gen = self.session_gen.wrapping_add(1);
        self.lod_cache = None;
        self.tile_cache.borrow_mut().clear();
        self.scene_cache.take();
        let layout = track_layout_signature(session);
        if layout != self.track_layout {
            self.track_layout = layout;
            self.row_plan = None;
        } else if let Some((key, _)) = &mut self.row_plan {
            // Indices and depths still describe the same layout. Keep the
            // collapse version so pending user actions still invalidate it.
            key.session_ptr = std::ptr::from_ref(session) as usize;
            key.session_gen = self.session_gen;
        }
        self.frame_cache.take();
        self.counter_cache.take();
        self.flow_cache.take();
        cx.notify();
    }

    fn viewport_changed(&self, cx: &mut Context<Self>) {
        self.emit_viewport(true, cx);
    }

    pub(super) fn viewport_hover_changed(&self, cx: &mut Context<Self>) {
        self.emit_viewport(false, cx);
    }

    fn emit_viewport(&self, activate: bool, cx: &mut Context<Self>) {
        cx.emit(ViewportChanged { activate });
        cx.notify();
    }
    pub(crate) fn clear_hover(&mut self) {
        self.hovered = None;
    }

    fn commit_measure(&self, cx: &mut Context<Self>) {
        if let TimelineTarget::Source(id) = self.target {
            let range = self.viewport.measured_axis();
            let ws = self.workspace.clone();
            cx.defer(move |cx| {
                let _ = ws.update(cx, |ws, cx| ws.commit_measure(id, range, cx));
            });
        }
    }

    pub(crate) fn has_measure(&self) -> bool {
        self.viewport.measure_range().is_some()
    }

    pub(crate) fn clear_measure(&mut self, cx: &mut Context<Self>) {
        self.viewport.set_measure_range(None);
        self.drag = None;
        cx.notify();
    }

    pub(crate) fn zoom(&mut self, factor: f64, cx: &mut Context<Self>) {
        self.viewport.zoom_centered(factor);
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(crate) fn pan_fraction(&mut self, fraction: f64, cx: &mut Context<Self>) {
        self.viewport.pan_fraction(fraction);
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(crate) fn focus_measure(&mut self, cx: &mut Context<Self>) {
        self.viewport.focus_measure();
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(crate) fn focus_slice(&mut self, slice: &SelectedSlice, cx: &mut Context<Self>) {
        if slice.sample {
            self.viewport.focus_sample(slice.start_ns);
            self.hovered = None;
            self.viewport_changed(cx);
        } else {
            self.focus_range(slice.start_ns, slice.end_ns(), cx);
        }
    }

    pub(crate) fn focus_sample_at(&mut self, timestamp_ns: u64, cx: &mut Context<Self>) {
        self.viewport.focus_sample(timestamp_ns);
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(crate) fn focus_range(&mut self, start_ns: u64, end_ns: u64, cx: &mut Context<Self>) {
        self.viewport.focus_range(start_ns, end_ns, 0.2);
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(crate) fn reset(&mut self, cx: &mut Context<Self>) {
        self.viewport.reset();
        self.commit_measure(cx);
        self.drag = None;
        self.frame_drag = None;
        self.hovered = None;
        self.viewport_changed(cx);
    }

    pub(super) fn toggle_track_collapse(&mut self, track_id: u32, cx: &mut Context<Self>) {
        if !self.collapsed_tracks.remove(&track_id) {
            self.collapsed_tracks.insert(track_id);
        }
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }

    pub(super) fn toggle_group_collapse(&mut self, track_id: u32, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(&track_id) {
            self.collapsed_groups.insert(track_id);
        }
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }

    pub(super) fn toggle_pin_track(&mut self, track_id: u32, cx: &mut Context<Self>) {
        if let Some(pos) = self.pinned_tracks.iter().position(|&id| id == track_id) {
            self.pinned_tracks.remove(pos);
        } else {
            self.pinned_tracks.push(track_id);
        }
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }

    pub(super) fn hide_track(&mut self, track_id: u32, cx: &mut Context<Self>) {
        self.hidden_tracks.insert(track_id);
        self.pinned_tracks.retain(|&id| id != track_id);
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }

    pub(crate) fn restore_hidden_tracks(&mut self, cx: &mut Context<Self>) {
        if self.hidden_tracks.is_empty() {
            return;
        }
        self.hidden_tracks.clear();
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }

    pub(crate) fn toggle_flows(&mut self, cx: &mut Context<Self>) {
        self.flow_mode = match self.flow_mode {
            FlowMode::Direct => FlowMode::All,
            FlowMode::All => FlowMode::Off,
            FlowMode::Off => FlowMode::Direct,
        };
        cx.notify();
    }

    fn prefetch_tiles(
        &self,
        session: &std::sync::Arc<TraceSession>,
        tiles: Vec<(u64, insights_query::TileKey)>,
        cx: &mut Context<Self>,
    ) {
        if tiles.is_empty() {
            return;
        }
        let session = session.clone();
        cx.spawn(async move |this, cx| {
            let computed = cx
                .background_executor()
                .spawn(async move {
                    let mut out = Vec::with_capacity(tiles.len());
                    for (tile_gen, key) in tiles {
                        let Some(track) = session.tracks.iter().find(|t| t.id == key.track_id)
                        else {
                            out.push((tile_gen, key, None));
                            continue;
                        };
                        let prims = if let Some((_, sample_lane)) = track.as_samples() {
                            insights_query::query_sample_lane_tile_lod(
                                sample_lane,
                                key.level,
                                key.tile_index,
                            )
                        } else if let Some(lane) = track.lanes().get(key.depth as usize) {
                            insights_query::query_lane_tile_lod(
                                lane,
                                key.depth,
                                key.level,
                                key.tile_index,
                            )
                        } else {
                            Vec::new()
                        };
                        out.push((tile_gen, key, Some(std::sync::Arc::new(prims))));
                    }
                    out
                })
                .await;
            let _ = this.update(cx, |panel, cx| {
                let mut updated = false;
                {
                    let mut cache = panel.tile_cache.borrow_mut();
                    for (tile_gen, key, prims) in computed {
                        if tile_gen != panel.session_gen {
                            cache.release_in_flight(tile_gen, key);
                            continue;
                        }
                        if let Some(prims) = prims {
                            cache.insert(tile_gen, key, prims);
                            updated = true;
                        } else {
                            cache.release_in_flight(tile_gen, key);
                        }
                    }
                }
                if updated {
                    panel.lod_cache = None;
                    panel.scene_cache.take();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn toggle_bubbles(&mut self, cx: &mut Context<Self>) {
        self.show_bubbles = !self.show_bubbles;
        self.hovered = None;
        cx.notify();
    }

    pub(super) fn toggle_all_tracks(&mut self, track_ids: Vec<u32>, cx: &mut Context<Self>) {
        let any_expanded = track_ids
            .iter()
            .any(|id| !self.collapsed_tracks.contains(id));
        if any_expanded {
            for id in track_ids {
                self.collapsed_tracks.insert(id);
            }
        } else {
            self.collapsed_tracks.clear();
        }
        self.collapse_version = self.collapse_version.wrapping_add(1);
        self.hovered = None;
        cx.notify();
    }
}

impl Focusable for TimelinePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TimelinePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Ok(Some((
            session,
            frame_stats,
            gpu_bubbles,
            colors,
            selection,
            selected_slice,
            search,
            origin,
            reference,
            time_unit,
            budget_ns,
            wheel_zoom,
            compact,
        ))) = self.workspace.read_with(cx, |ws, _| {
            let slot = ws.timeline_slot(self.target)?;
            let (key, slice) = match self.target {
                TimelineTarget::Compare(i) => {
                    (ws.pair.selected.clone(), ws.pair.instances[i].clone())
                }
                TimelineTarget::Source(id) if ws.source_active(id) => {
                    (ws.selection.clone(), ws.selected_slice.clone())
                }
                TimelineTarget::Source(_) => (None, None),
            };
            Some((
                slot.session.clone(),
                slot.frame_stats.clone(),
                slot.gpu_bubbles.clone(),
                slot.color_indices.clone(),
                key,
                slice,
                ws.timeline_search(self.target),
                ws.timeline_origin(self.target)
                    .unwrap_or(i128::from(slot.session.start_ns)),
                ws.timeline_reference(self.target),
                ws.prefs.time_unit,
                ws.prefs.frame_budget_ns(),
                ws.prefs.wheel_zoom,
                matches!(self.target, TimelineTarget::Compare(_)) || ws.has_sources(),
            ))
        })
        else {
            return div().into_any_element();
        };

        self.compact = compact;
        // Sync measured lane width before computing ticks/LoD so we never trigger a notify loop.
        if let Some(bounds) = self.lane_bounds.get() {
            let measured = f32::from(bounds.size.width);
            if measured > 1.0 && (measured - self.viewport.width_px()).abs() > 0.5 {
                self.viewport.set_width(measured);
            }
        }

        let window_width = f32::from(window.viewport_size().width);
        let label_width = self
            .gutter
            .unwrap_or_else(|| (window_width * 0.125).clamp(LABEL_WIDTH_MIN, LABEL_WIDTH_MAX));
        let (visible_start, visible_end) = self.viewport.visible_range();
        let world_start = self.viewport.world_start();
        let world_end = self.viewport.world_end();
        let is_zoomed = visible_start > world_start || visible_end < world_end;
        let lane_width = self
            .lane_bounds
            .get()
            .map(|bounds| f32::from(bounds.size.width))
            .unwrap_or_else(|| self.viewport.width_px())
            .max(1.0);
        let step = nice_step(self.viewport.visible_duration(), lane_width);
        let (start, end) = self.viewport.axis();
        let reference_x = reference
            .filter(|t| (start..end).contains(t))
            .map(|t| label_width + self.viewport.project(t));
        let make_ticks = |interval: u64| {
            let interval = interval as i128;
            let first = start + (origin - start).rem_euclid(interval);
            std::iter::successors(Some(first), move |v| Some(v + interval))
                .take_while(move |t| *t <= end)
        };
        let ticks = make_ticks(step)
            .map(|t| (t - origin, self.viewport.project(t)))
            .collect::<Vec<_>>();
        let minor_ticks = make_ticks((step / 2).max(1))
            .filter(|t| (t - origin) % step as i128 != 0)
            .map(|t| self.viewport.project(t))
            .collect::<Vec<_>>();
        let data_width = (self.viewport.project(visible_end as i128)
            - self.viewport.project(visible_start as i128))
        .round()
        .max(1.) as u32;
        let plan_key = RowPlanKey {
            session_ptr: std::sync::Arc::as_ptr(&session) as usize,
            session_gen: self.session_gen,
            collapse_version: self.collapse_version,
        };
        if self.row_plan.as_ref().is_none_or(|(k, _)| *k != plan_key) {
            let layout = lanes::RowLayout::from_rows(self.build_row_plan(&session));
            self.row_plan = Some((plan_key, layout));
        }
        let row_layout = &self.row_plan.as_ref().unwrap().1;
        let row_plan = &row_layout.rows;
        let total_rows = row_plan.len();
        let (first_row, last_row) = self.visible_row_window(total_rows);
        let cache_key = LodCacheKey {
            session_ptr: std::sync::Arc::as_ptr(&session) as usize,
            vis_start: visible_start,
            vis_end: visible_end,
            width_px: data_width,
            collapse_version: self.collapse_version,
            first_row,
            last_row,
        };
        if self.lod_cache.as_ref().is_none_or(|c| c.key != cache_key) {
            let rows = self.lane_rows_window(lanes::LaneWindowQuery {
                session: &session,
                session_gen: self.session_gen,
                row_plan,
                start: visible_start,
                end: visible_end,
                width_px: data_width,
                first_row,
                last_row,
            });
            let pending_tiles = self.tile_cache.borrow_mut().take_pending_tiles();
            if !pending_tiles.is_empty() {
                self.prefetch_tiles(&session, pending_tiles, cx);
            }
            self.lod_cache = Some(CachedLaneRows {
                key: cache_key,
                rows,
                total_rows,
            });
        }
        let cached = self.lod_cache.as_ref().expect("lod cache populated");

        let collapsible_ids: Vec<u32> = session
            .tracks
            .iter()
            .filter(|track| track.depth_count() > 1)
            .map(|track| track.id)
            .collect();
        let any_expanded = collapsible_ids
            .iter()
            .any(|id| !self.collapsed_tracks.contains(id));

        let first_frame_idx = session
            .frames
            .partition_point(|frame| frame.end_ns < visible_start);
        let mut visible_frame_markers: Vec<(u64, f32)> = Vec::new();
        for frame in &session.frames[first_frame_idx..] {
            if frame.start_ns > visible_end {
                break;
            }
            if let Some(x) = self.viewport.x_at(frame.start_ns) {
                visible_frame_markers.push((frame.frame_number, x));
            }
            if visible_frame_markers.len() > 48 {
                visible_frame_markers.clear();
                break;
            }
        }
        let ruler_frame_markers: Vec<(u64, f32)> = if visible_frame_markers.len() >= 2 {
            let min_gap = visible_frame_markers
                .windows(2)
                .map(|w| w[1].1 - w[0].1)
                .fold(f32::INFINITY, f32::min);
            if min_gap >= 44.0 {
                visible_frame_markers
            } else {
                Vec::new()
            }
        } else if visible_frame_markers.len() == 1 {
            visible_frame_markers
        } else {
            Vec::new()
        };

        let crosshair_ns = self.viewport.local_crosshair();
        let measure_text = self.viewport.measure_range().map(|(a, b)| {
            let delta = b.saturating_sub(a);
            let label = format_duration(delta as f64, time_unit);
            let frame = session.frames.partition_point(|f| f.end_ns <= a);
            if let Some(frame) = session
                .frames
                .get(frame)
                .filter(|f| f.start_ns <= a && f.end_ns >= b && f.duration_ns() > 0)
            {
                format!(
                    "Δ {label} · {:.1}%",
                    delta as f64 / frame.duration_ns() as f64 * 100.
                )
            } else {
                format!("Δ {label}")
            }
        });
        let window_label = format_duration(self.viewport.visible_duration() as f64, time_unit);
        let has_frames = !session.frames.is_empty();
        let has_counters = !session.counters.is_empty();

        div()
            .id("timeline-panel")
            .track_focus(&self.focus)
            .relative()
            .overflow_hidden()
            .on_mouse_move(
                cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    if let Some(start) = this.gutter_drag {
                        if event.pressed_button != Some(gpui_kit::MouseButton::Left) {
                            this.gutter_drag = None;
                            return;
                        }
                        this.gutter = Some((f32::from(event.position.x) - start).clamp(112., 320.));
                        this.viewport_changed(cx);
                    }
                }),
            )
            .on_mouse_up(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, _| this.gutter_drag = None),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            // Compact fallback control bar only when the session has no frame strip
            .when(!has_frames && !self.compact, |this| {
                this.child(
                    div()
                        .h(px(28.))
                        .flex_shrink_0()
                        .px_2p5()
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(theme.sidebar)
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(t!("ui.timeline.window")),
                                )
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(window_label.clone()),
                                ),
                        )
                        .when(is_zoomed && window_width >= 820.0, |el| {
                            el.child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "[{} – {}]",
                                        format_tick(
                                            visible_start.saturating_sub(world_start),
                                            time_unit
                                        ),
                                        format_tick(
                                            visible_end.saturating_sub(world_start),
                                            time_unit
                                        ),
                                    )),
                            )
                        })
                        .when_some(measure_text.clone(), |el, text| {
                            el.child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(theme.radius)
                                    .bg(theme.selection)
                                    .border_1()
                                    .border_color(theme.primary.opacity(0.35))
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary)
                                    .child(text),
                            )
                        })
                        .when_some(crosshair_ns.filter(|_| window_width >= 760.0), |el, ns| {
                            el.child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "@ {}",
                                        format_tick(ns.saturating_sub(world_start), time_unit)
                                    )),
                            )
                        })
                        .child(div().flex_1())
                        .when(!self.hidden_tracks.is_empty(), |el| {
                            let hidden_count = self.hidden_tracks.len();
                            el.child(
                                Button::new("timeline-restore-hidden")
                                    .ghost()
                                    .xsmall()
                                    .label(tf!(
                                        "ui.timeline.show_hidden",
                                        hidden_count = hidden_count
                                    ))
                                    .tooltip(t!("ui.timeline.restore_all_hidden_tracks"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restore_hidden_tracks(cx);
                                    })),
                            )
                        })
                        .when(!session.flows.is_empty(), |el| {
                            el.child(
                                Button::new("timeline-toggle-flows")
                                    .ghost()
                                    .xsmall()
                                    .label(self.flow_mode.label())
                                    .tooltip(t!("ui.timeline.cycle_flow_lines_direct_all_off"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_flows(cx);
                                    })),
                            )
                        })
                        .when(!gpu_bubbles.report.bubbles.is_empty(), |el| {
                            el.child(
                                Button::new("timeline-toggle-bubbles")
                                    .ghost()
                                    .xsmall()
                                    .label(if self.show_bubbles {
                                        t!("ui.timeline.gaps_checked")
                                    } else {
                                        t!("ui.timeline.gaps")
                                    })
                                    .tooltip(t!("ui.timeline.toggle_gpu_track_gap_highlights"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_bubbles(cx);
                                    })),
                            )
                        })
                        .when(!collapsible_ids.is_empty(), |el| {
                            let ids = collapsible_ids.clone();
                            el.child(
                                Button::new("timeline-toggle-collapse-all")
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Layers)
                                    .tooltip(if any_expanded {
                                        t!("ui.timeline.collapse_all_nested_depths")
                                    } else {
                                        t!("ui.timeline.expand_all_nested_depths")
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_all_tracks(ids.clone(), cx);
                                    })),
                            )
                        })
                        .child(div().h(px(14.)).w(px(1.)).bg(theme.border))
                        .child(
                            Button::new("timeline-zoom-out")
                                .ghost()
                                .compact()
                                .icon(IconName::ZoomOut)
                                .tooltip(t!("ui.timeline.zoom_out_s_ctrl"))
                                .on_click(cx.listener(|this, _, _, cx| this.zoom(1.4, cx))),
                        )
                        .child(
                            Button::new("timeline-zoom-in")
                                .ghost()
                                .compact()
                                .icon(IconName::ZoomIn)
                                .tooltip(t!("ui.timeline.zoom_in_w_ctrl"))
                                .on_click(cx.listener(|this, _, _, cx| this.zoom(0.7, cx))),
                        )
                        .child(
                            Button::new("timeline-zoom-reset")
                                .ghost()
                                .compact()
                                .icon(IconName::Maximize2)
                                .tooltip(t!("ui.timeline.fit_full_range_f_ctrl_0"))
                                .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
                        ),
                )
            })
            // Combined Frame Overview Strip + compact zoom/fit controls
            .when(has_frames, |this| {
                this.child(self.frame_strip(
                    frame_strip::FrameStripParams {
                        theme: &theme,
                        session: &session,
                        frame_stats: &frame_stats,
                        gpu_bubbles: &gpu_bubbles.report,
                        budget_ns,
                        time_unit,
                        label_width,
                        window_label: &window_label,
                        measure_text: measure_text.as_deref(),
                        crosshair_rel_ns: crosshair_ns.map(|ns| ns.saturating_sub(world_start)),
                        collapsible_ids: &collapsible_ids,
                        any_expanded,
                    },
                    cx,
                ))
            })
            // Time ruler aligned with flamegraph canvas
            .child(self.ruler(ruler::RulerParams {
                theme: &theme,
                ticks: &ticks,
                minor_ticks: &minor_ticks,
                frame_markers: &ruler_frame_markers,
                step_ns: step,
                origin,
                lane_width,
                track_count: session.tracks.len(),
                label_width,
                time_unit,
            }))
            // Scrollable, virtualized unified track headers + multi-depth flamegraph canvas
            .child(self.lanes(
                lanes::LanesParams {
                    session: &session,
                    session_gen: self.session_gen,
                    row_layout,
                    row_plan,
                    rows: &cached.rows,
                    total_rows: cached.total_rows,
                    first_row,
                    last_row,
                    ticks: &ticks,
                    view: lanes::LaneView {
                        origin,
                        selection: selection.as_ref(),
                        colors: &colors,
                        search: search.as_deref(),
                        selected_slice: selected_slice.as_ref(),
                        gpu_bubbles: &gpu_bubbles,
                        label_width,
                        time_unit,
                        wheel_zoom,
                    },
                },
                cx,
            ))
            // Collapsible counter curve tracks aligned to the lane axis
            .when(has_counters, |this| {
                this.child(self.counters(
                    counters::CountersParams {
                        theme: &theme,
                        counters: &session.counters,
                        visible_start,
                        visible_end,
                        width_px: data_width,
                        label_width,
                    },
                    cx,
                ))
            })
            // The overview strip has a different scale. Start the guide on
            // the ruler and extend it through the lanes and the counters.
            .when_some(reference_x, |this, x| {
                this.child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top_0()
                        .bottom_0()
                        .w(px(1.))
                        .flex()
                        .flex_col()
                        .when(has_frames, |guide| {
                            guide.child(frame_strip::strip_container(self.compact))
                        })
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .bg(theme.warning.opacity(0.85))
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-3.))
                                        .w(px(7.))
                                        .h(px(4.))
                                        .bg(theme.warning),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("gutter-resize")
                    .absolute()
                    .left(px(label_width - 2.))
                    .top_0()
                    .bottom_0()
                    .w(px(4.))
                    .cursor_col_resize()
                    .hover(|s| s.bg(theme.primary.opacity(0.6)))
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(move |this, e: &gpui_kit::MouseDownEvent, _, cx| {
                            this.gutter_drag = Some(f32::from(e.position.x) - label_width);
                            cx.stop_propagation();
                        }),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{CallStackTable, DeviceInfo, FrameRecord, SourceFormat, StringPool};

    fn make_session(durations_ns: &[u64]) -> TraceSession {
        let mut cursor = 0_u64;
        let frames = durations_ns
            .iter()
            .enumerate()
            .map(|(i, &dur)| {
                let start = cursor;
                cursor += dur;
                FrameRecord {
                    frame_number: i as u64,
                    start_ns: start,
                    end_ns: cursor,
                }
            })
            .collect();
        TraceSession {
            source_format: SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo::default(),
            start_ns: 0,
            end_ns: cursor.max(1),
            frames,
            tracks: Vec::new(),
            counters: Vec::new(),
            flows: Vec::new(),
            strings: StringPool::default(),
            stacks: CallStackTable::default(),
        }
    }

    #[test]
    fn default_focus_range_picks_first_three_when_uniform() {
        let session = make_session(&[100, 100, 100, 100, 100, 100]);
        assert_eq!(default_focus_range(&session), Some((0, 300)));
    }

    #[test]
    fn default_focus_range_centers_on_slowest_frame() {
        let session = make_session(&[10, 10, 10, 10, 50, 10, 10]);
        // Slowest is index 4 (start 40, end 90) → frames 3..=5 (start 30, end 100)
        assert_eq!(default_focus_range(&session), Some((30, 100)));
    }

    #[test]
    fn default_focus_range_none_when_three_or_fewer_frames() {
        let session = make_session(&[10, 20, 30]);
        assert_eq!(default_focus_range(&session), None);
    }
}
