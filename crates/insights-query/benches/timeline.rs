//! Set INSIGHTS_BENCH_SLICES for the dedicated million / ten-million slice runs.
use criterion::{Criterion, criterion_group, criterion_main};
use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_query::{diff_summaries, query_lod, summarize_markers, summarize_markers_in_range};
use std::hint::black_box;

fn timeline(c: &mut Criterion) {
    let n = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let session = generate(&SyntheticConfig {
        slice_count: n,
        ..Default::default()
    })
    .unwrap();
    let summaries = summarize_markers(&session);
    let end = session.end_ns;
    let mut group = c.benchmark_group(format!("timeline-{n}"));
    group.sample_size(10);
    for (name, duration) in [("overview", end), ("three-frames", end / 40)] {
        group.bench_function(name, |b| {
            b.iter(|| {
                for track in &session.tracks {
                    black_box(query_lod(track, 0, duration, 1280));
                }
            })
        });
    }
    group.bench_function("range", |b| {
        b.iter(|| summarize_markers_in_range(&session, Some((0, end / 40)), None))
    });
    group.bench_function("compare-cached", |b| {
        b.iter(|| diff_summaries(&summaries, &summaries))
    });
    group.finish();
}
criterion_group!(benches, timeline);
criterion_main!(benches);
