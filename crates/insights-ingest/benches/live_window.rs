use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use insights_ingest::jfr::parse_live_lines;
use insights_ingest::live::{
    LIVE_SOURCE_WINDOW_BUDGET_BYTES, LiveSessionWindow, LiveSource, LiveState, LiveUpdate,
};
use insights_model::{RawSlice, SourceFormat, StringPool, TraceSession, Track, TrackKind};
use std::hint::black_box;

fn live_session(slice_count: usize) -> TraceSession {
    let mut strings = StringPool::default();
    let category = strings.intern("cpu");
    let name = strings.intern("Tick");
    let per_track = slice_count.div_ceil(4);
    let tracks = (0..4)
        .map(|track_id| {
            let slices = (0..per_track)
                .map(|index| RawSlice {
                    start_ns: (index * 1_000) as u64,
                    dur_ns: 500,
                    depth: 0,
                    name_id: name,
                    category_id: category,
                    correlation_key: None,
                })
                .collect();
            Track::from_raw_slices(
                track_id as u32,
                name,
                TrackKind::Thread {
                    tid: track_id as u64,
                },
                None,
                slices,
            )
        })
        .collect();
    TraceSession {
        source_format: SourceFormat::Tracy,
        start_ns: 0,
        end_ns: (per_track * 1_000) as u64,
        strings,
        tracks,
        ..TraceSession::empty()
    }
}

fn update(segment_id: u64, session: TraceSession) -> LiveUpdate {
    LiveUpdate {
        source: LiveSource::Tracy,
        segment_id,
        session,
        state: LiveState::Streaming,
        message: None,
    }
}

fn jfr_batch(count: u64, late: bool) -> TraceSession {
    // The late sleep starts before two prior batches on a different thread.
    let wait = late.then(|| {
        serde_json::json!({
            "type": "jdk.ThreadSleep",
            "values": {
                "startTime": "2026-01-01T00:00:00Z", "duration": "PT1.301S",
                "eventThread": { "javaThreadId": 2, "javaName": "Worker" }
            }
        })
        .to_string()
    });
    let events = (0..count).map(|i| {
        let ms = i * 5 + if late { 1300 } else { 0 };
        let start = format!("2026-01-01T00:{:02}:{:02}.{:03}Z", ms / 60_000, ms / 1000 % 60, ms % 1000);
        serde_json::json!({
            "type": "jdk.ThreadSleep",
            "values": {
                "startTime": start, "duration": "PT0.001S", "time": "PT0.001S",
                "eventThread": { "javaThreadId": 1, "javaName": "Render", "osThreadId": 22 },
                "stackTrace": { "frames": [ { "method": { "type": { "name": "app/Job" }, "name": "run" } } ] }
            }
        }).to_string()
    });
    parse_live_lines(wait.into_iter().chain(events))
        .unwrap()
        .unwrap()
}

fn live_window(c: &mut Criterion) {
    let slice_count = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100_000);
    let session = live_session(slice_count);
    let bytes = session.estimated_memory_bytes().saturating_mul(8).max(1);
    let mut group = c.benchmark_group(format!("live-window-{slice_count}"));
    group.sample_size(10);

    group.bench_function("active-segment-update-and-snapshot", |b| {
        b.iter_batched(
            || session.clone(),
            |snapshot| {
                let mut window = LiveSessionWindow::new(LiveSource::Tracy, bytes);
                assert!(window.push(update(0, snapshot)));
                black_box(window.snapshot())
            },
            BatchSize::SmallInput,
        )
    });
    group.bench_function("retained-segment-materialization", |b| {
        b.iter_batched(
            || {
                let mut window = LiveSessionWindow::new(LiveSource::Tracy, bytes);
                for segment_id in 0..4 {
                    assert!(window.push(update(segment_id, session.clone())));
                }
                window
            },
            |window| black_box(window.snapshot()),
            BatchSize::SmallInput,
        )
    });
    group.finish();

    // Hold event count and annotation payload constant as the stream fragments.
    let mut group = c.benchmark_group("jfr-window-120000");
    group.sample_size(10);
    for (segments, late) in [(4, false), (480, false), (4_800, false), (1_200, true)] {
        let count = 120_000 / segments;
        let template = jfr_batch(count, false);
        let delayed = late.then(|| jfr_batch(count, true));
        let mut window = LiveSessionWindow::new(LiveSource::Jfr, LIVE_SOURCE_WINDOW_BUDGET_BYTES);
        for id in 0..segments {
            let delayed = delayed.as_ref().filter(|_| id % 10 == 9);
            let mut session = delayed.unwrap_or(&template).clone();
            let shift = if delayed.is_some() { 1_300_000_000 } else { 0 };
            *session.metadata.clock_origin_ns.as_mut().unwrap() += id * count * 5_000_000 - shift;
            assert!(window.push(LiveUpdate {
                source: LiveSource::Jfr,
                ..update(id, session)
            }));
        }
        let waits = if late { segments as usize / 10 } else { 0 };
        assert_eq!(
            window.snapshot().unwrap().total_slice_count(),
            120_000 + waits
        );
        let suffix = if late { "-late-sleeps" } else { "" };
        group.bench_function(format!("{segments}-segments{suffix}"), |b| {
            b.iter(|| black_box(window.snapshot()))
        });
    }
    group.finish();
}

criterion_group!(benches, live_window);
criterion_main!(benches);
