use insights_model::{
    CallStackTable, CounterSample, CounterTrack, FlowEdge, FlowKind, RawSlice, StringPool,
    TraceSession, Track, TrackDomain, TrackKind,
};

use crate::markers::select_percentiles;
use crate::*;

fn track_with_slices(slices: Vec<RawSlice>) -> Track {
    Track::from_raw_slices(
        0,
        0,
        TrackKind::GpuQueue {
            queue_name: "graphics".to_owned(),
        },
        None,
        slices,
    )
}

fn raw(start_ns: u64, dur_ns: u64, depth: u16, name_id: u32) -> RawSlice {
    RawSlice {
        start_ns,
        dur_ns,
        depth,
        name_id,
        category_id: 0,
        correlation_key: None,
    }
}

#[test]
fn depth_lanes_preserve_flamegraph_hierarchy_and_skip_early_long_slices() {
    let track = track_with_slices(vec![
        raw(0, 100, 0, 1),
        raw(20, 2, 1, 2),
        raw(40, 5, 1, 3),
        raw(60, 10, 1, 4),
    ]);

    let visible = query_lod(&track, 50, 80, 600);
    assert_eq!(visible.len(), 2);
    assert!(matches!(
        visible[0],
        DrawPrimitive::Slice {
            depth: 0,
            slice_index: 0,
            ..
        }
    ));
    assert!(matches!(
        visible[1],
        DrawPrimitive::Slice {
            depth: 1,
            slice_index: 2,
            ..
        }
    ));
}

#[test]
fn lod_merges_small_slices_and_tracks_active_duration_across_pixel_boundary() {
    let track = track_with_slices(vec![
        raw(0, 100, 0, 1),
        // Two tiny slices straddling a pixel boundary (bucket 0 and 1 at 10px/100ns => 10ns/px)
        raw(9, 1, 1, 7),
        raw(11, 2, 1, 7),
        raw(15, 1, 1, 8),
    ]);
    let primitives = query_lod(&track, 0, 100, 10);

    assert_eq!(primitives.len(), 3);
    assert!(matches!(
        &primitives[0],
        DrawPrimitive::Slice { depth: 0, .. }
    ));
    assert!(matches!(
        &primitives[1],
        DrawPrimitive::Aggregate {
            depth: 1,
            first_slice_index: 0,
            count: 2,
            active_duration_ns: 3,
            name_id: Some(7),
            pixel_bucket: 0,
            ..
        }
    ));
    assert!(matches!(
        &primitives[2],
        DrawPrimitive::Aggregate {
            depth: 1,
            first_slice_index: 2,
            count: 1,
            active_duration_ns: 1,
            name_id: Some(8),
            pixel_bucket: 1,
            ..
        }
    ));
}

#[test]
fn quickselect_percentiles_match_full_sort_across_sizes() {
    for len in [0usize, 1, 2, 3, 5, 17, 100, 1000] {
        let mut raw_durs: Vec<u64> = (0..len)
            .map(|i| ((i as u64).wrapping_mul(2654435761) ^ 0x55AA) % 10_000)
            .collect();
        let mut sorted = raw_durs.clone();
        sorted.sort_unstable();
        let expected = (
            percentile(&sorted, 50),
            percentile(&sorted, 95),
            percentile(&sorted, 99),
        );
        assert_eq!(select_percentiles(&mut raw_durs), expected, "len={len}");
    }
}

#[test]
fn summarize_and_diff_isolate_domains_and_clip_time_ranges() {
    let make_session = |cpu_durs: [u64; 2], gpu_durs: [u64; 2]| {
        let mut strings = StringPool::default();
        let cpu_name = strings.intern("Render Thread");
        let gpu_name = strings.intern("Graphics Queue");
        let frame_id = strings.intern("Frame");
        let gbuffer_id = strings.intern("GBuffer");

        let mut cpu_slices = Vec::new();
        let mut gpu_slices = Vec::new();
        for (i, dur) in cpu_durs.into_iter().enumerate() {
            let start = (i as u64) * 1_000;
            cpu_slices.push(raw(start, 200, 0, frame_id));
            cpu_slices.push(raw(start + 10, dur, 1, gbuffer_id));
        }
        for (i, dur) in gpu_durs.into_iter().enumerate() {
            let start = (i as u64) * 1_000;
            gpu_slices.push(raw(start, 300, 0, frame_id));
            gpu_slices.push(raw(start + 20, dur, 1, gbuffer_id));
        }

        TraceSession {
            source_format: insights_model::SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: Default::default(),
            start_ns: 0,
            end_ns: 2_000,
            strings,
            stacks: CallStackTable::default(),
            frames: Vec::new(),
            tracks: vec![
                Track::from_raw_slices(0, cpu_name, TrackKind::Thread { tid: 1 }, None, cpu_slices),
                Track::from_raw_slices(
                    1,
                    gpu_name,
                    TrackKind::GpuQueue {
                        queue_name: "Graphics".to_owned(),
                    },
                    None,
                    gpu_slices,
                ),
            ],
            counters: Vec::new(),
            flows: Vec::new(),
        }
    };

    let base = make_session([10, 30], [50, 70]);
    let head = make_session([10, 30], [100, 140]);

    let base_summaries = summarize_markers(&base);
    let cpu_gbuffer = base_summaries
        .iter()
        .find(|m| m.domain == TrackDomain::Cpu && m.path == ["Frame", "GBuffer"])
        .unwrap();
    let gpu_gbuffer = base_summaries
        .iter()
        .find(|m| m.domain == TrackDomain::Gpu && m.path == ["Frame", "GBuffer"])
        .unwrap();
    assert_eq!(cpu_gbuffer.stats.mean_ns, 20.0);
    assert_eq!(cpu_gbuffer.stats.min_ns, 10);
    assert_eq!(cpu_gbuffer.stats.max_ns, 30);
    assert_eq!(gpu_gbuffer.stats.mean_ns, 60.0);

    let scoped = summarize_markers_in_range(&base, Some((0, 100)), Some(TrackDomain::Gpu));
    assert_eq!(scoped.len(), 2);
    let scoped_frame = scoped.iter().find(|m| m.path == ["Frame"]).unwrap();
    assert_eq!(scoped_frame.inclusive_time_ns, 100);
    assert_eq!(scoped_frame.self_time_ns, 50);

    let diff = diff_sessions(&base, &head);
    let gpu_diff = diff
        .iter()
        .find(|d| d.domain == TrackDomain::Gpu && d.path == ["Frame", "GBuffer"])
        .unwrap();
    assert_eq!(gpu_diff.mean_delta_ns, Some(60.0));
    assert_eq!(gpu_diff.mean_delta_percent, Some(100.0));
    assert_eq!(gpu_diff.p95_delta_ns, Some(70));
    assert_eq!(gpu_diff.p99_delta_ns, Some(70));
    assert_eq!(gpu_diff.call_count_delta, Some(0));

    let cpu_diff = diff
        .iter()
        .find(|d| d.domain == TrackDomain::Cpu && d.path == ["Frame", "GBuffer"])
        .unwrap();
    assert_eq!(cpu_diff.mean_delta_ns, Some(0.0));
}

#[test]
fn a_single_counter_point_is_inside_the_recording() {
    let session = insights_ingest::chrome::parse(
        br#"[{"ph":"C","name":"Load","ts":50,"args":{"value":42}}]"#.as_slice(),
    )
    .unwrap();
    assert_eq!(session.end_ns, 1);
    let range = (session.start_ns, session.end_ns);
    assert_eq!(
        analysis::counter_stats(&session, range.0, range.1)[0].count,
        1
    );
    assert_eq!(
        query_counter_lod(&session.counters[0], range.0, range.1, 10).visible_max,
        42.0
    );
}

#[test]
fn counter_lod_preserves_peaks_and_boundaries() {
    let track = CounterTrack::new(
        "GPU Util".to_owned(),
        Some("ratio".to_owned()),
        vec![
            CounterSample {
                timestamp_ns: 0,
                value: 0.2,
            },
            CounterSample {
                timestamp_ns: 1,
                value: 0.9,
            },
            CounterSample {
                timestamp_ns: 2,
                value: 0.4,
            },
            CounterSample {
                timestamp_ns: 50,
                value: 0.6,
            },
            CounterSample {
                timestamp_ns: 100,
                value: 0.3,
            },
        ],
    );
    let result = query_counter_lod(&track, 0, 101, 10);
    assert_eq!(result.buckets.len(), 3);
    assert_eq!(result.buckets[0].min_value, 0.2);
    assert_eq!(result.buckets[0].max_value, 0.9);
    assert_eq!(result.buckets[0].last_value, 0.4);
    assert_eq!(result.buckets[0].sample_count, 3);
    assert_eq!(result.visible_max, 0.9);
    assert_eq!(result.track_min, 0.2);

    let zoom = query_counter_lod(&track, 50, 100, 10);
    assert_eq!(zoom.buckets.len(), 1);
    assert_eq!(zoom.buckets[0].sample_count, 1);
    assert_eq!((zoom.visible_min, zoom.visible_max), (0.6, 0.6));
    assert_eq!((zoom.track_min, zoom.track_max), (0.2, 0.9));
    for (lo, hi) in [(3, 50), (101, 200)] {
        assert!(query_counter_lod(&track, lo, hi, 10).buckets.is_empty());
    }
}

#[test]
fn detects_gpu_bubbles_on_frame_wrapped_and_flat_gpu_tracks() {
    let mut strings = StringPool::default();
    let gfx_name = strings.intern("Graphics Queue");
    let frame_id = strings.intern("Frame");
    let shadow_id = strings.intern("ShadowPass");
    let gbuffer_id = strings.intern("GBuffer");
    let post_id = strings.intern("PostProcess");

    let mut session = TraceSession {
        source_format: insights_model::SourceFormat::Synthetic,
        metadata: Default::default(),
        checkpoints: Vec::new(),
        resources: Vec::new(),
        warnings: Vec::new(),
        device: Default::default(),
        start_ns: 0,
        end_ns: 2_000_000,
        strings,
        stacks: CallStackTable::default(),
        frames: Vec::new(),
        tracks: vec![Track::from_raw_slices(
            0,
            gfx_name,
            TrackKind::GpuQueue {
                queue_name: "Graphics".to_owned(),
            },
            None,
            vec![
                raw(0, 2_000_000, 0, frame_id),
                raw(100_000, 400_000, 1, shadow_id),
                raw(700_000, 300_000, 1, gbuffer_id), // 200_000 ns gap
                raw(1_500_000, 400_000, 1, post_id),  // 500_000 ns gap
            ],
        )],
        counters: Vec::new(),
        flows: Vec::new(),
    };

    let report = detect_gpu_bubbles(&session, None, 100_000);
    assert_eq!(report.bubbles.len(), 2);
    assert_eq!(report.total_active_ns, 1_100_000);
    assert_eq!(report.total_bubble_ns, 700_000);
    assert_eq!(report.bubbles[0].prev_slice_name, "ShadowPass");
    assert_eq!(report.bubbles[0].next_slice_name, "GBuffer");
    assert_eq!(report.bubbles[0].duration_ns, 200_000);
    let top = report.largest_bubbles(1);
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].duration_ns, 500_000);
    assert!((report.coverage_percent - (1_100_000.0 / 1_800_000.0 * 100.0)).abs() < 0.01);
    session.tracks[0].as_timed_mut().unwrap().lanes.truncate(1);
    let only_frames = detect_gpu_bubbles(&session, None, 100_000);
    assert_eq!(only_frames.total_active_ns, 0);
    assert_eq!(only_frames.total_bubble_ns, 0);
    assert_eq!(only_frames.observed_span_ns, 0);
}

#[test]
fn gpu_work_is_a_union_across_depths_per_queue() {
    let mut s = TraceSession::empty();
    let frame = s.strings.intern("Frame");
    let work = s.strings.intern("Draw");
    s.tracks.push(track_with_slices(vec![
        raw(0, 2, 0, work),
        raw(1, 2, 0, work),
        raw(4, 1, 0, work),
        raw(6, 10, 0, frame),
        raw(7, 2, 1, work),
        raw(8, 1, 2, work),
    ]));
    let clipped = detect_gpu_bubbles(&s, Some((0, 5)), 1);
    assert_eq!((clipped.total_active_ns, clipped.total_bubble_ns), (4, 1));
    assert_eq!(clipped.coverage_percent, 80.);
    let all = detect_gpu_bubbles(&s, None, 1);
    assert_eq!(
        (all.total_active_ns, all.total_bubble_ns, all.overlap_ns),
        (6, 3, 0)
    );
    assert_eq!(all.track_gap_count, 2);
    assert_eq!(all.bubbles[0].start_ns, 3);
    assert_eq!(all.bubbles[1].depth, 1);
    assert_eq!(gpu_coverage(&s, None, 1, false).track_gap_count, 2);
}

#[test]
fn overlaps_are_counted_once() {
    let mut s = TraceSession::empty();
    let id = s.strings.intern("Pass");
    for (idx, spans) in [[(0, 5), (10, 5)], [(3, 4), (8, 6)]]
        .into_iter()
        .enumerate()
    {
        s.tracks.push(Track::from_raw_slices(
            idx as u32,
            s.strings.intern(["Graphics queue", "Compute queue"][idx]),
            TrackKind::GpuQueue {
                queue_name: idx.to_string(),
            },
            None,
            spans.into_iter().map(|(t, d)| raw(t, d, 0, id)).collect(),
        ));
    }
    let report = detect_gpu_bubbles(&s, None, 1);
    assert_eq!(
        (
            report.total_active_ns,
            report.total_bubble_ns,
            report.overlap_ns
        ),
        (14, 1, 6)
    );
    assert_eq!(report.bubbles.len(), 2);
    assert_eq!(report.queue_overlap_ns["graphics_compute"], 6);
    assert!(!report.queue_overlap_ns.contains_key("graphics_copy"));
    let summary = gpu_coverage(&s, None, 1, false);
    assert!(summary.bubbles.is_empty());
    assert_eq!(summary.track_gap_count, report.bubbles.len());
    assert_eq!(summary.queue_overlap_ns, report.queue_overlap_ns);
    // Duplicate same-class events must not multiply the intersection.
    s.tracks.push(s.tracks[1].clone());
    assert_eq!(
        gpu_coverage(&s, None, 1, false).queue_overlap_ns["graphics_compute"],
        6
    );
    assert_eq!(detect_gpu_bubbles(&s, Some((3, 6)), 1).total_active_ns, 3);
}

#[test]
fn visible_flows_preserve_priority_stride_and_reverse_edges() {
    let mut session = TraceSession::empty();
    session.flows = (0..12)
        .rev()
        .map(|i| FlowEdge {
            flow_id: i,
            kind: if i % 3 == 0 {
                FlowKind::CpuToGpu
            } else {
                FlowKind::CrossTrack
            },
            src_track_id: 0,
            src_depth: 0,
            src_slice_index: i as u32,
            src_ts_ns: i * 10 + 5,
            dst_track_id: 1,
            dst_depth: 0,
            dst_slice_index: i as u32,
            dst_ts_ns: i * 10,
        })
        .collect();
    let ids = |start, end, limit| {
        query_visible_flows(&session, start, end, limit)
            .into_iter()
            .map(|e| e.flow_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(12, 33, 3), [3, 2, 1]);
    assert_eq!(ids(0, 120, 2), [9, 3]);
    assert_eq!(ids(0, 120, 4), [9, 6, 3, 0]);
    assert_eq!(ids(0, 120, 6), [0, 3, 5, 6, 9, 11]);
}

#[test]
fn queries_visible_and_slice_flows_and_summarizes_bottom_up() {
    let mut session = TraceSession::empty();
    session.flows = vec![
        FlowEdge {
            flow_id: 1,
            kind: FlowKind::CpuToGpu,
            src_track_id: 0,
            src_depth: 1,
            src_slice_index: 0,
            src_ts_ns: 100,
            dst_track_id: 1,
            dst_depth: 1,
            dst_slice_index: 0,
            dst_ts_ns: 200,
        },
        FlowEdge {
            flow_id: 2,
            kind: FlowKind::CrossTrack,
            src_track_id: 0,
            src_depth: 1,
            src_slice_index: 1,
            src_ts_ns: 500,
            dst_track_id: 2,
            dst_depth: 0,
            dst_slice_index: 0,
            dst_ts_ns: 600,
        },
    ];

    assert_eq!(query_visible_flows(&session, 150, 300, 10).len(), 1);
    assert_eq!(query_visible_flows(&session, 0, 1_000, 1)[0].flow_id, 1);
    assert_eq!(flows_for_slice(&session, 1, 1, 0).len(), 1);
    assert!(flows_for_slice(&session, 1, 1, 9).is_empty());

    let markers = vec![
        MarkerSummary {
            domain: TrackDomain::Gpu,
            path: vec!["Frame".into(), "ShadowPass".into(), "Draw".into()],
            self_time_ns: 300,
            inclusive_time_ns: 300,
            stats: MarkerStatistics {
                mean_ns: 150.0,
                min_ns: 100,
                max_ns: 200,
                p50_ns: 150,
                p95_ns: 200,
                p99_ns: 200,
                call_count: 2,
            },
        },
        MarkerSummary {
            domain: TrackDomain::Gpu,
            path: vec!["Frame".into(), "GBuffer".into(), "Draw".into()],
            self_time_ns: 700,
            inclusive_time_ns: 700,
            stats: MarkerStatistics {
                mean_ns: 350.0,
                min_ns: 300,
                max_ns: 400,
                p50_ns: 350,
                p95_ns: 400,
                p99_ns: 400,
                call_count: 2,
            },
        },
    ];
    let bottom_up = summarize_bottom_up(&markers);
    assert_eq!(bottom_up.len(), 1);
    assert_eq!(bottom_up[0].name, "Draw");
    assert_eq!(bottom_up[0].self_time_ns, 1_000);
    assert_eq!(bottom_up[0].call_count, 4);
    assert_eq!(bottom_up[0].mean_self_ns, 250.0);
    assert_eq!(bottom_up[0].callers.len(), 2);
    assert_eq!(
        bottom_up[0].callers[0].caller_path,
        vec!["Frame", "GBuffer"]
    );
    assert_eq!(
        bottom_up[0].callers[1].caller_path,
        vec!["Frame", "ShadowPass"]
    );
}

#[test]
fn untimed_replay_keeps_identical_draws_under_their_own_pass() {
    use insights_ingest::{binding::DebugContext, rdc};

    let action = |event, parent, name: &str| rdc::ReplayAction {
        event,
        parent,
        name: name.into(),
        flags: String::new(),
        category: String::new(),
        draw_index_count: 0,
        instances: 0,
        dispatch: None,
        gpu_ns: None,
        counters: if parent.is_some() {
            [("Primitives".into(), 2.0)].into()
        } else {
            Default::default()
        },
    };
    let capture = rdc::ReplayCapture {
        schema_version: rdc::REPLAY_SCHEMA_VERSION,
        api: None,
        gpu: None,
        driver: None,
        resolution: None,
        timing_available: false,
        counters: vec![],
        actions: vec![
            action(1, None, "Shadow"),
            action(2, Some(1), "Draw"),
            action(3, None, "Lighting"),
            action(4, Some(3), "Draw"),
        ],
    };
    let session = rdc::to_trace_session(&capture, &rdc::RdcMetadata::default());
    assert_eq!(session.end_ns, 0);
    assert_eq!(analysis::analyze(&session, 1, 0, 1).counters[0].count, 2);
    let summaries = summarize_markers(&session);
    for (index, pass) in ["Shadow", "Lighting"].into_iter().enumerate() {
        let path = [pass.to_owned(), "Draw".to_owned()];
        let draw = summaries.iter().find(|m| m.path == path).unwrap();
        assert_eq!(draw.stats.call_count, 1);
        let hit =
            comparison::representative(&session, TrackDomain::Gpu, &path, None, None).unwrap();
        assert_eq!(hit.slice_index, index);
        let ctx = DebugContext::new(&session, Some((0, 1, index)), None);
        assert_eq!(ctx.location.marker_path, path);
    }
}

#[test]
fn zero_duration_hierarchy_bubbles_recursive_bottom_up_and_finite_counters() {
    // 1. Untimed 0 ns hierarchy (e.g. RenderDoc without GPU timing):
    //    summarize_markers and representative must preserve Pass -> Draw ancestry.
    let mut untimed = TraceSession::empty();
    let pass_id = untimed.strings.intern("Pass");
    let draw_id = untimed.strings.intern("Draw");
    let cat_id = untimed.strings.intern("gpu");
    let q_id = untimed.strings.intern("Graphics Queue");
    untimed.tracks.push(Track::from_raw_slices(
        0,
        q_id,
        TrackKind::GpuQueue {
            queue_name: "Graphics Queue".into(),
        },
        None,
        vec![
            RawSlice {
                start_ns: 0,
                dur_ns: 0,
                depth: 0,
                name_id: pass_id,
                category_id: cat_id,
                correlation_key: None,
            },
            RawSlice {
                start_ns: 0,
                dur_ns: 0,
                depth: 1,
                name_id: draw_id,
                category_id: cat_id,
                correlation_key: None,
            },
        ],
    ));
    let summaries = summarize_markers(&untimed);
    assert!(
        summaries
            .iter()
            .any(|m| m.path == vec!["Pass".to_string(), "Draw".to_string()]),
        "0 ns child must retain parent hierarchy, got: {summaries:?}"
    );
    let rep = comparison::representative(
        &untimed,
        TrackDomain::Gpu,
        &["Pass".into(), "Draw".into()],
        None,
        None,
    );
    assert!(
        rep.is_some(),
        "representative must locate 0 ns untimed slice"
    );

    // 2. 0 ns GPU slice between two real slices must not split the gap or distort coverage.
    let mut bubble_session = TraceSession::empty();
    let a = bubble_session.strings.intern("PassA");
    let marker = bubble_session.strings.intern("ZeroMarker");
    let b = bubble_session.strings.intern("PassB");
    let gq = bubble_session.strings.intern("Graphics Queue");
    bubble_session.end_ns = 300;
    bubble_session.tracks.push(Track::from_raw_slices(
        0,
        gq,
        TrackKind::GpuQueue {
            queue_name: "Graphics Queue".into(),
        },
        None,
        vec![
            RawSlice {
                start_ns: 0,
                dur_ns: 100,
                depth: 0,
                name_id: a,
                category_id: 0,
                correlation_key: None,
            },
            RawSlice {
                start_ns: 150,
                dur_ns: 0,
                depth: 0,
                name_id: marker,
                category_id: 0,
                correlation_key: None,
            },
            RawSlice {
                start_ns: 200,
                dur_ns: 100,
                depth: 0,
                name_id: b,
                category_id: 0,
                correlation_key: None,
            },
        ],
    ));
    let report = detect_gpu_bubbles(&bubble_session, None, 50);
    assert_eq!(report.bubbles.len(), 1);
    assert_eq!(report.track_gap_count, 1);
    assert_eq!(report.total_bubble_ns, 100);
    assert_eq!(report.total_active_ns, 200);

    // 3. Recursive Bottom-Up must not double-count inclusive time.
    let rec_markers = vec![
        MarkerSummary {
            domain: TrackDomain::Cpu,
            path: vec!["Rec".into()],
            self_time_ns: 40,
            inclusive_time_ns: 100,
            stats: MarkerStatistics {
                mean_ns: 100.0,
                min_ns: 100,
                max_ns: 100,
                p50_ns: 100,
                p95_ns: 100,
                p99_ns: 100,
                call_count: 1,
            },
        },
        MarkerSummary {
            domain: TrackDomain::Cpu,
            path: vec!["Rec".into(), "Rec".into()],
            self_time_ns: 60,
            inclusive_time_ns: 60,
            stats: MarkerStatistics {
                mean_ns: 60.0,
                min_ns: 60,
                max_ns: 60,
                p50_ns: 60,
                p95_ns: 60,
                p99_ns: 60,
                call_count: 1,
            },
        },
    ];
    let bu = summarize_bottom_up(&rec_markers);
    assert_eq!(bu.len(), 1);
    assert_eq!(bu[0].self_time_ns, 100);
    assert_eq!(bu[0].inclusive_time_ns, 100);

    // 4. counter_stats must ignore non-finite values and drop all-NaN tracks.
    let mut c_session = TraceSession::empty();
    c_session.counters.push(CounterTrack::new(
        "BadOnly".into(),
        None,
        vec![CounterSample {
            timestamp_ns: 10,
            value: f64::NAN,
        }],
    ));
    c_session.counters.push(CounterTrack::new(
        "Mixed".into(),
        None,
        vec![
            insights_model::CounterSample {
                timestamp_ns: 10,
                value: f64::INFINITY,
            },
            insights_model::CounterSample {
                timestamp_ns: 20,
                value: 10.0,
            },
            insights_model::CounterSample {
                timestamp_ns: 30,
                value: 30.0,
            },
        ],
    ));
    let stats = analysis::counter_stats(&c_session, 0, 100);
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].name, "Mixed");
    assert_eq!(stats[0].count, 2);
    assert!((stats[0].mean - 20.0).abs() < 1e-9);

    // 5. diff_summaries must saturate huge u64 deltas without wrapping.
    let huge = vec![MarkerSummary {
        domain: TrackDomain::Cpu,
        path: vec!["Huge".into()],
        self_time_ns: 0,
        inclusive_time_ns: 0,
        stats: MarkerStatistics {
            mean_ns: 0.0,
            min_ns: 0,
            max_ns: 0,
            p50_ns: 0,
            p95_ns: u64::MAX,
            p99_ns: 0,
            call_count: u64::MAX,
        },
    }];
    let zero = vec![MarkerSummary {
        domain: TrackDomain::Cpu,
        path: vec!["Huge".into()],
        self_time_ns: 0,
        inclusive_time_ns: 0,
        stats: MarkerStatistics {
            mean_ns: 0.0,
            min_ns: 0,
            max_ns: 0,
            p50_ns: 0,
            p95_ns: 0,
            p99_ns: u64::MAX,
            call_count: 0,
        },
    }];
    let diffs = diff_summaries(&zero, &huge);
    assert_eq!(diffs[0].p95_delta_ns, Some(i64::MAX));
    assert_eq!(diffs[0].p99_delta_ns, Some(i64::MIN));
    assert_eq!(diffs[0].call_count_delta, Some(i64::MAX));

    // 6. query_visible_flows must always preserve CpuToGpu edges when under limit.
    let mut flow_session = TraceSession::empty();
    for i in 0..10_u64 {
        flow_session.flows.push(FlowEdge {
            flow_id: i,
            kind: FlowKind::CrossTrack,
            src_track_id: 0,
            src_depth: 0,
            src_slice_index: i as u32,
            src_ts_ns: i * 10,
            dst_track_id: 1,
            dst_depth: 0,
            dst_slice_index: i as u32,
            dst_ts_ns: i * 10 + 5,
        });
    }
    flow_session.flows.push(FlowEdge {
        flow_id: 99,
        kind: FlowKind::CpuToGpu,
        src_track_id: 0,
        src_depth: 0,
        src_slice_index: 5,
        src_ts_ns: 55,
        dst_track_id: 2,
        dst_depth: 0,
        dst_slice_index: 0,
        dst_ts_ns: 60,
    });
    let visible = query_visible_flows(&flow_session, 0, 200, 3);
    assert_eq!(visible.len(), 3);
    assert!(
        visible
            .iter()
            .any(|e| e.flow_id == 99 && e.kind == FlowKind::CpuToGpu),
        "CpuToGpu edge must be prioritized within flow limit"
    );
}
