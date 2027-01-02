//! Causal flow edges connecting slices across threads and queues.

use serde::{Deserialize, Serialize};

use crate::TrackId;

/// Category of a causal flow edge connecting two slices.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowKind {
    CpuToGpu,
    CrossTrack,
}

/// Sparse causal flow edge linking a source slice to a destination slice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FlowEdge {
    pub flow_id: u64,
    pub kind: FlowKind,
    pub src_track_id: TrackId,
    pub src_depth: u16,
    pub src_slice_index: u32,
    pub src_ts_ns: u64,
    pub dst_track_id: TrackId,
    pub dst_depth: u16,
    pub dst_slice_index: u32,
    pub dst_ts_ns: u64,
}
