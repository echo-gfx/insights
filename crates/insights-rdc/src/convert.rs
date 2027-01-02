//! Convert extracted RenderDoc replay data into a factual [`TraceSession`].

use std::collections::{BTreeMap, HashMap, HashSet};

use insights_model::{
    AnnotationValue, CallStackTable, CaptureMetadata, CounterSample, CounterTrack, DepthLane,
    DeviceInfo, FrameRecord, RawAnnotation, SliceAnnotation, SliceCorrelation, SourceFormat,
    StringPool, TimedTrack, TraceSession, Track, TrackKind, TrackPayload,
};

use crate::header::RdcMetadata;
use crate::replay::{ReplayAction, ReplayCapture};

pub const SEQUENTIAL_TIMING_WARNING: &str = "RenderDoc replay durations are laid out sequentially by event ID and do not reflect hardware queue overlap.";
pub const NO_TIMING_WARNING: &str = "RenderDoc replay succeeded without GPU timing support on this driver; durations are 0 ns (action hierarchy, counts, counters, and EID lookup remain available).";

/// Convert a [`ReplayCapture`] into an honest [`TraceSession`].
pub fn to_trace_session(capture: &ReplayCapture, _header: &RdcMetadata) -> TraceSession {
    let mut strings = StringPool::default();
    let mut lanes: Vec<DepthLane> = Vec::new();
    let mut correlations: Vec<SliceCorrelation> = Vec::with_capacity(capture.actions.len());
    let mut annotations: Vec<SliceAnnotation> = Vec::with_capacity(capture.actions.len() * 3);

    // Map event ID -> index in capture.actions (first occurrence wins).
    let mut by_eid: HashMap<u32, usize> = HashMap::with_capacity(capture.actions.len());
    for (idx, action) in capture.actions.iter().enumerate() {
        by_eid.entry(action.event).or_insert(idx);
    }

    // Build parent -> ordered children adjacency list; orphaned parents become roots.
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut roots = Vec::new();
    for (idx, action) in capture.actions.iter().enumerate() {
        if let Some(parent_eid) = action.parent
            && parent_eid != action.event
            && by_eid.contains_key(&parent_eid)
        {
            children.entry(parent_eid).or_default().push(idx);
        } else {
            roots.push(idx);
        }
    }

    let mut counter_samples: BTreeMap<String, Vec<CounterSample>> = BTreeMap::new();
    for def in &capture.counters {
        counter_samples.entry(def.name.clone()).or_default();
    }

    enum WalkStep {
        Enter {
            idx: usize,
            depth: u16,
            parent: Option<usize>,
        },
        Exit {
            idx: usize,
            depth_usize: usize,
            slice_slot: usize,
            start_ns: u64,
        },
    }

    let mut cursor_ns: u64 = 0;
    let mut visited = HashSet::with_capacity(capture.actions.len());
    let mut stack: Vec<WalkStep> = Vec::with_capacity(capture.actions.len());

    let mut run_dfs = |start_idx: usize| {
        stack.push(WalkStep::Enter {
            idx: start_idx,
            depth: 0,
            parent: None,
        });
        while let Some(step) = stack.pop() {
            match step {
                WalkStep::Enter { idx, depth, parent } => {
                    if !visited.insert(idx) {
                        continue;
                    }
                    let action = &capture.actions[idx];
                    let start_ns = cursor_ns;

                    let depth_usize = depth as usize;
                    if depth_usize >= lanes.len() {
                        lanes.resize_with(depth_usize + 1, DepthLane::default);
                    }
                    let lane = &mut lanes[depth_usize];
                    let slice_slot = lane.len();
                    // Untimed siblings share the same timestamp, so containment is ambiguous.
                    if let Some(parent) = parent {
                        lane.parent_indices.push(parent);
                    }

                    let name_id = strings.intern(&action.name);
                    let category = if action.category.is_empty() {
                        "Action"
                    } else {
                        action.category.as_str()
                    };
                    let category_id = strings.intern(category);

                    // Push directly onto the exact tree depth lane so 0 ns siblings never spill
                    // under a following positive-duration sibling.
                    lane.push_raw(start_ns, start_ns, name_id, category_id);
                    if let Ok(slice_index) = u32::try_from(slice_slot) {
                        correlations.push(SliceCorrelation {
                            depth,
                            slice_index,
                            key: u64::from(action.event),
                        });
                        for ann in build_annotations(action, &mut strings) {
                            annotations.push(SliceAnnotation {
                                depth,
                                slice_index,
                                key_id: ann.key_id,
                                value: ann.value,
                            });
                        }
                    }

                    stack.push(WalkStep::Exit {
                        idx,
                        depth_usize,
                        slice_slot,
                        start_ns,
                    });

                    if let Some(child_indices) = children.get(&action.event) {
                        let next_depth = depth.saturating_add(1);
                        for &child_idx in child_indices.iter().rev() {
                            stack.push(WalkStep::Enter {
                                idx: child_idx,
                                depth: next_depth,
                                parent: Some(slice_slot),
                            });
                        }
                    }
                }
                WalkStep::Exit {
                    idx,
                    depth_usize,
                    slice_slot,
                    start_ns,
                } => {
                    let action = &capture.actions[idx];
                    let own_gpu_ns = if capture.timing_available {
                        action.gpu_ns.unwrap_or(0)
                    } else {
                        0
                    };
                    let children_span = cursor_ns.saturating_sub(start_ns);
                    let dur_ns = children_span.max(own_gpu_ns);
                    let end_ns = start_ns.saturating_add(dur_ns);
                    lanes[depth_usize].set_end_ns(slice_slot, end_ns);
                    cursor_ns = end_ns;

                    for (cname, &val) in &action.counters {
                        if val.is_finite() {
                            counter_samples
                                .entry(cname.clone())
                                .or_default()
                                .push(CounterSample {
                                    timestamp_ns: start_ns,
                                    value: val,
                                });
                        }
                    }
                }
            }
        }
    };

    for root_idx in roots {
        run_dfs(root_idx);
    }

    // Visit any cyclic or disconnected nodes defensively so no action is dropped.
    for idx in 0..capture.actions.len() {
        run_dfs(idx);
    }

    correlations.sort_unstable_by_key(|entry| (entry.depth, entry.slice_index));
    annotations.sort_by_key(|entry| (entry.depth, entry.slice_index));

    let queue_name = match capture.api.as_deref() {
        Some(api) if !api.is_empty() => format!("GPU ({api})"),
        _ => "GPU".to_owned(),
    };
    let track_name_id = strings.intern(&queue_name);
    let mut track = Track {
        id: 0,
        name_id: track_name_id,
        kind: TrackKind::GpuQueue { queue_name },
        parent_id: None,
        payload: TrackPayload::Timed(TimedTrack {
            lanes,
            correlations,
            annotations,
        }),
    };
    track.rebuild_indexes();

    let unit_map: HashMap<&str, Option<&str>> = capture
        .counters
        .iter()
        .map(|d| (d.name.as_str(), d.unit.as_deref()))
        .collect();
    let counters: Vec<CounterTrack> = counter_samples
        .into_iter()
        .filter(|(_, samples)| !samples.is_empty())
        .map(|(name, samples)| {
            let unit = unit_map
                .get(name.as_str())
                .and_then(|u| *u)
                .map(str::to_owned);
            CounterTrack::new(name, unit, samples)
        })
        .filter(|track| !track.is_empty())
        .collect();

    let total_ns = cursor_ns;
    let frames = if capture.timing_available && total_ns > 0 {
        vec![FrameRecord {
            frame_number: 1,
            start_ns: 0,
            end_ns: total_ns,
        }]
    } else {
        Vec::new()
    };

    let mut warnings = Vec::new();
    if capture.timing_available {
        warnings.push(SEQUENTIAL_TIMING_WARNING.to_owned());
    } else {
        warnings.push(NO_TIMING_WARNING.to_owned());
    }

    let metadata = CaptureMetadata {
        backend: capture.api.clone(),
        gpu: capture.gpu.clone(),
        driver: capture.driver.clone(),
        resolution: capture.resolution.clone(),
        capture_mode: Some("renderdoc_replay".to_owned()),
        frame_source: capture
            .timing_available
            .then(|| "renderdoc_replay_gpu_duration".to_owned()),
        ..CaptureMetadata::default()
    };

    let device = DeviceInfo {
        name: capture.gpu.clone(),
        vendor: None,
        backend: capture.api.clone(),
    };

    TraceSession {
        source_format: SourceFormat::RenderDoc,
        metadata,
        checkpoints: Vec::new(),
        resources: Vec::new(),
        warnings,
        device,
        start_ns: 0,
        end_ns: total_ns,
        strings,
        stacks: CallStackTable::default(),
        frames,
        tracks: vec![track],
        counters,
        flows: Vec::new(),
    }
}

fn build_annotations(action: &ReplayAction, strings: &mut StringPool) -> Vec<RawAnnotation> {
    let mut anns = Vec::new();
    anns.push(RawAnnotation {
        key_id: strings.intern("rdc.event_id"),
        value: AnnotationValue::Uint(u64::from(action.event)),
    });
    if !action.flags.is_empty() {
        let val_id = strings.intern(&action.flags);
        anns.push(RawAnnotation {
            key_id: strings.intern("action.flags"),
            value: AnnotationValue::String(val_id),
        });
    }
    if action.draw_index_count > 0 {
        anns.push(RawAnnotation {
            key_id: strings.intern("draw.indices"),
            value: AnnotationValue::Uint(u64::from(action.draw_index_count)),
        });
    }
    if action.instances > 0 {
        anns.push(RawAnnotation {
            key_id: strings.intern("draw.instances"),
            value: AnnotationValue::Uint(u64::from(action.instances)),
        });
    }
    if let Some([x, y, z]) = action.dispatch
        && (x > 0 || y > 0 || z > 0)
    {
        let dim = format!("{x}x{y}x{z}");
        let val_id = strings.intern(&dim);
        anns.push(RawAnnotation {
            key_id: strings.intern("dispatch.dim"),
            value: AnnotationValue::String(val_id),
        });
    }
    for (name, &val) in &action.counters {
        if val.is_finite() {
            let key_id = strings.intern(format!("counter.{name}"));
            let value = if val >= 0.0 && val.fract() == 0.0 && val <= u64::MAX as f64 {
                AnnotationValue::Uint(val as u64)
            } else {
                AnnotationValue::Double(val)
            };
            anns.push(RawAnnotation { key_id, value });
        }
    }
    anns
}
