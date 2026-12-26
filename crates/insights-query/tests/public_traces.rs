//! Independent producer fixtures are fetched explicitly by scripts/check-captures.sh.
use insights_ingest::{
    manifest, open,
    tabular::{self, Columns},
};
use insights_query::comparison::context_warnings;
use insights_query::detect_gpu_bubbles;

#[test]
#[ignore = "requires INSIGHTS_SAMPLE_DIR from scripts/check-captures.sh"]
fn external_captures() {
    let dir = std::path::PathBuf::from(std::env::var_os("INSIGHTS_SAMPLE_DIR").unwrap());
    let example = |name: &str| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name);
        let mut m = manifest::load(&path).unwrap();
        let asset = &mut m.assets[0];
        asset.path = dir
            .join(asset.path.file_name().unwrap())
            .canonicalize()
            .unwrap();
        manifest::assemble(&path, m).unwrap().session
    };
    // PresentMon's ETL gold exports contain ten streams. The preview
    // selects DWM. Validate a real application independently by PID.
    for (file, count, duration, p95) in [
        ("pm.csv", 18, 259_251_500, 16_880_800),
        ("pm_v1.csv", 19, 275_831_000, 16_880_800),
        ("pm_v2.csv", 18, 273_624_600, 16_750_800),
    ] {
        let path = dir.join(file);
        let preview = open(&path).unwrap().session;
        assert!(preview.metadata.ambiguous_stream);
        assert!(!context_warnings(&preview, &preview).is_empty());
        let game = tabular::csv(
            std::fs::File::open(&path).unwrap(),
            &Columns {
                process: Some("10792".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!game.metadata.ambiguous_stream);
        assert_eq!(game.frames.len(), count);
        assert_eq!(game.end_ns, duration);
        assert_eq!(
            insights_query::analysis::frame_stats(&game.frames, 16_666_667)
                .unwrap()
                .p95_ns,
            p95
        );
        assert!(context_warnings(&game, &game).is_empty());
    }
    let presenter = example("presentmon.manifest.json");
    assert_eq!(presenter.frames.len(), 18);
    assert!(!presenter.metadata.ambiguous_stream);
    let s = open(&dir.join("gpu_render_stages.pftrace"))
        .unwrap()
        .session;
    // These two producers reuse GPU and queue IDs on separate sequences.
    assert_eq!(s.frames.len(), 1604);
    assert!(s.metadata.ambiguous_stream);
    assert!(!context_warnings(&s, &s).is_empty());
    let scoped = example("vkcube.manifest.json");
    assert_eq!(
        scoped.metadata.track_prefix.as_deref(),
        Some("vkcube-render0-")
    );
    assert!(!scoped.metadata.ambiguous_stream);
    assert_eq!(scoped.tracks.len(), 6);
    assert_eq!(scoped.total_slice_count(), 3220);
    assert!(scoped.tracks.iter().all(|t| {
        scoped
            .strings
            .get(t.name_id)
            .unwrap()
            .starts_with("vkcube-render0-")
    }));
    // Independently queried via Trace Processor v60.0 gpu_slice + track.
    let frames = insights_query::analysis::frame_stats(&scoped.frames, 16_666_667).unwrap();
    assert_eq!(frames.count, 459);
    assert_eq!(
        scoped.frames.iter().map(|f| f.duration_ns()).sum::<u64>(),
        7_667_943_691
    );
    assert_eq!(frames.p95_ns, 18_755_364);
    assert_eq!(frames.worst_ns, 35_013_802);
    assert!(context_warnings(&scoped, &scoped).is_empty());
    // Official Trace Processor v60.0 decodes all completed slices (including DRM/Vulkan/thread tracks).
    assert_eq!(s.total_slice_count(), 148_041);
    let gpu = detect_gpu_bubbles(&s, None, 100_000);
    assert!(gpu.total_active_ns > 0);
    assert!(gpu.total_bubble_ns + gpu.total_active_ns <= s.end_ns);
    println!(
        "{} frames, {} ns coverage, {} ns gaps / {} ns",
        s.frames.len(),
        gpu.total_active_ns,
        gpu.total_bubble_ns,
        s.end_ns
    );
    for (file, name, duration) in [
        ("radv_gfx12_decode.rgp", "GFX1201", 30400),
        ("radv_rdna2_vkcube.rgp", "NAVI22", 84400),
    ] {
        let s = open(&dir.join(file)).unwrap().session;
        assert_eq!(s.device.name.as_deref(), Some(name));
        assert_eq!(s.tracks[0].lanes[0].slices[0].dur_ns, duration);
        assert!(s.frames.is_empty());
    }
}
