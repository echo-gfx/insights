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
    let visible = session.flows.iter().filter(|edge| {
        let lo = edge.src_ts_ns.min(edge.dst_ts_ns);
        let hi = edge.src_ts_ns.max(edge.dst_ts_ns);
        hi >= t_start && lo <= t_end
    });

    // Keep the original order for small windows. For large windows only
    // count the extra edges, so temporary storage stays bounded by limit.
    let mut out = Vec::new();
    let (mut total, mut gpu) = (0, 0);
    for edge in visible.clone() {
        if total < limit {
            out.push(*edge);
        }
        total += 1;
        gpu += usize::from(edge.kind == FlowKind::CpuToGpu);
    }
    if total <= limit {
        return out;
    }

    // Keep every CPU-to-GPU edge that fits and stride across the other group.
    // When those edges alone fill the budget, stride across them instead.
    out.clear();
    let sample_gpu = gpu >= limit;
    let (count, take) = if sample_gpu {
        (gpu, limit)
    } else {
        (total - gpu, limit - gpu)
    };
    let step = count as f64 / take as f64;
    let mut picks = (0..take).map(|i| (i as f64 * step) as usize).peekable();
    let mut index = 0;
    for edge in visible {
        let is_gpu = edge.kind == FlowKind::CpuToGpu;
        if is_gpu == sample_gpu {
            if picks.next_if_eq(&index).is_some() {
                out.push(*edge);
            }
            index += 1;
        } else if is_gpu {
            out.push(*edge);
        }
        if out.len() == limit {
            break;
        }
    }
    if !sample_gpu {
        out.sort_unstable_by_key(|e| (e.src_ts_ns, e.dst_ts_ns, e.flow_id));
    }
    out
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
