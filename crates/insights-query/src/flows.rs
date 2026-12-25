use insights_model::{FlowEdge, FlowKind, TraceSession, TrackId};

/// Returns causal flow edges intersecting `[t_start, t_end]`, capped to `limit` edges.
pub fn query_visible_flows(
    session: &TraceSession,
    t_start: u64,
    t_end: u64,
    limit: usize,
) -> Vec<FlowEdge> {
    if t_start >= t_end || limit == 0 || session.flows.is_empty() {
        return Vec::new();
    }
    let visible: Vec<FlowEdge> = session
        .flows
        .iter()
        .copied()
        .filter(|edge| {
            let lo = edge.src_ts_ns.min(edge.dst_ts_ns);
            let hi = edge.src_ts_ns.max(edge.dst_ts_ns);
            hi >= t_start && lo <= t_end
        })
        .collect();

    if visible.len() <= limit {
        return visible;
    }

    // Prioritize CpuToGpu edges, then stride evenly across the viewport to keep 60fps.
    let cpu_to_gpu: Vec<FlowEdge> = visible
        .iter()
        .copied()
        .filter(|e| e.kind == FlowKind::CpuToGpu)
        .collect();
    let source = if cpu_to_gpu.len() >= limit {
        cpu_to_gpu
    } else {
        visible
    };
    let step = (source.len() as f64 / limit as f64).max(1.0);
    (0..limit)
        .map(|i| source[((i as f64 * step) as usize).min(source.len() - 1)])
        .collect()
}

/// Returns all causal flow edges entering or leaving a specific slice.
pub fn flows_for_slice(
    session: &TraceSession,
    track_id: TrackId,
    depth: u16,
    slice_index: usize,
) -> Vec<FlowEdge> {
    let Ok(idx) = u32::try_from(slice_index) else {
        return Vec::new();
    };
    session
        .flows
        .iter()
        .copied()
        .filter(|edge| {
            (edge.src_track_id == track_id
                && edge.src_depth == depth
                && edge.src_slice_index == idx)
                || (edge.dst_track_id == track_id
                    && edge.dst_depth == depth
                    && edge.dst_slice_index == idx)
        })
        .collect()
}
