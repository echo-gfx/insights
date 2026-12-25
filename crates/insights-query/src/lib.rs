//! Viewport LoD queries, derived marker summaries, session regression diffs, and counter LoD.

pub mod analysis;
mod bottom_up;
mod bubbles;
pub mod comparison;
mod counter;
mod diff;
mod flows;
mod lod;
mod markers;
#[cfg(test)]
mod tests;

pub use bottom_up::{BottomUpCaller, BottomUpEntry, summarize_bottom_up};
pub use bubbles::{GpuBubble, GpuBubbleReport, detect_gpu_bubbles, gpu_pass_lane_depth};
pub(crate) use bubbles::{gpu_coverage, is_frame_container_name};
pub use counter::{CounterBucket, CounterLodResult, query_counter_lod};
#[cfg(test)]
pub(crate) use diff::build_diff;
pub use diff::{MarkerDiff, diff_sessions, diff_summaries};
pub use flows::{flows_for_slice, query_visible_flows};
pub use lod::{DrawPrimitive, query_lane_lod, query_lod};
pub use markers::{
    MarkerStatistics, MarkerSummary, percentile, summarize_markers, summarize_markers_in_range,
};
