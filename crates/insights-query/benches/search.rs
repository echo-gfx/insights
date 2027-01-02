use criterion::{Criterion, criterion_group, criterion_main};
use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_query::search_session;
use std::hint::black_box;

fn search(c: &mut Criterion) {
    let n = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let session = generate(&SyntheticConfig {
        slice_count: n,
        ..Default::default()
    })
    .unwrap();
    let mut group = c.benchmark_group(format!("search-{n}"));
    group.sample_size(10);
    group.bench_function("search-render", |b| {
        b.iter(|| black_box(search_session(&session, "render", None, None)))
    });
    group.bench_function("search-miss", |b| {
        b.iter(|| black_box(search_session(&session, "nonexistent_xyz", None, None)))
    });
    group.finish();
}

criterion_group!(benches, search);
criterion_main!(benches);
