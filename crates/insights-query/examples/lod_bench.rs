use std::time::Instant;

use insights_ingest::synthetic::{SyntheticConfig, generate};
use insights_query::query_lod;

fn main() {
    let session = generate(&SyntheticConfig {
        slice_count: 4_000_000,
        ..SyntheticConfig::default()
    })
    .expect("generate benchmark session");
    let track = &session.tracks[2];
    let mut samples = Vec::with_capacity(10);

    for _ in 0..10 {
        let started = Instant::now();
        let primitives = query_lod(track, session.start_ns, session.end_ns, 1200);
        samples.push(started.elapsed());
        assert!(primitives.len() <= 1200 * track.depth_count().max(1));
    }

    let best = samples.iter().min().copied().expect("timing samples exist");
    let mean = samples
        .iter()
        .map(|sample| sample.as_secs_f64())
        .sum::<f64>()
        / samples.len() as f64;
    println!(
        "1M slices on queried track ({} depth lanes): best query {:.3} ms, mean {:.3} ms, 1200px viewport",
        track.depth_count(),
        best.as_secs_f64() * 1_000.0,
        mean * 1_000.0
    );
}
