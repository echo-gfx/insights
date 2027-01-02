use criterion::{
    BatchSize, BenchmarkGroup, Criterion, criterion_group, criterion_main, measurement::WallTime,
};
use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_model::{RawSlice, SourceFormat, TraceSession, Track, TrackKind};
use insights_query::SessionAnalysis;
use std::hint::black_box;
use std::sync::Arc;

fn marker_tables(group: &mut BenchmarkGroup<'_, WallTime>, session: &Arc<TraceSession>) {
    group.bench_function("prepare-exact-table", |b| {
        b.iter(|| black_box(SessionAnalysis::prepare_shared(session.clone(), None)))
    });
    group.bench_function("preview-and-upgrade-markers", |b| {
        b.iter(|| {
            let analysis = SessionAnalysis::from_shared(session.clone(), None);
            black_box(analysis.best_markers());
            black_box(analysis.exact_markers())
        })
    });
}

fn session_analysis(c: &mut Criterion) {
    let slice_count = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100_000);
    let session = Arc::new(
        generate(&SyntheticConfig {
            slice_count,
            ..Default::default()
        })
        .expect("generate benchmark session"),
    );
    let mut group = c.benchmark_group(format!("session-analysis-{slice_count}"));
    group.sample_size(10);

    // Preserve the original graph-only benchmark and lazy-view inputs.
    // A ready-to-paint table includes exact percentiles, paths and sorting.
    let preview = || SessionAnalysis::from_shared(session.clone(), None);
    group.bench_function("prepare-markers", |b| b.iter(|| black_box(preview())));
    marker_tables(&mut group, &session);
    group.bench_function("bottom-up-after-markers", |b| {
        b.iter_batched(
            preview,
            |analysis| black_box(analysis.bottom_up()),
            BatchSize::SmallInput,
        )
    });
    group.bench_function("call-tree-after-markers", |b| {
        b.iter_batched(
            preview,
            |analysis| black_box(analysis.call_tree()),
            BatchSize::SmallInput,
        )
    });
    group.bench_function("sample-profile-without-samples", |b| {
        b.iter_batched(
            preview,
            |analysis| black_box(analysis.sample_profile()),
            BatchSize::SmallInput,
        )
    });
    group.finish();

    // Dynamic Tracy labels can produce nearly one distinct row per event.
    // A repeated marker ensures the preview still needs an exact upgrade.
    let mut dynamic = TraceSession::empty();
    dynamic.source_format = SourceFormat::Tracy;
    let name = dynamic.strings.intern("Render");
    let category = dynamic.strings.intern("tracy.cpu");
    let slices = (0..100_000_u64)
        .map(|i| RawSlice {
            start_ns: i * 1_000,
            dur_ns: (i * 17 % 900) + 50,
            depth: 0,
            name_id: dynamic
                .strings
                .intern(format!("RenderPass:{}", i.saturating_sub(100))),
            category_id: category,
            correlation_key: None,
        })
        .collect();
    dynamic.end_ns = 100_000_000;
    dynamic.tracks.push(Track::from_raw_slices(
        0,
        name,
        TrackKind::Thread { tid: 1 },
        None,
        slices,
    ));
    let dynamic = Arc::new(dynamic);
    let mut group = c.benchmark_group("session-analysis-99900-labels");
    group.sample_size(10);
    marker_tables(&mut group, &dynamic);
    group.finish();
}

criterion_group!(benches, session_analysis);
criterion_main!(benches);
