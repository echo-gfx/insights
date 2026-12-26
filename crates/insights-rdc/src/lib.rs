//! Native RenderDoc (`.rdc`) header reader, isolated dual-backend replay runner,
//! disk cache, and factual [`TraceSession`] converter.

pub mod cache;
pub mod convert;
pub mod header;
pub mod replay;

use std::path::Path;

use anyhow::Result;
use insights_model::{SourceFormat, TraceSession};

pub use convert::{NO_TIMING_WARNING, SEQUENTIAL_TIMING_WARNING, to_trace_session};
pub use header::{
    HeaderFingerprint, RdcError, RdcMetadata, fingerprint_path, scan_bytes, scan_path, thumbnail,
};
pub use replay::{
    BackendStatus, CounterDefinition, REPLAY_SCHEMA_VERSION, ReplayAction, ReplayBackend,
    ReplayCapture, ReplayOptions, backend_status, discover_backend, is_cancelled, replay_capture,
    replay_with_options,
};

/// Open an `.rdc` capture as a [`TraceSession`] with default options.
///
/// Validates the binary `RDOC` header strictly, then attempts RenderDoc replay
/// (preferring headless Python `renderdoc` and falling back to installed `qrenderdoc`).
/// If replay is unavailable or fails, degrades gracefully to a header-only session
/// with a clear diagnostic warning.
pub fn parse_file(path: &Path) -> Result<TraceSession> {
    open_session(path, &ReplayOptions::default())
}

/// Open an `.rdc` capture with explicit replay/cache options and graceful fallback.
pub fn open_session(path: &Path, options: &ReplayOptions) -> Result<TraceSession> {
    scan_path(path)?;
    match replay_with_options(path, options) {
        Ok((capture, fp)) => Ok(to_trace_session(&capture, &fp.metadata)),
        Err(err) if replay::is_cancelled(&err) => Err(err),
        Err(err) => Ok(header_only_fallback(&err)),
    }
}

/// Open an `.rdc` capture strictly, returning an error if replay fails.
pub fn open_session_strict(path: &Path, options: &ReplayOptions) -> Result<TraceSession> {
    let (capture, fp) = replay_with_options(path, options)?;
    Ok(to_trace_session(&capture, &fp.metadata))
}

fn header_only_fallback(err: &anyhow::Error) -> TraceSession {
    let mut session = TraceSession::empty();
    session.source_format = SourceFormat::RenderDoc;
    session.warnings.push(format!(
        "RenderDoc replay unavailable ({err:#}). Showing header only; install RenderDoc or configure INSIGHTS_RENDERDOC_PYTHON for GPU timings."
    ));
    session
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_rdc_bytes() -> Vec<u8> {
        let mut bytes = b"RDOC\0\0\0\0".to_vec();
        bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
        bytes.extend_from_slice(&32_u32.to_le_bytes());
        let mut version = [0_u8; 16];
        version[..5].copy_from_slice(b"v1.34");
        bytes.extend_from_slice(&version);
        bytes
    }

    #[test]
    fn converts_timed_replay_into_nested_gpu_track_with_eid_and_counters() {
        let mut c1 = BTreeMap::new();
        c1.insert("PSInvocations".to_owned(), 1024.0);
        let capture = ReplayCapture {
            schema_version: REPLAY_SCHEMA_VERSION,
            api: Some("Vulkan".into()),
            gpu: Some("AMD".into()),
            driver: Some("Vulkan".into()),
            resolution: Some("1920x1080".into()),
            timing_available: true,
            counters: vec![CounterDefinition {
                name: "PSInvocations".into(),
                unit: Some("count".into()),
            }],
            actions: vec![
                ReplayAction {
                    event: 10,
                    parent: None,
                    name: "GBuffer".into(),
                    flags: "PushMarker".into(),
                    category: "Marker".into(),
                    draw_index_count: 0,
                    instances: 0,
                    dispatch: None,
                    gpu_ns: None,
                    counters: BTreeMap::new(),
                },
                ReplayAction {
                    event: 11,
                    parent: Some(10),
                    name: "vkCmdDrawIndexed(36)".into(),
                    flags: "Drawcall | Indexed".into(),
                    category: "Draw".into(),
                    draw_index_count: 36,
                    instances: 2,
                    dispatch: None,
                    gpu_ns: Some(250_000),
                    counters: c1,
                },
                ReplayAction {
                    event: 12,
                    parent: Some(10),
                    name: "vkCmdDispatch(8, 8, 1)".into(),
                    flags: "Dispatch".into(),
                    category: "Dispatch".into(),
                    draw_index_count: 0,
                    instances: 0,
                    dispatch: Some([8, 8, 1]),
                    gpu_ns: Some(150_000),
                    counters: BTreeMap::new(),
                },
            ],
        };
        let header = scan_bytes(&sample_rdc_bytes()).unwrap();
        let session = to_trace_session(&capture, &header);

        assert_eq!(session.source_format, SourceFormat::RenderDoc);
        assert_eq!(session.end_ns, 400_000);
        assert_eq!(session.frames.len(), 1);
        assert_eq!(session.frames[0].duration_ns(), 400_000);
        assert_eq!(session.metadata.backend.as_deref(), Some("Vulkan"));
        assert_eq!(session.metadata.resolution.as_deref(), Some("1920x1080"));
        assert_eq!(session.warnings, vec![SEQUENTIAL_TIMING_WARNING]);

        let track = &session.tracks[0];
        assert_eq!(track.lanes.len(), 2);
        assert_eq!(track.lanes[0].slices.len(), 1);
        assert_eq!(track.lanes[0].slices[0].dur_ns, 400_000);
        assert_eq!(track.lanes[1].slices.len(), 2);
        assert_eq!(track.lanes[1].slices[0].start_ns, 0);
        assert_eq!(track.lanes[1].slices[0].dur_ns, 250_000);
        assert_eq!(track.lanes[1].slices[1].start_ns, 250_000);
        assert_eq!(track.lanes[1].slices[1].dur_ns, 150_000);

        // Verify EID and Draw/Dispatch annotations
        let draw_anns = track.annotations_for(1, 0);
        assert!(draw_anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("rdc.event_id")
                && a.value == insights_model::AnnotationValue::Uint(11)
        }));
        assert!(draw_anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("draw.indices")
                && a.value == insights_model::AnnotationValue::Uint(36)
        }));
        let disp_anns = track.annotations_for(1, 1);
        assert!(disp_anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("dispatch.dim")
                && matches!(a.value, insights_model::AnnotationValue::String(id) if session.strings.get(id) == Some("8x8x1"))
        }));

        assert_eq!(session.counters.len(), 1);
        assert_eq!(session.counters[0].name, "PSInvocations");
        assert_eq!(session.counters[0].samples[0].value, 1024.0);
    }

    #[test]
    fn converts_untimed_replay_honestly_without_fabricating_durations() {
        let capture = ReplayCapture {
            schema_version: REPLAY_SCHEMA_VERSION,
            api: Some("Vulkan".into()),
            gpu: None,
            driver: None,
            resolution: None,
            timing_available: false,
            counters: Vec::new(),
            actions: vec![
                ReplayAction {
                    event: 1,
                    parent: None,
                    name: "Pass".into(),
                    flags: "PushMarker".into(),
                    category: "Marker".into(),
                    draw_index_count: 0,
                    instances: 0,
                    dispatch: None,
                    gpu_ns: Some(999), // Must be ignored when timing_available == false
                    counters: BTreeMap::new(),
                },
                ReplayAction {
                    event: 2,
                    parent: Some(1),
                    name: "Draw".into(),
                    flags: "Drawcall".into(),
                    category: "Draw".into(),
                    draw_index_count: 3,
                    instances: 1,
                    dispatch: None,
                    gpu_ns: None,
                    counters: BTreeMap::new(),
                },
            ],
        };
        let header = scan_bytes(&sample_rdc_bytes()).unwrap();
        let session = to_trace_session(&capture, &header);

        assert!(session.frames.is_empty());
        assert_eq!(session.end_ns, 0);
        assert_eq!(session.metadata.driver, None);
        assert_eq!(session.warnings, vec![NO_TIMING_WARNING]);
        assert_eq!(session.tracks[0].slice_count(), 2);
        assert_eq!(session.tracks[0].lanes[0].slices[0].dur_ns, 0);
        assert_eq!(session.tracks[0].lanes[1].slices[0].dur_ns, 0);
    }

    #[test]
    fn zero_duration_siblings_before_timed_draw_stay_on_same_depth() {
        let capture = ReplayCapture {
            schema_version: REPLAY_SCHEMA_VERSION,
            api: Some("Vulkan".into()),
            gpu: None,
            driver: Some("Vulkan".into()),
            resolution: None,
            timing_available: true,
            counters: Vec::new(),
            actions: vec![
                ReplayAction {
                    event: 2,
                    parent: None,
                    name: "vkBeginCommandBuffer".into(),
                    flags: "BeginPass".into(),
                    category: "RenderPass".into(),
                    draw_index_count: 0,
                    instances: 0,
                    dispatch: None,
                    gpu_ns: None,
                    counters: BTreeMap::new(),
                },
                ReplayAction {
                    event: 8,
                    parent: None,
                    name: "vkCmdDraw()".into(),
                    flags: "Drawcall".into(),
                    category: "Draw".into(),
                    draw_index_count: 3,
                    instances: 1,
                    dispatch: None,
                    gpu_ns: Some(450_000),
                    counters: BTreeMap::new(),
                },
            ],
        };
        let header = scan_bytes(&sample_rdc_bytes()).unwrap();
        let session = to_trace_session(&capture, &header);

        assert_eq!(session.tracks[0].lanes.len(), 1);
        assert_eq!(session.tracks[0].lanes[0].slices.len(), 2);
        assert_eq!(session.tracks[0].lanes[0].slices[0].dur_ns, 0);
        assert_eq!(session.tracks[0].lanes[0].slices[1].dur_ns, 450_000);
    }

    #[test]
    fn deeply_nested_actions_convert_iteratively_without_stack_overflow() {
        let depth_count = 4_000_u32;
        let actions = (1..=depth_count)
            .map(|eid| ReplayAction {
                event: eid,
                parent: (eid > 1).then_some(eid - 1),
                name: format!("Marker {eid}"),
                flags: "PushMarker".into(),
                category: "Marker".into(),
                draw_index_count: 0,
                instances: 0,
                dispatch: None,
                gpu_ns: (eid == depth_count).then_some(1_000),
                counters: BTreeMap::new(),
            })
            .collect();
        let capture = ReplayCapture {
            schema_version: REPLAY_SCHEMA_VERSION,
            api: Some("Vulkan".into()),
            gpu: None,
            driver: None,
            resolution: None,
            timing_available: true,
            counters: Vec::new(),
            actions,
        };
        let header = scan_bytes(&sample_rdc_bytes()).unwrap();
        let session = to_trace_session(&capture, &header);

        assert_eq!(session.tracks[0].lanes.len(), depth_count as usize);
        assert_eq!(session.tracks[0].lanes[0].slices[0].dur_ns, 1_000);
        assert_eq!(session.end_ns, 1_000);
    }
}
