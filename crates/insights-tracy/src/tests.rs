use super::*;
use insights_model::{AnnotationValue, SourceFormat};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn unique_temp_path(suffix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "insights-tracy-{}-{nanos}{suffix}",
        std::process::id()
    ))
}

#[test]
fn rejects_invalid_or_missing_tracy_file() {
    let missing = unique_temp_path("-missing.tracy");
    let err = parse_file(&missing).expect_err("missing file must fail");
    assert!(err.to_string().contains("failed to open"));

    let bad = unique_temp_path("-bad.tracy");
    std::fs::write(&bad, b"not a tracy dump").expect("write bad file");
    let err = parse_file(&bad).expect_err("corrupt file must fail");
    let _ = std::fs::remove_file(&bad);
    assert!(err.to_string().contains("not a valid Tracy dump"));
}

#[test]
fn live_worker_cancels_while_waiting_for_a_connection() {
    let cancel = insights_tools::process::CancelToken::new();
    let worker_cancel = cancel.clone();
    let worker = std::thread::spawn(move || {
        stream_live(
            "127.0.0.1",
            1,
            1024 * 1024,
            Duration::from_millis(50),
            worker_cancel,
            |_, _| {},
            |_| {},
        )
    });
    std::thread::sleep(Duration::from_millis(100));
    cancel.cancel();
    assert!(worker.join().unwrap().is_ok());
}

#[test]
fn round_trips_real_compressed_tracy_capture() {
    let path = unique_temp_path("-sample.tracy");
    write_sample_file(&path).expect("write genuine Tracy capture via upstream FileWrite");

    let session = parse_file(&path).expect("parse genuine Tracy capture via TracyWorker");
    let _ = std::fs::remove_file(&path);

    assert_eq!(session.source_format, SourceFormat::Tracy);
    assert_eq!(session.device.name.as_deref(), Some("EchoEngine"));
    assert_eq!(session.start_ns, 0);
    // The final plot point belongs to the capture's half-open time range.
    assert_eq!(session.end_ns, 4_500_001);
    // The upstream import helper provides only its two initial sentinels.
    assert!(session.frames.is_empty());
    assert_eq!(session.tracks.len(), 2);
    assert_eq!(session.total_slice_count(), 4);

    let main_track = session
        .tracks
        .iter()
        .find(|t| {
            session
                .strings
                .get(t.name_id)
                .is_some_and(|name| name.contains("MainThread"))
        })
        .expect("MainThread track present");
    assert_eq!(main_track.depth_count(), 2);
    let main_lanes = main_track.lanes();
    assert_eq!(main_lanes[0].len(), 1);
    assert_eq!(main_lanes[0].dur_ns(0), 3_500_000);
    assert_eq!(main_lanes[1].len(), 2);

    let shadow_slice_idx = (0..main_lanes[1].len())
        .find(|&i| session.strings.get(main_lanes[1].name_id(i)) == Some("ShadowPass"))
        .expect("ShadowPass slice present");
    assert_eq!(main_lanes[1].dur_ns(shadow_slice_idx), 1_200_000);
    let anns = main_track.annotations_for(1, shadow_slice_idx);
    assert!(
        anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("text")
                && matches!(a.value, AnnotationValue::String(id) if session.strings.get(id) == Some("cascades=4"))
        }),
        "expected zone text annotation on ShadowPass"
    );
    assert!(
        anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("source")
                && matches!(a.value, AnnotationValue::String(id) if session.strings.get(id) == Some("src/shadow.cpp:88"))
        }),
        "expected source file:line annotation on ShadowPass"
    );

    assert_eq!(session.counters.len(), 2);
    let vram = session
        .counters
        .iter()
        .find(|c| c.name == "VRAM Usage")
        .expect("VRAM Usage plot");
    assert_eq!(vram.unit.as_deref(), Some("bytes"));
    assert_eq!(vram.len(), 2);
    let last_plot_ns = *vram.timestamps().last().unwrap();
    assert_eq!(last_plot_ns, 4_500_000);
    assert!(last_plot_ns < session.end_ns);
}

fn frame_zstd_tracy(raw: &[u8]) -> Vec<u8> {
    // SAFETY: `zstd_sys` is a direct dependency; buffer capacity comes from `ZSTD_compressBound`.
    let bound = unsafe { zstd_sys::ZSTD_compressBound(raw.len()) };
    let mut compressed = vec![0_u8; bound];
    let written = unsafe {
        zstd_sys::ZSTD_compress(
            compressed.as_mut_ptr().cast(),
            compressed.len(),
            raw.as_ptr().cast(),
            raw.len(),
            1,
        )
    };
    assert_eq!(
        unsafe { zstd_sys::ZSTD_isError(written) },
        0,
        "ZSTD_compress failed"
    );
    compressed.truncate(written);

    let mut framed = Vec::with_capacity(8 + compressed.len());
    framed.extend_from_slice(b"tZst");
    framed.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    framed.extend_from_slice(&compressed);
    framed
}

#[test]
fn rejects_malformed_tracy_header_with_oversized_string_without_crash() {
    // Construct a Zstd-framed Tracy capture (version 0.11.1) whose `captureName`
    // length is 2048 (>= 1024) to verify the build-time bounds patch fires cleanly.
    let mut raw = Vec::new();
    raw.extend_from_slice(b"tracy"); // FileHeader magic
    raw.extend_from_slice(&[0, 11, 1]); // Version 0.11.1
    raw.extend_from_slice(&0_i64.to_le_bytes()); // m_delay
    // Read8: resolution(8), timerMul(8), lastTime(8), frameOffset(8), pid(8), samplingPeriod(8), cpuArch(1), cpuId(4)
    raw.extend_from_slice(&[0_u8; 8 * 6 + 1 + 4]);
    raw.extend_from_slice(&[0_u8; 12]); // cpuManufacturer[12]
    raw.push(0); // m_onDemand
    raw.extend_from_slice(&2048_u64.to_le_bytes()); // oversized captureName length
    raw.extend_from_slice(&vec![b'A'; 2048]);

    let framed = frame_zstd_tracy(&raw);

    let path = unique_temp_path("-oversized-name.tracy");
    std::fs::write(&path, &framed).unwrap();
    let err = parse_file(&path).expect_err("oversized Tracy captureName must fail cleanly");
    let _ = std::fs::remove_file(&path);
    assert!(
        err.to_string().contains("exceeds 1024 bytes"),
        "unexpected error: {err}"
    );
}

#[test]
fn reports_version_mismatch_for_future_tracy_version() {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"tracy");
    raw.extend_from_slice(&[0, 99, 0]); // Future version 0.99.0

    let framed = frame_zstd_tracy(&raw);

    let path = unique_temp_path("-future-ver.tracy");
    std::fs::write(&path, &framed).unwrap();
    let err = parse_file(&path).expect_err("future version must fail with VersionMismatch");
    let _ = std::fs::remove_file(&path);
    assert!(
        matches!(err, TracyError::VersionMismatch(_)),
        "expected VersionMismatch, got: {err:?}"
    );
}
