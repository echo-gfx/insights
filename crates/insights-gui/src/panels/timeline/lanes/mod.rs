//! Flamegraph lane rows: unified virtualized track gutter with CPU/GPU badges,
//! semantic LoD aggregates with active busy duration, O(log N) binary-search
//! hit testing, floating hover tooltip, and interactive canvas.

mod hit_test;
mod interactions;
mod label_cache;
mod labels;
mod paint;
mod plan;

pub(in crate::panels::timeline) use label_cache::LabelShapeCache;
pub(in crate::panels::timeline) use paint::{CachedLaneScene, SceneCacheKey};

use std::rc::Rc;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{Context, Hsla, IntoElement, TestSupportExt, div, prelude::*, px};
use insights_model::{TraceSession, TrackId};
use insights_query::{DrawPrimitive, comparison::Instance};
use rustc_hash::FxHashMap;

use crate::palette::Swatch;
use crate::theme::TimeUnit;
use crate::workspace::{GpuGaps, MarkerKey, SearchMatches, SelectedSlice};

use super::{FlowMode, TimelinePanel};

/// Compact flamegraph row pitch: 18px bar + 4px vertical breathing room.
pub(super) const ROW_PITCH: f32 = 22.0;
/// Slice bar height inside a row.
pub(super) const BAR_HEIGHT: f32 = 18.0;
/// Minimum bar pixel width required to paint an in-bar text label.
pub(super) const MIN_LABEL_PX: f32 = 42.0;
/// Extra rows rendered above and below the scroll viewport for smooth scrolling.
pub(super) const OVERSCAN_ROWS: usize = 4;

/// Logical row entry in the unified virtualized timeline layout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::panels::timeline) enum RowPlan {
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

pub(in crate::panels::timeline) enum LaneRowKind {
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
pub(in crate::panels::timeline) struct LaneRow {
    pub(super) row_index: usize,
    pub(super) track_id: TrackId,
    pub(super) track_name: String,
    pub(super) kind: LaneRowKind,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::panels) enum DragMode {
    Pan {
        anchor_x: f32,
        initial_vis_start: i128,
        moved: bool,
    },
    Measure {
        anchor_ns: i128,
    },
}

/// Cached row layout pairing ordered visual rows with an O(1) `(track_id, depth) -> row` map.
pub(in crate::panels::timeline) struct RowLayout {
    pub(in crate::panels::timeline) rows: Vec<RowPlan>,
    pub(super) row_by_lane: FxHashMap<(TrackId, u16), usize>,
}

impl RowLayout {
    pub(in crate::panels::timeline) fn from_rows(rows: Vec<RowPlan>) -> Self {
        let mut row_by_lane = FxHashMap::with_capacity_and_hasher(rows.len(), Default::default());
        for (idx, entry) in rows.iter().enumerate() {
            if let RowPlan::Lane {
                track_id, depth, ..
            } = *entry
            {
                row_by_lane.insert((track_id, depth), idx);
            }
        }
        Self { rows, row_by_lane }
    }
}

/// Parameters for computing the visible window of LoD lane rows.
pub(in crate::panels::timeline) struct LaneWindowQuery<'a> {
    pub session: &'a TraceSession,
    pub session_gen: u64,
    pub row_plan: &'a [RowPlan],
    pub start: u64,
    pub end: u64,
    pub width_px: u32,
    pub first_row: usize,
    pub last_row: usize,
}

/// View inputs shared by the lane canvas, bundled to keep signatures short.
pub(in crate::panels::timeline) struct LaneView<'a> {
    pub origin: i128,
    pub selection: Option<&'a MarkerKey>,
    pub colors: &'a [u8],
    pub search: Option<&'a SearchMatches>,
    pub selected_slice: Option<&'a SelectedSlice>,
    pub gpu_bubbles: &'a GpuGaps,
    pub label_width: f32,
    pub time_unit: TimeUnit,
    pub wheel_zoom: bool,
}

/// Bundled parameters for rendering the full virtualized lane view.
pub(in crate::panels::timeline) struct LanesParams<'a> {
    pub session: &'a TraceSession,
    pub session_gen: u64,
    pub row_layout: &'a RowLayout,
    pub row_plan: &'a [RowPlan],
    pub rows: &'a [LaneRow],
    pub total_rows: usize,
    pub first_row: usize,
    pub last_row: usize,
    pub ticks: &'a [(i128, f32)],
    pub view: LaneView<'a>,
}

/// A single slice/aggregate bar queued for the paint pass.
pub(super) struct PaintBar {
    pub point: bool,
    pub x_start: f32,
    pub x_end: f32,
    pub swatch: Swatch,
    pub selected: bool,
    pub exact: bool,
    pub height: f32,
    pub search_hit: bool,
    pub label: Option<BarLabel>,
}

pub(super) struct BarLabel {
    pub text: String,
    /// Byte boundary before the optional duration or aggregate count.
    pub name_len: usize,
}

/// A GPU track gap highlight queued for the paint pass.
pub(super) struct PaintBubble {
    pub row_index: usize,
    pub x_start: f32,
    pub x_end: f32,
    pub label: Option<String>,
}

/// A stepped flow connector queued for the paint pass.
pub(super) struct PaintFlow {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub color: Hsla,
    pub thickness: f32,
    pub highlighted: bool,
}

pub(super) enum HitTarget {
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

pub(in crate::panels::timeline) struct FlowCache {
    pub(super) key: (u64, u64, FlowMode, Option<(TrackId, u16, usize)>),
    pub(super) edges: Vec<insights_model::FlowEdge>,
}

impl TimelinePanel {
    /// Scrollable virtualized unified track-label column + interactive flamegraph canvas.
    pub(in crate::panels::timeline) fn lanes(
        &self,
        params: LanesParams<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let content_height = px((ROW_PITCH * params.total_rows as f32 + 16.0).max(200.0));
        let top_spacer_h = px(params.first_row as f32 * ROW_PITCH);
        let bottom_spacer_h =
            px(params.total_rows.saturating_sub(params.last_row) as f32 * ROW_PITCH + 16.0);

        let (scene, overlay) = self.build_scene_and_overlay(&params, &theme);
        let tooltip_el = self.hover_tooltip(
            &theme,
            content_height,
            params.view.time_unit,
            params.view.origin,
        );
        let label_cache = Rc::clone(&self.label_cache);
        let lane_area = self.lane_area(
            content_height,
            params.view.wheel_zoom,
            scene,
            overlay,
            label_cache,
            tooltip_el,
            cx,
        );
        let label_column = self.track_label_column(
            &params,
            &theme,
            content_height,
            top_spacer_h,
            bottom_spacer_h,
            cx,
        );

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("timeline-scroll")
                    .test_support()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.track_scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .child(div().w_full().flex().child(label_column).child(lane_area)),
            )
            .child(Scrollbar::vertical(&self.track_scroll))
    }
}
