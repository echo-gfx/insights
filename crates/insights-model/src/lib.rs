//! Shared, format-independent trace data structures.

mod counter;
mod flow;
mod lane;
mod lod;
mod metadata;
mod session;
mod stack;
mod string_pool;
mod time;
mod track;

pub type StringId = u32;
pub type TrackId = u32;
pub type StackId = u32;

/// Maximum combined uncertainty accepted for automatic clock correlation.
/// Shared by cross-file event bindings and same-run timeline alignment.
pub const MAX_CLOCK_ERROR_NS: u64 = 1_000_000;

pub use counter::{CounterSample, CounterTrack};
pub use flow::{FlowEdge, FlowKind};
pub use lane::{DepthLane, RawSlice, Slice};
pub use lod::{LodBlock, LodPyramid};
pub use metadata::{CaptureMetadata, DeviceInfo, ResourceEvent, SourceFormat};
pub use session::TraceSession;
pub use stack::{CallStackTable, NO_PARENT};
pub use string_pool::{StringMatchSet, StringPool};
pub use time::{Checkpoint, FrameRecord, TimeAlignment, TimeMapping};
pub use track::{
    AnnotationValue, RawAnnotation, RawSample, SampleKind, SampleLane, SliceAnnotation,
    SliceCorrelation, TimedTrack, Track, TrackDomain, TrackKind, TrackPayload,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_clock_alignment_needs_a_shared_calibrated_run() {
        let mut a = TraceSession::empty();
        a.start_ns = 100;
        a.metadata.run_id = Some("capture".into());
        a.metadata.clock_id = Some("monotonic".into());
        a.metadata.clock_origin_ns = Some(10_000);
        a.metadata.clock_error_ns = Some(5);
        let mut b = a.clone();
        b.metadata.clock_origin_ns = Some(9_900);
        b.metadata.clock_error_ns = Some(8);
        let (mapping, error) = TimeMapping::calibrated(&a, &b).unwrap();
        assert_eq!(mapping.to_axis(0), -200);
        assert_eq!(mapping.to_axis(200), 0);
        assert_eq!(error, 13);
        b.metadata.clock_error_ns = Some(MAX_CLOCK_ERROR_NS);
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.clock_error_ns = Some(MAX_CLOCK_ERROR_NS - 5);
        assert!(TimeMapping::calibrated(&a, &b).is_some());
        b.metadata.clock_error_ns = None;
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.clock_error_ns = Some(8);
        b.metadata.run_id = Some("different".into());
        assert!(TimeMapping::calibrated(&a, &b).is_none());
        b.metadata.run_id = a.metadata.run_id.clone();
        b.metadata.clock_id = None;
        assert!(TimeMapping::calibrated(&a, &b).is_none());
    }

    #[test]
    fn string_pool_round_trips_and_matches_bitset() {
        let mut pool = StringPool::default();
        let a = pool.intern("ShadowPass");
        let b = pool.intern("GBuffer");
        let c = pool.intern("ShadowResolve");
        assert_eq!(pool.intern("ShadowPass"), a);
        assert_eq!(pool.len(), 3);
        let set = pool.matching_set("shadow");
        assert_eq!(set.count(), 2);
        assert!(set.contains(a));
        assert!(!set.contains(b));
        assert!(set.contains(c));
        assert_eq!(pool.matching_ids("gbuffer"), vec![b]);
        assert!(pool.matching_ids("").is_empty());

        let json = serde_json::to_string(&pool).unwrap();
        let decoded: StringPool = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.get(a), Some("ShadowPass"));
        assert_eq!(decoded.get(b), Some("GBuffer"));
        assert_eq!(decoded.get(c), Some("ShadowResolve"));
        assert_eq!(decoded.len(), 3);
    }

    #[test]
    fn call_stack_table_deduplicates_matches_and_remaps() {
        let mut pool = StringPool::default();
        let main = pool.intern("Main.run");
        let render = pool.intern("Render.draw");
        let leaf = pool.intern("Shader.compile");
        let mut stacks = CallStackTable::default();
        let s1 = stacks.intern_stack([main, render, leaf]).unwrap();
        let s2 = stacks.intern_stack([main, render, leaf]).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(stacks.len(), 3);
        assert_eq!(
            stacks.leaf_to_root(s1).collect::<Vec<_>>(),
            vec![leaf, render, main]
        );
        let mut out = Vec::new();
        stacks.root_to_leaf(s1, &mut out);
        assert_eq!(out, vec![main, render, leaf]);

        let matched_render = stacks.matching_stacks(&pool.matching_set("render"));
        assert!(!matched_render[0]); // Main.run
        assert!(matched_render[1]); // Main.run -> Render.draw
        assert!(matched_render[2]); // Main.run -> Render.draw -> Shader.compile

        let json = serde_json::to_string(&stacks).unwrap();
        let decoded: CallStackTable = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded.frame_name(s1), Some(leaf));
    }

    #[test]
    fn incremental_lod_matches_full_rebuild_across_odd_and_even_appends() {
        let mut full = DepthLane::default();
        let mut inc = DepthLane::default();
        for batch in 0..7_u64 {
            let mut chunk = DepthLane::default();
            let count = (batch as usize % 3) + 1;
            for i in 0..count {
                let start = (batch * 10 + i as u64) * 100;
                let dur = ((batch + i as u64) % 5 + 1) * 17;
                let name = if (batch + i as u64).is_multiple_of(2) {
                    1
                } else {
                    2
                };
                chunk.push_raw(start, start + dur, name, 0);
                full.push_raw(start, start + dur, name, 0);
            }
            chunk.rebuild_lod();
            inc.extend_shifted(&chunk, &[0, 1, 2], 0, 0);
            full.rebuild_lod();
            assert_eq!(inc.max_lod_level(), full.max_lod_level());
            for level in 1..=full.max_lod_level() {
                let mut idx = 0;
                while let Some(expected) = full.lod_block(level, idx) {
                    assert_eq!(inc.lod_block(level, idx), Some(expected));
                    idx += 1;
                }
                assert!(inc.lod_block(level, idx).is_none());
            }
        }
    }

    #[test]
    fn live_segments_remap_ids_and_keep_timestamps_in_one_session() {
        fn segment(offset: u64, name: &str) -> TraceSession {
            let mut session = TraceSession::empty();
            let track_name = session.strings.intern("Render thread");
            let slice_name = session.strings.intern(name);
            let category = session.strings.intern("cpu");
            let track = Track::from_raw_slices(
                0,
                track_name,
                TrackKind::Thread { tid: 42 },
                None,
                vec![RawSlice {
                    start_ns: 10,
                    dur_ns: 20,
                    depth: 0,
                    name_id: slice_name,
                    category_id: category,
                    correlation_key: Some(7),
                }],
            );
            session.start_ns = 0;
            session.end_ns = 30;
            session.tracks.push(track);
            session.flows.push(FlowEdge {
                flow_id: 0,
                kind: FlowKind::CrossTrack,
                src_track_id: 0,
                src_depth: 0,
                src_slice_index: 0,
                src_ts_ns: 10,
                dst_track_id: 0,
                dst_depth: 0,
                dst_slice_index: 0,
                dst_ts_ns: 30,
            });
            session.frames.push(FrameRecord {
                frame_number: offset,
                start_ns: 10,
                end_ns: 30,
            });
            session.counters.push(CounterTrack::new(
                "CPU load".into(),
                Some("fraction".into()),
                vec![CounterSample {
                    timestamp_ns: 10,
                    value: offset as f64,
                }],
            ));
            session
        }

        let mut combined = segment(1, "Draw");
        combined.append_segment(&segment(2, "Present"), 100);

        assert_eq!(combined.tracks.len(), 1);
        assert_eq!(combined.tracks[0].id, 0);
        assert_eq!(
            combined.strings.get(combined.tracks[0].name_id),
            Some("Render thread")
        );
        assert_eq!(
            combined
                .strings
                .get(combined.tracks[0].slice(0, 1).unwrap().name_id),
            Some("Present")
        );
        assert_eq!(combined.tracks[0].slice(0, 1).unwrap().start_ns, 110);
        assert_eq!(combined.tracks[0].correlations()[1].slice_index, 1);
        assert_eq!(combined.frames[1].frame_number, 2);
        assert_eq!(combined.frames[1].start_ns, 110);
        assert_eq!(combined.counters[0].len(), 2);
        assert_eq!(combined.counters[0].timestamps()[1], 110);
        assert_eq!(
            combined
                .flows
                .iter()
                .map(|flow| flow.flow_id)
                .collect::<Vec<_>>(),
            vec![0, 1]
        );
    }

    #[test]
    fn time_mapping_converts_and_round_trips() {
        let first = TimeMapping::new(140, 0);
        let second = TimeMapping::new(1_000, 0);
        assert_eq!(first.to_axis(130), -10);
        assert_eq!(first.map_to(second, 130), 990);
        assert_eq!(first.offset_to(second), 860);

        let mapping = TimeMapping::new(1_000, 5_000);
        for ts in [970, 1_000, 1_030] {
            assert_eq!(mapping.from_axis(mapping.to_axis(ts)), ts);
        }
    }

    #[test]
    fn time_alignment_bounds_and_common_window() {
        let alignment = TimeAlignment::from_anchors([140, 1_000, 5_000]);
        assert_eq!(alignment.map_timestamp(0, 1, 130), Some(990));
        assert_eq!(alignment.map_timestamp(2, 0, 5_025), Some(165));
        assert_eq!(alignment.offset(1, 2), Some(4_000));
        assert_eq!(alignment.map_timestamp(3, 0, 1), None);

        let bounds = [(100, 200), (990, 1_120), (4_980, 5_100)];
        assert_eq!(
            alignment.common_window(&bounds, 0, (100, 190)),
            Some(vec![(130, 190), (990, 1_050), (4_990, 5_050)])
        );
        assert_eq!(alignment.common_window(&bounds, 3, (100, 190)), None);
        assert_eq!(alignment.common_window(&bounds[..2], 0, (100, 190)), None);
        assert_eq!(TimeAlignment::default().axis_bounds(&[]), None);
    }

    #[test]
    fn compact_memory_layout_invariants() {
        assert_eq!(std::mem::size_of::<Slice>(), 24);
        assert_eq!(std::mem::size_of::<LodBlock>(), 24);
        assert_eq!(std::mem::size_of::<StackId>(), 4);
    }

    #[test]
    fn lane_interval_range_and_overlap_spill() {
        let track = Track::from_raw_slices(
            0,
            0,
            TrackKind::Thread { tid: 1 },
            None,
            vec![
                RawSlice {
                    start_ns: 0,
                    dur_ns: 1_000_000,
                    depth: 0,
                    name_id: 1,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 10,
                    dur_ns: 5,
                    depth: 1,
                    name_id: 2,
                    category_id: 0,
                    correlation_key: None,
                },
                RawSlice {
                    start_ns: 900_000,
                    dur_ns: 50,
                    depth: 1,
                    name_id: 3,
                    category_id: 0,
                    correlation_key: Some(77),
                },
            ],
        );
        assert_eq!(track.depth_count(), 2);
        assert_eq!(track.lanes()[0].interval_range(899_990, 900_100), 0..1);
        assert_eq!(track.lanes()[1].interval_range(899_990, 900_100), 1..2);
        assert_eq!(track.correlation_key(1, 1), Some(77));
        assert_eq!(track.correlation_key(1, 0), None);
    }

    #[test]
    fn depth_lane_handles_zero_duration_slices_and_parent_lookup() {
        let parents = DepthLane::new(vec![
            Slice {
                start_ns: 0,
                dur_ns: 0,
                name_id: 1,
                category_id: 0,
            },
            Slice {
                start_ns: 100,
                dur_ns: 0,
                name_id: 2,
                category_id: 0,
            },
        ]);
        assert_eq!(parents.interval_range(0, 50), 0..1);
        assert_eq!(parents.interval_range(100, 150), 1..2);
        assert_eq!(parents.find_slice_at(0, 0), Some(0));
        assert_eq!(parents.find_slice_at(100, 0), Some(1));
        assert_eq!(parents.find_parent_of(0, 0), Some(0));
        assert_eq!(parents.find_parent_of(100, 100), Some(1));
        let mut children = DepthLane::new(vec![
            Slice {
                start_ns: 0,
                dur_ns: 0,
                name_id: 3,
                category_id: 0,
            },
            Slice {
                start_ns: 100,
                dur_ns: 0,
                name_id: 4,
                category_id: 0,
            },
        ]);
        children.parent_indices = vec![0, 1];
        let json = serde_json::to_string(&children).unwrap();
        let decoded: DepthLane = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.parent_indices, [0, 1]);
    }

    #[test]
    fn sparse_annotations_follow_reordered_and_spilled_slices() {
        let raw_slices = vec![
            RawSlice {
                start_ns: 50,
                dur_ns: 40,
                depth: 0,
                name_id: 2,
                category_id: 0,
                correlation_key: None,
            },
            RawSlice {
                start_ns: 10,
                dur_ns: 60,
                depth: 0,
                name_id: 1,
                category_id: 0,
                correlation_key: None,
            },
        ];
        let raw_annotations = vec![
            (
                0,
                RawAnnotation {
                    key_id: 10,
                    value: AnnotationValue::Uint(42),
                },
            ),
            (
                0,
                RawAnnotation {
                    key_id: 11,
                    value: AnnotationValue::String(99),
                },
            ),
            (
                1,
                RawAnnotation {
                    key_id: 10,
                    value: AnnotationValue::Bool(true),
                },
            ),
        ];

        let (track, placements) = Track::from_raw_slices_detailed(
            0,
            0,
            TrackKind::GpuQueue {
                queue_name: "Graphics".to_owned(),
            },
            None,
            raw_slices,
            raw_annotations,
        );

        assert_eq!(placements[1], Some((0, 0)));
        assert_eq!(placements[0], Some((1, 0)));
        assert_eq!(track.annotations_for(0, 0).len(), 1);
        assert_eq!(
            track.annotations_for(0, 0)[0].value,
            AnnotationValue::Bool(true)
        );
        assert_eq!(track.annotations_for(1, 0).len(), 2);
        assert_eq!(
            track.annotations_for(1, 0)[0].value,
            AnnotationValue::Uint(42)
        );
        assert!(track.annotations_for(2, 0).is_empty());
        assert_eq!(track.annotations_in(0, 0..usize::MAX).len(), 1);
        assert_eq!(track.annotations_in(1, 0..1), track.annotations_for(1, 0));
        assert!(track.annotations_in(1, 1..1).is_empty());
        assert!(track.annotations_for(0, usize::MAX).is_empty());
    }

    #[test]
    fn trace_session_round_trips_json_and_normalizes_counters() {
        let mut session = TraceSession::empty();
        let name_id = session.strings.intern("ShadowPass");
        let cat_id = session.strings.intern("gpu");
        let track_name = session.strings.intern("Graphics Queue");
        session.tracks.push(Track::from_raw_slices(
            0,
            track_name,
            TrackKind::GpuQueue {
                queue_name: "Graphics Queue".into(),
            },
            None,
            vec![RawSlice {
                start_ns: 100,
                dur_ns: 250,
                depth: 0,
                name_id,
                category_id: cat_id,
                correlation_key: None,
            }],
        ));
        session.counters.push(CounterTrack::new(
            "VRAM".into(),
            Some("MB".into()),
            vec![
                CounterSample {
                    timestamp_ns: 200,
                    value: 128.0,
                },
                CounterSample {
                    timestamp_ns: 100,
                    value: f64::NAN,
                },
                CounterSample {
                    timestamp_ns: 50,
                    value: 64.0,
                },
                CounterSample {
                    timestamp_ns: 150,
                    value: f64::INFINITY,
                },
            ],
        ));

        let json = serde_json::to_string(&session).expect("serialize TraceSession");
        let decoded: TraceSession = serde_json::from_str(&json).expect("deserialize TraceSession");

        assert_eq!(decoded.strings.get(name_id), Some("ShadowPass"));
        assert_eq!(decoded.strings.get(cat_id), Some("gpu"));
        assert_eq!(decoded.tracks.len(), 1);
        assert_eq!(decoded.tracks[0].lanes()[0].dur_ns(0), 250);
        assert_eq!(decoded.counters[0].len(), 2);
        assert_eq!(decoded.counters[0].timestamps()[0], 50);
        assert_eq!(decoded.counters[0].timestamps()[1], 200);
        assert_eq!(decoded.counters[0].value_range(), Some((64.0, 128.0)));
        session.counters[0].set_value(0, 256.0);
        session.rebuild_indexes();
        assert_eq!(session.counters[0].value_range(), Some((128.0, 256.0)));
    }
}
