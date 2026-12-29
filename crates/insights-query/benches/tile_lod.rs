use criterion::{Criterion, criterion_group, criterion_main};
use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_query::{query_lane_tile_lod, tile_level_for_ns_per_px, visible_tile_range};
use std::hint::black_box;

fn tile_lod(c: &mut Criterion) {
    let n = std::env::var("INSIGHTS_BENCH_SLICES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let session = generate(&SyntheticConfig {
        slice_count: n,
        ..Default::default()
    })
    .unwrap();
    let end = session.end_ns;
    let level = tile_level_for_ns_per_px((end as f64) / 1280.0);
    let tiles = visible_tile_range(0, end, level);
    let mut group = c.benchmark_group(format!("tile-lod-{n}"));
    group.sample_size(10);
    group.bench_function("overview-tiles", |b| {
        b.iter(|| {
            for track in &session.tracks {
                for (depth, lane) in track.lanes().iter().enumerate() {
                    for tile_idx in tiles.clone() {
                        black_box(query_lane_tile_lod(lane, depth as u16, level, tile_idx));
                    }
                }
            }
        })
    });
    group.finish();
}

criterion_group!(benches, tile_lod);
criterion_main!(benches);
