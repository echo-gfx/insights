//! Deterministic trace generation for development, benchmarks, and regression checks.

use insights_model::{
    AnnotationValue, CounterSample, CounterTrack, DeviceInfo, FlowEdge, FlowKind, FrameRecord,
    RawAnnotation, RawSlice, SourceFormat, StringInterner, TraceSession, Track, TrackKind,
};
use thiserror::Error;

const FRAME_DURATION_NS: u64 = 16_666_667;
const TRACK_COUNT: usize = 4;
const PROCESS_TRACK_ID: u32 = TRACK_COUNT as u32;
const PASS_NAMES: [&str; 3] = ["ShadowPass", "GBuffer", "PostProcess"];
const PIPELINE_NAMES: [&str; 3] = ["ShadowMapPSO", "DeferredGBufferPSO", "ToneMapPostPSO"];
const STAGE_NAMES: [&str; 3] = ["Draw", "Resolve", "Dispatch"];

#[derive(Clone, Debug)]
pub struct SyntheticConfig {
    pub seed: u64,
    pub slice_count: usize,
    pub frame_count: usize,
    pub regressed_pass: Option<String>,
    pub degradation_percent: f64,
}

impl Default for SyntheticConfig {
    fn default() -> Self {
        Self {
            seed: 0x4543_484f,
            slice_count: 1_000_000,
            frame_count: 120,
            regressed_pass: None,
            degradation_percent: 0.0,
        }
    }
}

#[derive(Debug, Error)]
pub enum SyntheticError {
    #[error("synthetic trace must contain at least one frame")]
    EmptyFrames,
    #[error("degradation percentage must be finite and non-negative")]
    InvalidDegradation,
    #[error("regressed pass '{0}' is not one of the built-in marker names")]
    UnknownPass(String),
}

/// Builds a deterministic session with genuinely nested CPU/GPU slices.
///
/// Marker summaries are derived directly from these slices by `insights-query`, ensuring
/// timeline geometry and summary statistics are always consistent.
pub fn generate(config: &SyntheticConfig) -> Result<TraceSession, SyntheticError> {
    if config.frame_count == 0 {
        return Err(SyntheticError::EmptyFrames);
    }
    if !config.degradation_percent.is_finite() || config.degradation_percent < 0.0 {
        return Err(SyntheticError::InvalidDegradation);
    }
    if let Some(pass) = &config.regressed_pass
        && !PASS_NAMES.contains(&pass.as_str())
    {
        return Err(SyntheticError::UnknownPass(pass.clone()));
    }

    let end_ns = FRAME_DURATION_NS.saturating_mul(config.frame_count as u64);
    let mut strings = StringInterner::default();
    let track_names = [
        strings.intern("Main Thread"),
        strings.intern("Render Thread"),
        strings.intern("Graphics Queue"),
        strings.intern("Compute Queue"),
    ];
    let process_name_id = strings.intern("EchoEngine");
    let frame_name_id = strings.intern("Frame");
    let pass_ids = PASS_NAMES.map(|name| strings.intern(name));
    let pipeline_ids = PIPELINE_NAMES.map(|name| strings.intern(name));
    let stage_ids = STAGE_NAMES.map(|name| strings.intern(name));
    let category_id = strings.intern("gpu.marker");
    let ann_pipeline_key = strings.intern("pipeline");
    let ann_draw_calls_key = strings.intern("draw_calls");
    let ann_triangles_key = strings.intern("triangles");

    let mut slices_by_track: [Vec<RawSlice>; TRACK_COUNT] =
        std::array::from_fn(|_| Vec::with_capacity(config.slice_count / TRACK_COUNT + 64));
    let mut annotations_by_track: [Vec<(usize, RawAnnotation)>; TRACK_COUNT] =
        std::array::from_fn(|_| Vec::with_capacity(config.frame_count * PASS_NAMES.len() * 3));
    let mut render_pass_raw_indices: Vec<Option<usize>> =
        vec![None; config.frame_count * PASS_NAMES.len()];
    let mut graphics_pass_raw_indices: Vec<Option<usize>> =
        vec![None; config.frame_count * PASS_NAMES.len()];
    let mut random = DeterministicRng::new(config.seed);

    let frames: Vec<FrameRecord> = (0..config.frame_count)
        .map(|frame| FrameRecord {
            frame_number: frame as u64,
            start_ns: frame as u64 * FRAME_DURATION_NS,
            end_ns: (frame as u64 + 1) * FRAME_DURATION_NS,
        })
        .collect();

    // Emit structured nested Frame -> Pass -> Stage hierarchy across frames on every track.
    // Remaining budget up to `config.slice_count` is filled with nested leaf draw calls at depth 2.
    let structured_per_frame_per_track =
        1 + PASS_NAMES.len() + PASS_NAMES.len() * STAGE_NAMES.len();
    let total_structured = structured_per_frame_per_track * config.frame_count * TRACK_COUNT;
    let extra_leaves_total = config.slice_count.saturating_sub(total_structured);
    let extra_leaves_per_pass_slot =
        extra_leaves_total / (config.frame_count * TRACK_COUNT * PASS_NAMES.len()).max(1);

    for track_index in 0..TRACK_COUNT {
        let track_slices = &mut slices_by_track[track_index];
        let track_annotations = &mut annotations_by_track[track_index];
        for (frame_idx, frame) in frames.iter().enumerate() {
            // Depth 0: Frame (GPU queues start slightly after CPU submission so flows lean forward)
            let frame_offset = match track_index {
                0 => 0,
                1 => 50_000,
                2 => 900_000,
                _ => 1_000_000,
            };
            let frame_start = frame.start_ns + frame_offset;
            let frame_dur = FRAME_DURATION_NS.saturating_sub(frame_offset + 350_000);
            track_slices.push(RawSlice {
                start_ns: frame_start,
                dur_ns: frame_dur,
                depth: 0,
                name_id: frame_name_id,
                category_id,
                correlation_key: None,
            });

            // Depth 1: Passes inside Frame
            let mut pass_cursor = frame_start + 50_000;
            for (pass_index, pass_name) in PASS_NAMES.iter().enumerate() {
                let jitter = (frame_idx as u64 * 7_919
                    + pass_index as u64 * 1_009
                    + track_index as u64 * 313)
                    % 100_000;
                let baseline = 450_000 + pass_index as u64 * 180_000 + jitter;
                let pass_dur = if config.regressed_pass.as_deref() == Some(*pass_name) {
                    (baseline as f64 * (1.0 + config.degradation_percent / 100.0)) as u64
                } else {
                    baseline
                };
                let pass_end = pass_cursor
                    .saturating_add(pass_dur)
                    .min(frame_start + frame_dur);
                let actual_pass_dur = pass_end.saturating_sub(pass_cursor);
                if actual_pass_dur == 0 {
                    continue;
                }
                let pass_raw_idx = track_slices.len();
                track_slices.push(RawSlice {
                    start_ns: pass_cursor,
                    dur_ns: actual_pass_dur,
                    depth: 1,
                    name_id: pass_ids[pass_index],
                    category_id,
                    correlation_key: None,
                });

                let slot = frame_idx * PASS_NAMES.len() + pass_index;
                if track_index == 1 {
                    render_pass_raw_indices[slot] = Some(pass_raw_idx);
                } else if track_index == 2 {
                    graphics_pass_raw_indices[slot] = Some(pass_raw_idx);
                }

                let draw_calls = 48 + (pass_index as u64 + 1) * 32 + (frame_idx as u64 % 17);
                let triangles = draw_calls * (1_200 + pass_index as u64 * 650);
                track_annotations.push((
                    pass_raw_idx,
                    RawAnnotation {
                        key_id: ann_pipeline_key,
                        value: AnnotationValue::String(pipeline_ids[pass_index]),
                    },
                ));
                track_annotations.push((
                    pass_raw_idx,
                    RawAnnotation {
                        key_id: ann_draw_calls_key,
                        value: AnnotationValue::Uint(draw_calls),
                    },
                ));
                track_annotations.push((
                    pass_raw_idx,
                    RawAnnotation {
                        key_id: ann_triangles_key,
                        value: AnnotationValue::Uint(triangles),
                    },
                ));

                // Depth 2: Nested Stages inside Pass (plus optional leaf draw calls for scale tests)
                let stage_count = STAGE_NAMES.len() + extra_leaves_per_pass_slot;
                let slot_ns = (actual_pass_dur / stage_count.max(1) as u64).max(1);
                let mut stage_cursor = pass_cursor;
                for stage_slot in 0..stage_count {
                    if stage_cursor >= pass_end {
                        break;
                    }
                    let stage_name_id = stage_ids[stage_slot % STAGE_NAMES.len()];
                    let max_dur = (pass_end - stage_cursor).min(slot_ns);
                    let raw_dur = if stage_slot < STAGE_NAMES.len() {
                        (max_dur * 3 / 4).max(1)
                    } else {
                        ((random.next_u64() % max_dur.max(1)) / 2).max(1)
                    };
                    let dur_ns = raw_dur.min(pass_end - stage_cursor);
                    track_slices.push(RawSlice {
                        start_ns: stage_cursor,
                        dur_ns,
                        depth: 2,
                        name_id: stage_name_id,
                        category_id,
                        correlation_key: None,
                    });
                    stage_cursor = stage_cursor.saturating_add(slot_ns);
                }

                // Realistic inter-pass gaps on GPU queues so bubble detection surfaces real idle stalls.
                let inter_pass_gap_ns = match (track_index, pass_index) {
                    (2, 0) => 220_000,
                    (2, 1) => 680_000,
                    (3, _) => 320_000,
                    _ => 40_000,
                };
                pass_cursor = pass_end.saturating_add(inter_pass_gap_ns);
            }
        }
    }

    let kinds = [
        TrackKind::Thread { tid: 1001 },
        TrackKind::Thread { tid: 1002 },
        TrackKind::GpuQueue {
            queue_name: "Graphics".to_owned(),
        },
        TrackKind::GpuQueue {
            queue_name: "Compute".to_owned(),
        },
    ];
    let mut tracks = Vec::with_capacity(TRACK_COUNT + 1);
    let mut placements_by_track = Vec::with_capacity(TRACK_COUNT);
    for (index, (slices, annotations)) in slices_by_track
        .into_iter()
        .zip(annotations_by_track)
        .enumerate()
    {
        let parent_id = (index < 2).then_some(PROCESS_TRACK_ID);
        let (track, placements) = Track::from_raw_slices_detailed(
            index as u32,
            track_names[index],
            kinds[index].clone(),
            parent_id,
            slices,
            annotations,
        );
        tracks.push(track);
        placements_by_track.push(placements);
    }
    tracks.push(Track::from_raw_slices(
        PROCESS_TRACK_ID,
        process_name_id,
        TrackKind::Process { pid: 4242 },
        None,
        Vec::new(),
    ));

    let mut flows = Vec::with_capacity(config.frame_count * PASS_NAMES.len());
    for (slot, (src_raw, dst_raw)) in render_pass_raw_indices
        .into_iter()
        .zip(graphics_pass_raw_indices)
        .enumerate()
    {
        if let (Some(src_raw), Some(dst_raw)) = (src_raw, dst_raw)
            && let (Some((src_depth, src_slice_index)), Some((dst_depth, dst_slice_index))) = (
                placements_by_track[1][src_raw],
                placements_by_track[2][dst_raw],
            )
            && let (Some(src_slice), Some(dst_slice)) = (
                tracks[1].slice(src_depth, src_slice_index as usize),
                tracks[2].slice(dst_depth, dst_slice_index as usize),
            )
        {
            flows.push(FlowEdge {
                flow_id: (slot as u64) + 1,
                kind: FlowKind::CpuToGpu,
                src_track_id: 1,
                src_depth,
                src_slice_index,
                src_ts_ns: src_slice.end_ns(),
                dst_track_id: 2,
                dst_depth,
                dst_slice_index,
                dst_ts_ns: dst_slice.start_ns,
            });
        }
    }

    let counters = vec![CounterTrack {
        name: "GPU Utilization".to_owned(),
        unit: Some("ratio".to_owned()),
        samples: frames
            .iter()
            .enumerate()
            .map(|(index, frame)| CounterSample {
                timestamp_ns: frame.start_ns,
                value: 0.55 + ((index * 37 % 40) as f64 / 100.0),
            })
            .collect(),
    }];

    Ok(TraceSession {
        source_format: SourceFormat::Synthetic,
        metadata: Default::default(),
        checkpoints: Vec::new(),
        resources: Vec::new(),
        warnings: Vec::new(),
        device: DeviceInfo {
            name: Some("Synthetic GPU".to_owned()),
            vendor: Some("Echo Insights".to_owned()),
            backend: Some("Vulkan".to_owned()),
        },
        start_ns: 0,
        end_ns,
        strings,
        frames,
        tracks,
        counters,
        flows,
        correlation_anchors: Vec::new(),
    })
}

struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_is_deterministic_and_produces_nested_regressed_slices() {
        let config = SyntheticConfig {
            seed: 4,
            slice_count: 3_000,
            frame_count: 8,
            ..SyntheticConfig::default()
        };
        let base = generate(&config).unwrap();
        let same = generate(&config).unwrap();
        assert_eq!(
            base.tracks[0].lanes[1].slices[0],
            same.tracks[0].lanes[1].slices[0]
        );
        assert_eq!(base.tracks[0].depth_count(), 3);

        let regressed = generate(&SyntheticConfig {
            regressed_pass: Some("GBuffer".to_owned()),
            degradation_percent: 20.0,
            ..config
        })
        .unwrap();
        let base_gbuffer = base.tracks[0].lanes[1].slices[1].dur_ns;
        let regressed_gbuffer = regressed.tracks[0].lanes[1].slices[1].dur_ns;
        assert!(regressed_gbuffer > base_gbuffer);
        assert_eq!(base.tracks[0].parent_id, Some(PROCESS_TRACK_ID));
        assert_eq!(base.tracks[1].parent_id, Some(PROCESS_TRACK_ID));
        assert!(matches!(
            base.tracks[PROCESS_TRACK_ID as usize].kind,
            TrackKind::Process { pid: 4242 }
        ));
        assert_eq!(base.flows.len(), 8 * PASS_NAMES.len());
        assert_eq!(base.tracks[2].annotations_for(1, 0).len(), 3);
    }
}
