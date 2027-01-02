use criterion::{Criterion, criterion_group, criterion_main};
use insights_model::{
    CallStackTable, RawSample, SampleKind, SampleLane, StringPool, TraceSession, Track, TrackKind,
};
use insights_query::summarize_sample_profile;
use std::hint::black_box;

fn build_sampled_session(sample_count: usize) -> TraceSession {
    let mut strings = StringPool::default();
    let mut stacks = CallStackTable::default();
    let track_name = strings.intern("Render · CPU samples/1");
    let root = strings.intern("App::main");
    let mid_names: Vec<_> = (0..16)
        .map(|i| strings.intern(format!("Engine::stage_{i}")))
        .collect();
    let leaf_names: Vec<_> = (0..64)
        .map(|i| strings.intern(format!("System::leaf_{i}")))
        .collect();
    let stack_ids: Vec<_> = (0..64)
        .map(|i| {
            stacks
                .intern_stack([root, mid_names[i % mid_names.len()], leaf_names[i]])
                .unwrap()
        })
        .collect();
    let raw: Vec<_> = (0..sample_count)
        .map(|i| RawSample {
            timestamp_ns: (i as u64) * 1_000,
            stack_id: stack_ids[i % stack_ids.len()],
            weight: 1,
        })
        .collect();
    let lane = SampleLane::from_raw(raw, Vec::new());
    let track = Track::from_samples(
        0,
        track_name,
        TrackKind::Thread { tid: 1 },
        None,
        SampleKind::Cpu,
        lane,
    );
    TraceSession {
        strings,
        stacks,
        tracks: vec![track],
        end_ns: (sample_count as u64) * 1_000,
        ..TraceSession::empty()
    }
}

fn sampling(c: &mut Criterion) {
    let n = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let session = build_sampled_session(n);
    let mut group = c.benchmark_group(format!("sampling-{n}"));
    group.sample_size(10);
    group.bench_function("summarize-profile", |b| {
        b.iter(|| black_box(summarize_sample_profile(&session)))
    });
    group.finish();
}

criterion_group!(benches, sampling);
criterion_main!(benches);
