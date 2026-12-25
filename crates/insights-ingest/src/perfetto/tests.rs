use std::io::{Cursor, Write};
use std::path::Path;

use flate2::Compression;
use flate2::write::GzEncoder;
use insights_model::{AnnotationValue, FlowKind, TrackDomain, TrackKind};
use prost::Message;

use super::*;
use crate::perfetto_proto::{
    BuiltinClock, ClockReading, ClockSnapshot, CounterDescriptor, CounterUnit, DebugAnnotation,
    GpuCounter, GpuCounterDescriptor, GpuCounterEvent, GpuCounterSpec, GpuRenderStageEvent,
    InternedData, InternedGpuSpecification, InternedName, ProcessDescriptor, ThreadDescriptor,
    Trace, TracePacket, TracePacketDefaults, TrackDescriptor, TrackEvent, TrackEventDefaults,
    TrackEventType,
};

fn event(
    sequence_id: u32,
    timestamp: u64,
    event_type: TrackEventType,
    track_uuid: Option<u64>,
    name_iid: Option<u64>,
) -> TracePacket {
    TracePacket {
        timestamp: Some(timestamp),
        trusted_packet_sequence_id: Some(sequence_id),
        track_event: Some(TrackEvent {
            event_type: Some(event_type as i32),
            track_uuid,
            name_iid,
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn parses_out_of_order_events_late_clock_snapshot_and_packet_defaults() {
    let trace = Trace {
        packet: vec![
            // Sequence 1 sets default track_uuid = 42 and default clock = 64 BEFORE ClockSnapshot arrives!
            TracePacket {
                trusted_packet_sequence_id: Some(1),
                trace_packet_defaults: Some(TracePacketDefaults {
                    timestamp_clock_id: Some(64),
                    track_event_defaults: Some(TrackEventDefaults {
                        track_uuid: Some(42),
                    }),
                }),
                interned_data: Some(InternedData {
                    event_names: vec![
                        InternedName {
                            iid: Some(1),
                            name: Some("Frame".to_owned()),
                        },
                        InternedName {
                            iid: Some(2),
                            name: Some("GBuffer".to_owned()),
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(42),
                    name: Some("Render Thread".to_owned()),
                    thread: Some(ThreadDescriptor {
                        pid: Some(10),
                        tid: Some(42),
                        thread_name: Some("Render Thread".to_owned()),
                    }),
                    process: Some(ProcessDescriptor {
                        pid: Some(10),
                        process_name: Some("Renderer".to_owned()),
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(77),
                    name: Some("Draw Calls".to_owned()),
                    counter: Some(CounterDescriptor {
                        unit: Some(CounterUnit::Count as i32),
                        unit_name: None,
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            // Intentionally out-of-order End before Begin; clock 64 (+900 offset -> 1000..1400)
            event(1, 500, TrackEventType::SliceEnd, None, None),
            event(1, 100, TrackEventType::SliceBegin, None, Some(1)),
            event(1, 220, TrackEventType::SliceEnd, None, None),
            event(1, 120, TrackEventType::SliceBegin, None, Some(2)),
            TracePacket {
                timestamp: Some(1_050),
                timestamp_clock_id: Some(BuiltinClock::Boottime as u32),
                gpu_render_stage_event: Some(GpuRenderStageEvent {
                    event_id: Some(91),
                    duration: Some(50),
                    hw_queue_id: Some(2),
                    stage_id: Some(4),
                    gpu_id: Some(0),
                    name: Some("GPU ShadowPass".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            TracePacket {
                timestamp: Some(1_080),
                timestamp_clock_id: Some(BuiltinClock::Boottime as u32),
                gpu_counter_event: Some(GpuCounterEvent {
                    counter_descriptor: Some(GpuCounterDescriptor {
                        specs: vec![GpuCounterSpec {
                            counter_id: Some(3),
                            name: Some("GPU Utilization".to_owned()),
                        }],
                    }),
                    counters: vec![GpuCounter {
                        counter_id: Some(3),
                        double_value: Some(0.75),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            // Late global ClockSnapshot arriving at the end of the file!
            TracePacket {
                trusted_packet_sequence_id: Some(99),
                clock_snapshot: Some(ClockSnapshot {
                    primary_trace_clock: Some(BuiltinClock::Boottime as i32),
                    clocks: vec![
                        ClockReading {
                            clock_id: Some(BuiltinClock::Boottime as u32),
                            timestamp: Some(1_000),
                            is_incremental: Some(false),
                            unit_multiplier_ns: Some(1),
                        },
                        ClockReading {
                            clock_id: Some(64),
                            timestamp: Some(100),
                            is_incremental: Some(false),
                            unit_multiplier_ns: Some(1),
                        },
                    ],
                }),
                ..Default::default()
            },
        ],
    };

    let bytes = trace.encode_to_vec();
    let session = parse_bytes(&bytes).unwrap();
    let from_reader = parse_reader(Cursor::new(&bytes)).unwrap();
    assert_eq!(session.tracks.len(), 2);
    assert_eq!(from_reader.tracks.len(), 2);
    assert_eq!(session.frames.len(), 1);
    assert_eq!(session.frames[0].start_ns, 0);
    assert_eq!(session.frames[0].end_ns, 400);
    assert_eq!(session.tracks[0].depth_count(), 2);
    assert_eq!(session.tracks[0].lanes[0].slices[0].dur_ns, 400);
    assert_eq!(session.tracks[0].lanes[1].slices[0].dur_ns, 100);
    assert_eq!(session.tracks[1].lanes[0].slices[0].start_ns, 50);
    assert_eq!(session.tracks[1].lanes[0].slices[0].dur_ns, 50);
    assert_eq!(session.counters[0].name, "GPU Utilization");
    assert_eq!(session.counters[0].samples[0].timestamp_ns, 80);
}

#[test]
fn unclosed_slice_clamps_to_its_own_track_end_not_global_max() {
    let trace = Trace {
        packet: vec![
            event(1, 100, TrackEventType::SliceBegin, Some(1), None),
            event(1, 150, TrackEventType::SliceBegin, Some(1), None),
            event(1, 150, TrackEventType::SliceEnd, Some(1), None),
            event(2, 10_000, TrackEventType::SliceBegin, Some(2), None),
            event(2, 10_100, TrackEventType::SliceEnd, Some(2), None),
        ],
    };
    let session = parse_bytes(&trace.encode_to_vec()).unwrap();
    let track1 = &session.tracks[0];
    assert_eq!(track1.lanes[0].slices[0].dur_ns, 50);
}

#[test]
fn parses_gzip_pftrace_and_rejects_malformed_protobuf() {
    let trace = Trace {
        packet: vec![
            TracePacket {
                timestamp: Some(1_000),
                trusted_packet_sequence_id: Some(1),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(1),
                    name: Some("Frame 0".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(1, 2_000, TrackEventType::SliceEnd, Some(1), None),
        ],
    };
    let raw = trace.encode_to_vec();
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).unwrap();
    let gz = encoder.finish().unwrap();

    let from_bytes = parse_bytes(&gz).unwrap();
    let from_reader = parse_reader(Cursor::new(&gz)).unwrap();
    assert_eq!(from_bytes.total_slice_count(), 1);
    assert_eq!(from_reader.total_slice_count(), 1);
    assert_eq!(from_bytes.frames.len(), 1);
    assert!(PerfettoIngestor.can_ingest(Path::new("capture.pftrace.gz")));
    assert!(PerfettoIngestor.can_ingest(Path::new("capture.pftrace")));
    assert!(parse_bytes(&[0x0a, 0x05]).is_err());
}

#[test]
fn detects_frames_from_present_and_deduplicates_explicit_frame_tracks() {
    // Deduplicate explicit Frame slices across multiple tracks.
    let dup_trace = Trace {
        packet: vec![
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(1),
                    name: Some("Main Thread".to_owned()),
                    thread: Some(ThreadDescriptor {
                        tid: Some(1),
                        thread_name: Some("Main Thread".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(2),
                    name: Some("Render Thread".to_owned()),
                    thread: Some(ThreadDescriptor {
                        tid: Some(2),
                        thread_name: Some("Render Thread".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            TracePacket {
                timestamp: Some(0),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(1),
                    name: Some("Frame".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 100, TrackEventType::SliceEnd, Some(1), None),
            TracePacket {
                timestamp: Some(100),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(1),
                    name: Some("Frame".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 200, TrackEventType::SliceEnd, Some(1), None),
            TracePacket {
                timestamp: Some(10),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(2),
                    name: Some("Frame".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 110, TrackEventType::SliceEnd, Some(2), None),
            TracePacket {
                timestamp: Some(110),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(2),
                    name: Some("Frame".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 210, TrackEventType::SliceEnd, Some(2), None),
        ],
    };
    let dup_session = parse_bytes(&dup_trace.encode_to_vec()).unwrap();
    assert_eq!(dup_session.frames.len(), 2);

    // Fallback to vkQueuePresentKHR when no explicit Frame slice exists.
    let present_trace = Trace {
        packet: vec![
            TracePacket {
                timestamp: Some(0),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(5),
                    name: Some("vkQueuePresentKHR".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 16_000, TrackEventType::SliceEnd, Some(5), None),
            TracePacket {
                timestamp: Some(30_000),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(5),
                    name: Some("vkQueuePresentKHR".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(0, 32_000, TrackEventType::SliceEnd, Some(5), None),
        ],
    };
    let present_session = parse_bytes(&present_trace.encode_to_vec()).unwrap();
    assert_eq!(present_session.metadata.warmup_frames, 1);
    assert_eq!(
        present_session.metadata.frame_source.as_deref(),
        Some("present_interval")
    );
    assert_eq!(present_session.frames.len(), 2);
    assert_eq!(present_session.frames[0].start_ns, 0);
    assert_eq!(present_session.frames[0].end_ns, 16_000);
    assert_eq!(present_session.frames[1].start_ns, 16_000);
    assert_eq!(present_session.frames[1].end_ns, 32_000);
}

#[test]
fn gpu_queues_respect_sequence_and_reassigned_interned_ids() {
    let mut trace = Trace::default();
    // Same queue number and name on independent producers, followed by
    // a new mapping for that number after an incremental state reset.
    for (sequence, queue, start) in [(1, "app-A", 100), (2, "app-A", 110), (2, "app-B", 320)] {
        trace.packet.push(TracePacket {
            trusted_packet_sequence_id: Some(sequence),
            sequence_flags: Some(1),
            interned_data: Some(InternedData {
                gpu_specifications: vec![InternedGpuSpecification {
                    iid: Some(7),
                    name: Some(queue.into()),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        });
        for timestamp in [start, start + 100] {
            trace.packet.push(TracePacket {
                trusted_packet_sequence_id: Some(sequence),
                timestamp: Some(timestamp),
                gpu_render_stage_event: Some(GpuRenderStageEvent {
                    gpu_id: Some(0),
                    hw_queue_iid: Some(7),
                    name: Some("Frame".into()),
                    duration: Some(100),
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
    }
    let bytes = trace.encode_to_vec();
    let all = parse_bytes(&bytes).unwrap();
    assert_eq!(all.tracks.len(), 3);
    assert!(all.metadata.ambiguous_stream);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multi.pftrace");
    std::fs::write(&path, bytes).unwrap();
    assert!(
        read_filtered(&path, "app-A")
            .unwrap()
            .metadata
            .ambiguous_stream
    );
    let selected = read_filtered(&path, "app-B").unwrap();
    assert_eq!(selected.tracks.len(), 1);
    assert_eq!(selected.tracks[0].id, all.tracks[2].id);
    assert_eq!(selected.frames.len(), 2);
    assert_eq!(selected.frames[0].start_ns, 220);
    assert_eq!(selected.metadata.track_prefix.as_deref(), Some("app-B"));
    assert!(!selected.metadata.ambiguous_stream);
    assert!(read_filtered(&path, "missing").is_err());
}

#[test]
fn upstream_fixed64_flow_and_neutral_tracks() {
    // Independent of prost's encoder. Field 47 has wire type 1.
    parse_bytes(&[
        10, 18, 64, 1, 90, 14, 72, 1, 88, 1, 249, 2, 1, 0, 0, 0, 0, 0, 0, 0,
    ])
    .unwrap();
    let io = [
        10, 9, 226, 3, 6, 8, 1, 18, 2, 73, 79, 10, 14, 64, 2, 90, 10, 72, 1, 88, 1, 186, 1, 3, 71,
        101, 116, 10, 8, 64, 20, 90, 4, 72, 2, 88, 1,
    ];
    assert_eq!(
        parse_bytes(&io).unwrap().tracks[0].domain(),
        TrackDomain::Other
    );
}

#[test]
fn parses_flows_debug_annotations_and_process_parent_grouping() {
    let trace = Trace {
        packet: vec![
            TracePacket {
                trusted_packet_sequence_id: Some(1),
                interned_data: Some(InternedData {
                    debug_annotation_names: vec![InternedName {
                        iid: Some(7),
                        name: Some("pipeline".to_owned()),
                    }],
                    debug_annotation_string_values: vec![InternedName {
                        iid: Some(9),
                        name: Some("DeferredGBufferPSO".to_owned()),
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            // Slice-less ProcessDescriptor parent
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(100),
                    name: Some("EchoEngine".to_owned()),
                    process: Some(ProcessDescriptor {
                        pid: Some(4242),
                        process_name: Some("EchoEngine".to_owned()),
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            // CPU thread child of Process 100
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(101),
                    parent_uuid: Some(100),
                    name: Some("Render Thread".to_owned()),
                    thread: Some(ThreadDescriptor {
                        pid: Some(4242),
                        tid: Some(1002),
                        thread_name: Some("Render Thread".to_owned()),
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
            // GPU Queue track
            TracePacket {
                track_descriptor: Some(TrackDescriptor {
                    uuid: Some(200),
                    name: Some("Graphics Queue".to_owned()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            // CPU submit slice with flow_id=55 and inline + interned debug annotations
            TracePacket {
                timestamp: Some(1_000),
                trusted_packet_sequence_id: Some(1),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(101),
                    name: Some("SubmitGBuffer".to_owned()),
                    flow_ids: vec![55],
                    debug_annotations: vec![
                        DebugAnnotation {
                            name_iid: Some(7),
                            string_value_iid: Some(9),
                            ..Default::default()
                        },
                        DebugAnnotation {
                            name: Some("draw_calls".to_owned()),
                            uint_value: Some(128),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(1, 1_500, TrackEventType::SliceEnd, Some(101), None),
            // GPU execute slice terminating flow_id=55
            TracePacket {
                timestamp: Some(2_000),
                trusted_packet_sequence_id: Some(1),
                track_event: Some(TrackEvent {
                    event_type: Some(TrackEventType::SliceBegin as i32),
                    track_uuid: Some(200),
                    name: Some("GBuffer".to_owned()),
                    terminating_flow_ids: vec![55],
                    ..Default::default()
                }),
                ..Default::default()
            },
            event(1, 2_800, TrackEventType::SliceEnd, Some(200), None),
        ],
    };

    let session = parse_bytes(&trace.encode_to_vec()).unwrap();
    let proc_track = session
        .tracks
        .iter()
        .find(|t| matches!(t.kind, TrackKind::Process { pid: 4242 }))
        .expect("process track preserved");
    let cpu_track = session
        .tracks
        .iter()
        .find(|t| matches!(t.kind, TrackKind::Thread { tid: 1002 }))
        .expect("thread track exists");
    let gpu_track = session
        .tracks
        .iter()
        .find(|t| matches!(t.kind, TrackKind::GpuQueue { .. }))
        .expect("gpu track exists");
    assert_eq!(cpu_track.parent_id, Some(proc_track.id));

    let anns = cpu_track.annotations_for(0, 0);
    assert_eq!(anns.len(), 2);
    assert_eq!(session.strings.get(anns[0].key_id), Some("pipeline"));
    match anns[0].value {
        AnnotationValue::String(sid) => {
            assert_eq!(session.strings.get(sid), Some("DeferredGBufferPSO"));
        }
        _ => panic!("expected interned string annotation"),
    }
    assert_eq!(session.strings.get(anns[1].key_id), Some("draw_calls"));
    assert_eq!(anns[1].value, AnnotationValue::Uint(128));

    assert_eq!(session.flows.len(), 1);
    let flow = session.flows[0];
    assert_eq!(flow.flow_id, 55);
    assert_eq!(flow.kind, FlowKind::CpuToGpu);
    assert_eq!(flow.src_track_id, cpu_track.id);
    assert_eq!(flow.dst_track_id, gpu_track.id);
    assert_eq!(flow.src_ts_ns, 500);
    assert_eq!(flow.dst_ts_ns, 1_000);
}
