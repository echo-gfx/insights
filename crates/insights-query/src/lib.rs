//! Viewport LoD queries, derived marker summaries, session regression diffs, and counter LoD.

pub mod analysis;
mod bottom_up;
mod bubbles;
mod call_graph;
mod call_tree;
pub mod comparison;
mod counter;
mod diff;
mod flows;
mod histogram;
mod lod;
mod markers;
mod sampling;
mod search;
mod session_analysis;
#[cfg(test)]
mod tests;
pub mod window;

pub use bottom_up::{
    BottomUpCaller, BottomUpEntry, BottomUpIndex, summarize_bottom_up,
    summarize_bottom_up_from_graph,
};
pub use bubbles::{GpuBubble, GpuBubbleReport, detect_gpu_bubbles};
pub(crate) use bubbles::{gpu_coverage, is_frame_container_name};
pub use call_graph::{CallGraph, CallNode, CallNodeId, ExactQuantiles};
pub use call_tree::{CallTreeRow, summarize_call_tree, summarize_call_tree_from_graph};
pub use counter::{CounterBucket, CounterLodResult, query_counter_lod};
#[cfg(test)]
pub(crate) use diff::build_diff;
pub use diff::{MarkerDiff, diff_sessions, diff_summaries};
pub use flows::{flows_for_slice, query_visible_flows};
pub use histogram::DurationHistogram;
pub use lod::{
    DrawPrimitive, TILE_WIDTH_PX, TileKey, query_lane_lod, query_lane_tile_lod, query_lod,
    query_sample_lane_lod, query_sample_lane_tile_lod, tile_level_for_ns_per_px, tile_span_ns,
    visible_tile_range,
};
pub use markers::{
    MarkerStatistics, MarkerSummary, percentile, summarize_markers, summarize_markers_in_range,
};
pub use sampling::{
    SampleFrameSummary, SampleHotspot, SampleProfile, summarize_sample_profile,
    summarize_sample_profile_in_range,
};
pub use search::{SearchMatch, SearchResult, search_session};
pub use session_analysis::SessionAnalysis;
