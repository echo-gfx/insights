//! Perfetto `.pftrace` / `.pftrace.gz` / `.perfetto-trace` / `.pb` ingestion backed by
//! Google's official `trace_processor_shell` (with fingerprinted SQLite caching).

mod frames;
mod sql;

use std::path::Path;

use insights_model::TraceSession;
use rustc_hash::FxHashSet;

pub(crate) use frames::detect_frames;

/// Open a Perfetto capture using official `trace_processor_shell` (cached when `use_cache` is true).
pub fn read_with_options(path: &Path, use_cache: bool) -> anyhow::Result<TraceSession> {
    let mut s = sql::read_via_trace_processor(path, use_cache)?;
    detect_frames(&mut s);
    Ok(s)
}

/// Restrict a system capture to the named producer's tracks. Preserve the
/// original time origin and track IDs so external correlation stays valid.
pub(crate) fn read_filtered_with_options(
    path: &Path,
    prefix: &str,
    use_cache: bool,
) -> anyhow::Result<TraceSession> {
    anyhow::ensure!(!prefix.trim().is_empty(), "empty Perfetto track prefix");
    let mut s = sql::read_via_trace_processor(path, use_cache)?;
    apply_track_prefix_filter(&mut s, prefix)?;
    Ok(s)
}

fn apply_track_prefix_filter(s: &mut TraceSession, prefix: &str) -> anyhow::Result<()> {
    s.tracks.retain(|t| {
        s.strings
            .get(t.name_id)
            .is_some_and(|name| name.starts_with(prefix))
    });
    anyhow::ensure!(
        s.tracks.iter().any(|t| !t.lanes().is_empty()),
        "no timed Perfetto tracks matching {prefix:?}"
    );
    let ids: FxHashSet<_> = s.tracks.iter().map(|t| t.id).collect();
    for t in &mut s.tracks {
        t.parent_id = t.parent_id.filter(|id| ids.contains(id));
    }
    s.flows
        .retain(|f| ids.contains(&f.src_track_id) && ids.contains(&f.dst_track_id));
    // CounterTrack stores no producer ID. Never silently attribute global
    // sensor or driver measurements to a single filtered application.
    if !s.counters.is_empty() {
        s.counters.clear();
        s.warnings
            .push("Excluded counters without producer IDs from the filtered trace.".into());
    }
    s.metadata.track_prefix = Some(prefix.to_owned());
    detect_frames(s);
    Ok(())
}

/// Inspect an `anyhow::Error` chain to detect whether ingestion failed specifically because
/// `trace_processor_shell` is not installed yet (used by CLI/GUI download prompts).
pub fn is_missing_trace_processor(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.is::<insights_tools::trace_processor::TraceProcessorMissing>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{AnnotationValue, SourceFormat, TrackDomain};
    use rusqlite::Connection;
    use std::fs;

    fn build_sample_exported_sqlite(path: &Path) {
        let db = Connection::open(path).unwrap();
        db.execute_batch(
            "CREATE TABLE process(upid INTEGER, pid INTEGER, name TEXT);
             INSERT INTO process VALUES(1, 100, 'game');
             CREATE TABLE thread(utid INTEGER, tid INTEGER, name TEXT, upid INTEGER);
             INSERT INTO thread VALUES(1, 42, 'Render Thread', 1);
             CREATE TABLE args(arg_set_id INTEGER, key TEXT, int_value INTEGER, real_value REAL, string_value TEXT, value_type TEXT);
             INSERT INTO args VALUES
               (10, 'utid', 1, NULL, NULL, 'int'),
               (20, 'gpu', 0, NULL, NULL, 'int'),
               (30, 'unit_name', NULL, NULL, 'MHz', 'string'),
               (40, 'debug.draw_calls', 128, NULL, NULL, 'uint'),
               (40, 'debug.pass', NULL, NULL, 'Shadow', 'string');
             CREATE TABLE track(id INTEGER, name TEXT, type TEXT, parent_id INTEGER, dimension_arg_set_id INTEGER, source_arg_set_id INTEGER);
             INSERT INTO track VALUES
               (1, NULL, 'thread_execution', NULL, 10, NULL),
               (2, 'app-A-01-frame', 'gpu_render_stage', NULL, 20, NULL),
               (3, 'app-B-01-frame', 'gpu_render_stage', NULL, 20, NULL),
               (4, 'GPU Clock', 'gpu_counter', NULL, NULL, 30);
             CREATE TABLE slice(id INTEGER, track_id INTEGER, ts INTEGER, dur INTEGER, depth INTEGER, name TEXT, category TEXT, arg_set_id INTEGER);
             INSERT INTO slice VALUES
               (1, 1, 1000, 500, 0, 'QueueSubmit', 'vulkan', 40),
               (2, 2, 2000, 8000, 0, 'frame', 'gpu', NULL),
               (3, 2, 12000, 8000, 0, 'frame', 'gpu', NULL),
               (4, 3, 2500, 7000, 0, 'frame', 'gpu', NULL),
               (5, 3, 12500, 7500, 0, 'frame', 'gpu', NULL);
             CREATE TABLE flow(slice_out INTEGER, slice_in INTEGER);
             INSERT INTO flow VALUES(1, 2);
             CREATE TABLE counter(track_id INTEGER, ts INTEGER, value REAL);
             INSERT INTO counter VALUES(4, 1000, 2100.0), (4, 12000, 2250.0);",
        )
        .unwrap();
    }

    #[test]
    fn present_points_include_the_origin_and_last_observation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.sqlite");
        build_sample_exported_sqlite(&path);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "DELETE FROM counter;
             DELETE FROM slice WHERE track_id != 2;
             UPDATE slice SET name='Present', dur=0;",
            )
            .unwrap();
        let mut session = sql::read_exported_sqlite(&path).unwrap();
        detect_frames(&mut session);
        assert_eq!(session.end_ns, 10_001);
        assert_eq!(session.metadata.warmup_frames, 1);
        assert_eq!(session.frames[1].start_ns, 0);
        assert_eq!(session.frames[1].duration_ns(), 10_000);
        assert_eq!(session.tracks[0].slice(0, 1).unwrap().dur_ns, 0);
    }

    #[test]
    fn filtered_frames_ignore_present_intervals_from_other_producers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("filtered.sqlite");
        build_sample_exported_sqlite(&path);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE slice SET name='vkQueuePresentKHR' WHERE track_id=2;
             DELETE FROM slice WHERE id=5;",
            )
            .unwrap();
        let mut session = sql::read_exported_sqlite(&path).unwrap();
        apply_track_prefix_filter(&mut session, "app-B-").unwrap();
        assert_eq!(
            session.metadata.frame_source.as_deref(),
            Some("explicit_slice")
        );
        assert_eq!(session.metadata.warmup_frames, 0);
        assert_eq!(session.frames.len(), 1);
        assert_eq!(session.frames[0].duration_ns(), 7_000);
    }

    #[test]
    fn maps_exported_sqlite_tracks_annotations_flows_counters_and_filter() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("exported.sqlite");
        build_sample_exported_sqlite(&db_path);

        let mut session = sql::read_exported_sqlite(&db_path).unwrap();
        detect_frames(&mut session);
        assert_eq!(session.source_format, SourceFormat::Perfetto);
        assert_eq!(session.tracks.len(), 3);
        assert_eq!(session.total_slice_count(), 5);
        assert_eq!(session.flows.len(), 1);
        assert_eq!(session.counters.len(), 1);
        assert_eq!(session.counters[0].unit.as_deref(), Some("MHz"));
        assert!(session.metadata.ambiguous_stream);

        let cpu = session
            .tracks
            .iter()
            .find(|t| t.domain() == TrackDomain::Cpu)
            .expect("CPU thread track mapped");
        assert_eq!(
            session.strings.get(cpu.name_id),
            Some("game · Render Thread")
        );
        let ann_count = cpu.annotations_for(0, 0).len();
        assert_eq!(ann_count, 2);
        assert!(cpu.annotations_for(0, 0).iter().any(|a| {
            session.strings.get(a.key_id) == Some("draw_calls")
                && a.value == AnnotationValue::Uint(128)
        }));

        // Track-prefix filter isolates a single GPU producer and drops untagged counters.
        let mut session = sql::read_exported_sqlite(&db_path).unwrap();
        apply_track_prefix_filter(&mut session, "app-B-").unwrap();
        assert_eq!(session.tracks.len(), 1);
        assert_eq!(session.frames.len(), 2);
        assert!(!session.metadata.ambiguous_stream);
        assert!(session.counters.is_empty());
        assert_eq!(session.metadata.track_prefix.as_deref(), Some("app-B-"));
    }

    #[cfg(unix)]
    #[test]
    fn trace_processor_shell_exports_caches_and_detects_missing_binary() {
        use std::os::unix::fs::PermissionsExt;
        let _lock = crate::vendor_cli::tests::ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();

        let template_db = dir.path().join("template.sqlite");
        build_sample_exported_sqlite(&template_db);

        let trace = dir.path().join("capture.pftrace");
        fs::write(&trace, b"fake-pftrace").unwrap();

        let calls = dir.path().join("tp_calls.log");
        let mock_tp = dir.path().join("trace_processor_shell");
        fs::write(
            &mock_tp,
            format!(
                "#!/bin/sh\n\
                 echo called >> \"{}\"\n\
                 out=\"\"\n\
                 while [ $# -gt 0 ]; do\n\
                   if [ \"$1\" = \"-e\" ]; then out=\"$2\"; shift 2; continue; fi\n\
                   shift\n\
                 done\n\
                 cp \"{}\" \"$out\"\n",
                calls.display(),
                template_db.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&mock_tp, fs::Permissions::from_mode(0o755)).unwrap();

        let cache_dir = dir.path().join("pf_cache");
        let mut guard = crate::vendor_cli::tests::EnvGuard::new();
        guard.set("INSIGHTS_TRACE_PROCESSOR", &mock_tp);
        guard.set("INSIGHTS_PERFETTO_CACHE_DIR", &cache_dir);

        let s1 = crate::open(&trace).unwrap().session;
        assert_eq!(s1.total_slice_count(), 5);
        let s2 = crate::open(&trace).unwrap().session;
        assert_eq!(s2.total_slice_count(), 5);
        assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 1);

        // `--no-cache` bypasses cached SQLite.
        let s3 = crate::open_with_options(
            &trace,
            crate::OpenOptions {
                no_cache: true,
                ..crate::OpenOptions::default()
            },
        )
        .unwrap()
        .session;
        assert_eq!(s3.total_slice_count(), 5);
        assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 2);

        // Missing trace_processor_shell produces a typed TraceProcessorMissing error.
        guard.set("INSIGHTS_TRACE_PROCESSOR", dir.path().join("missing-tp"));
        guard.remove("PATH");
        guard.set("HOME", dir.path().join("empty-home"));
        guard.set("XDG_CACHE_HOME", dir.path().join("empty-cache"));
        let err = crate::open(&trace).unwrap_err();
        assert!(
            is_missing_trace_processor(&err),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn reads_legacy_pre_v50_perfetto_sqlite_without_dimension_columns() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.sqlite");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE process(upid INTEGER PRIMARY KEY, pid INTEGER, name TEXT);
             CREATE TABLE thread(utid INTEGER PRIMARY KEY, tid INTEGER, name TEXT, upid INTEGER);
             CREATE TABLE track(id INTEGER PRIMARY KEY, name TEXT, parent_id INTEGER);
             CREATE TABLE thread_track(id INTEGER PRIMARY KEY, utid INTEGER);
             CREATE TABLE gpu_track(id INTEGER PRIMARY KEY);
             CREATE TABLE slice(id INTEGER PRIMARY KEY, track_id INTEGER, ts INTEGER, dur INTEGER, depth INTEGER, name TEXT, category TEXT, arg_set_id INTEGER);
             INSERT INTO process VALUES(1, 100, 'engine');
             INSERT INTO thread VALUES(1, 101, 'Render', 1);
             INSERT INTO track VALUES(10, NULL, NULL), (20, 'Graphics Queue', NULL);
             INSERT INTO thread_track VALUES(10, 1);
             INSERT INTO gpu_track VALUES(20);
             INSERT INTO slice VALUES(1, 10, 1000, 500, 0, 'Submit', 'cpu', NULL),
                                     (2, 20, 1600, 2000, 0, 'ShadowPass', 'gpu', NULL);",
        )
        .unwrap();
        drop(conn);

        let session = sql::read_exported_sqlite(&db_path).unwrap();
        assert_eq!(session.tracks.len(), 2);
        assert!(
            session
                .tracks
                .iter()
                .any(|t| t.domain() == TrackDomain::Cpu)
        );
        assert!(
            session
                .tracks
                .iter()
                .any(|t| t.domain() == TrackDomain::Gpu)
        );
    }
}
