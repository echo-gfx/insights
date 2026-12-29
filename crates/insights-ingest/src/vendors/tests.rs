use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use insights_model::{SourceFormat, TrackDomain};
use insights_tools::process::CancelToken;

use crate::manifest::ManifestAssetKind;
use crate::tabular::Columns;

use super::{duration_scale_from_header, parse_pix_event_list_csv};

pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

pub(crate) struct EnvGuard {
    saved: Vec<(String, Option<OsString>)>,
}

impl EnvGuard {
    pub(crate) fn new() -> Self {
        Self { saved: Vec::new() }
    }

    pub(crate) fn set(&mut self, key: &str, val: impl AsRef<std::ffi::OsStr>) {
        self.saved.push((key.to_owned(), env::var_os(key)));
        // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
        unsafe { env::set_var(key, val) };
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.saved.push((key.to_owned(), env::var_os(key)));
        // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
        unsafe { env::remove_var(key) };
    }

    /// Isolate tool and DLL discovery from host installations (PATH, ProgramFiles, config/cache dirs).
    pub(crate) fn isolate_tool_discovery(&mut self) {
        for key in [
            "INSIGHTS_PIX_STORAGE",
            "INSIGHTS_PIX",
            "INSIGHTS_PIXTOOL",
            "PATH",
            "ProgramFiles",
            "APPDATA",
            "LOCALAPPDATA",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "HOME",
        ] {
            self.remove(key);
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.drain(..).rev() {
            // SAFETY: callers hold ENV_LOCK for the lifetime of EnvGuard.
            unsafe {
                match prev {
                    Some(v) => env::set_var(&key, v),
                    None => env::remove_var(&key),
                }
            }
        }
    }
}

#[cfg(unix)]
fn write_executable_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn nsys_rep_converts_via_official_cli_and_caches_result() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("capture.nsys-rep");
    fs::write(&capture, b"fake-nsys-rep-binary-payload").unwrap();

    let template_db = dir.path().join("template.sqlite");
    let conn = rusqlite::Connection::open(&template_db).unwrap();
    conn.execute_batch(
        "CREATE TABLE StringIds(id INTEGER, value TEXT);
         INSERT INTO StringIds VALUES(1, 'vkQueueSubmit'), (2, 'GBufferPass');
         CREATE TABLE VULKAN_API(start INTEGER, end INTEGER, nameId INTEGER, globalTid INTEGER, correlationId INTEGER);
         INSERT INTO VULKAN_API VALUES(1000, 1500, 1, 7, 42);
         CREATE TABLE VULKAN_WORKLOAD(start INTEGER, end INTEGER, nameId INTEGER, gpu INTEGER, correlationId INTEGER);
         INSERT INTO VULKAN_WORKLOAD VALUES(2000, 5000, 2, 0, 42);",
    )
    .unwrap();
    drop(conn);

    let calls_log = dir.path().join("nsys_calls.log");
    let mock_nsys = dir.path().join("nsys");
    write_executable_script(
        &mock_nsys,
        &format!(
            "#!/bin/sh\n\
             echo called >> \"{}\"\n\
             out=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               if [ \"$1\" = \"--output\" ]; then out=\"$2\"; shift 2; continue; fi\n\
               shift\n\
             done\n\
             cp \"{}\" \"$out\"\n",
            calls_log.display(),
            template_db.display()
        ),
    );

    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_NSYS", &mock_nsys);
    guard.set("INSIGHTS_NSYS_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::NsightSystems);
    assert_eq!(first.total_slice_count(), 2);
    assert_eq!(first.flows.len(), 1);

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.total_slice_count(), 2);
    let call_count = fs::read_to_string(&calls_log).unwrap().lines().count();
    assert_eq!(call_count, 1);

    let third = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            no_cache: true,
            ..crate::OpenOptions::default()
        },
    )
    .unwrap()
    .session;
    assert_eq!(third.total_slice_count(), 2);
    let call_count = fs::read_to_string(&calls_log).unwrap().lines().count();
    assert_eq!(call_count, 2);
}

#[cfg(unix)]
#[test]
fn jfr_converts_via_official_cli_caches_result_and_falls_back_when_missing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("profile.jfr");
    fs::write(&capture, b"fake-jfr-recording").unwrap();

    let export = dir.path().join("events.json");
    fs::write(
        &export,
        r#"{"recording":{"events":[{"type":"jdk.GarbageCollection","values":{"startTime":"2025-01-02T03:04:05Z","duration":"PT0.001S","eventThread":{"javaThreadId":0,"osName":"VM Thread"},"name":"G1New"}}]}}"#,
    )
    .unwrap();
    let calls_log = dir.path().join("jfr_calls.log");
    let mock_jfr = dir.path().join("jfr");
    write_executable_script(
        &mock_jfr,
        &format!(
            "#!/bin/sh\necho called >> \"{}\"\ncat \"{}\"\n",
            calls_log.display(),
            export.display()
        ),
    );

    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_JFR", &mock_jfr);
    guard.set("INSIGHTS_JFR_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::Jfr);
    assert_eq!(first.total_slice_count(), 1);
    assert_eq!(first.metadata.clock_id.as_deref(), Some("unix_realtime"));

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.total_slice_count(), 1);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

    let third = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            no_cache: true,
            ..crate::OpenOptions::default()
        },
    )
    .unwrap()
    .session;
    assert_eq!(third.total_slice_count(), 1);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

    guard.set("INSIGHTS_JFR", dir.path().join("missing-jfr"));
    guard.remove("PATH");
    let fallback = crate::open(&capture).unwrap().session;
    assert_eq!(fallback.source_format, SourceFormat::Jfr);
    assert!(fallback.tracks.is_empty());
    assert!(fallback.warnings[0].contains("JDK Mission Control"));
}

#[cfg(unix)]
#[test]
fn invalid_failed_and_cancelled_jfr_exports_are_never_published() {
    use std::thread;
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("profile.jfr");
    fs::write(&capture, b"recording").unwrap();
    let mock_jfr = dir.path().join("jfr");
    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_JFR", &mock_jfr);
    guard.set("INSIGHTS_JFR_CACHE_DIR", &cache_dir);

    let empty = || !cache_dir.exists() || fs::read_dir(&cache_dir).unwrap().next().is_none();
    write_executable_script(
        &mock_jfr,
        "#!/bin/sh\nprintf '{\"recording\":{\"events\":['\n",
    );
    let err = crate::open(&capture).unwrap_err();
    assert!(format!("{err:#}").contains("decode JFR JSON"));
    assert!(empty());
    write_executable_script(&mock_jfr, "#!/bin/sh\nprintf 'JFR failure' >&2\nexit 9\n");
    let err = crate::open(&capture).unwrap_err();
    assert!(format!("{err:#}").contains("JFR failure"));
    assert!(empty());

    let ready = dir.path().join("started");
    write_executable_script(
        &mock_jfr,
        &format!(
            "#!/bin/sh\nprintf '{{'\n: > \"{}\"\nsleep 30\n",
            ready.display()
        ),
    );
    let cancel = CancelToken::new();
    let token = cancel.clone();
    let trigger = thread::spawn(move || {
        for _ in 0..200 {
            if ready.is_file() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        token.cancel();
        assert!(ready.is_file());
    });
    let err = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            cancel: Some(cancel),
            ..Default::default()
        },
    )
    .unwrap_err();
    trigger.join().unwrap();
    assert!(crate::is_cancelled(&err), "{err:#}");
    assert!(empty());
}

#[cfg(unix)]
#[test]
fn pix_gpu_capture_converts_via_pixtool_and_parses_events_and_counters() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("frame.wpix");
    fs::write(&capture, b"PIXGPUCAPTURE0001").unwrap();

    let calls_log = dir.path().join("pixtool_calls.log");
    let mock_pixtool = dir.path().join("pixtool");
    write_executable_script(
        &mock_pixtool,
        &format!(
            "#!/bin/sh\n\
             echo called >> \"{}\"\n\
             out=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               if [ \"$1\" = \"save-event-list\" ]; then out=\"$2\"; shift 2; continue; fi\n\
               shift\n\
             done\n\
             printf 'Event ID,Name,Duration (ns),Queue,VS Invocations\\n10,ShadowPass,1200000,DirectQueue,4096\\n11,GBuffer,2500000,DirectQueue,16384\\n' > \"$out\"\n",
            calls_log.display()
        ),
    );

    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_PIXTOOL", &mock_pixtool);
    guard.set("INSIGHTS_PIX_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::Pix);
    assert_eq!(first.device.backend.as_deref(), Some("D3D12"));
    assert_eq!(first.total_slice_count(), 2);
    assert_eq!(first.counters.len(), 1);
    assert_eq!(first.counters[0].name, "VS Invocations");

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.total_slice_count(), 2);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);
}

#[test]
fn missing_vendor_cli_falls_back_cleanly_to_viewer_only() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_NSYS", dir.path().join("missing-nsys"));
    guard.set("INSIGHTS_PIXTOOL", dir.path().join("missing-pixtool"));
    guard.set("INSIGHTS_PRESENTMON", dir.path().join("missing-presentmon"));
    guard.remove("PATH");

    for (file, format) in [
        ("a.nsys-rep", SourceFormat::NsightSystems),
        ("a.wpix", SourceFormat::Pix),
        ("a.etl", SourceFormat::PresentMon),
    ] {
        let path = dir.path().join(file);
        fs::write(&path, b"native capture").unwrap();
        let session = crate::open(&path).unwrap().session;
        assert_eq!(session.source_format, format);
        assert!(session.tracks.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn future_tracy_version_falls_back_to_tracy_csvexport_and_caches() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("future.tracy");

    const ZSTD_FUTURE_HEADER: &[u8] = &[
        0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x08, 0x41, 0x00, 0x00, b't', b'r', b'a', b'c', b'y', 0x00,
        0x63, 0x00,
    ];
    let mut framed = Vec::new();
    framed.extend_from_slice(b"tZst");
    framed.extend_from_slice(&(ZSTD_FUTURE_HEADER.len() as u32).to_le_bytes());
    framed.extend_from_slice(ZSTD_FUTURE_HEADER);
    fs::write(&capture, &framed).unwrap();

    let calls_log = dir.path().join("csvexport_calls.log");
    let mock_export = dir.path().join("tracy-csvexport");
    write_executable_script(
        &mock_export,
        &format!(
            "#!/bin/sh\n\
             echo \"$1\" >> \"{}\"\n\
             if [ \"$1\" = \"-u\" ]; then\n\
               printf 'name,src_file,src_line,ns_since_start,exec_time_ns,thread,value\\nFrame,main.cpp,10,1000,5000,1001,f=0\\nShadow,shadow.cpp,42,1500,2000,1001,cascades=4\\n'\n\
             elif [ \"$1\" = \"-g\" ]; then\n\
               printf 'name,src_file,Time from start of program,GPU execution time\\nShadowPass,gpu.cpp,2000,3500\\n'\n\
             fi\n",
            calls_log.display()
        ),
    );

    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_TRACY_EXPORT", &mock_export);
    guard.set("INSIGHTS_TRACY_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::Tracy);
    assert_eq!(first.tracks.len(), 2);
    assert_eq!(first.total_slice_count(), 3);
    assert!(first.tracks.iter().any(|t| t.domain() == TrackDomain::Cpu));
    assert!(first.tracks.iter().any(|t| t.domain() == TrackDomain::Gpu));
    assert!(first.warnings.iter().any(|w| w.contains("tracy-csvexport")));
    assert_eq!(first.end_ns, 5000);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.total_slice_count(), 3);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

    let third = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            no_cache: true,
            ..crate::OpenOptions::default()
        },
    )
    .unwrap()
    .session;
    assert_eq!(third.total_slice_count(), 3);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 4);

    guard.set("INSIGHTS_TRACY_EXPORT", dir.path().join("missing-export"));
    guard.remove("PATH");
    let err = crate::open(&capture).expect_err("missing tracy-csvexport must report error");
    assert!(
        format!("{err:#}").contains("INSIGHTS_TRACY_EXPORT"),
        "unexpected error: {err:#}"
    );
}

#[cfg(unix)]
#[test]
fn ngfx_gputrace_decodes_via_isolated_ngfx_trace_and_falls_back_when_missing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("scene.ngfx-gputrace");
    fs::write(&capture, b"WRPV\x0a\x00\x00\x00dummy-gputrace").unwrap();

    let calls_log = dir.path().join("ngfx_calls.log");
    let mock_ngfx = dir.path().join("ngfx-trace");
    write_executable_script(
        &mock_ngfx,
        &format!(
            "#!/bin/sh\n\
             echo \"$1\" >> \"{}\"\n\
             case \"$1\" in\n\
               timeline)\n\
                 printf '{{\"lanes\":[{{\"device_index\":0,\"queue_index\":0,\"stream_index\":0,\"first_ns\":1000,\"last_ns\":9000,\"busy_ns\":7000,\"gap_ns\":1000,\"intervals\":[{{\"start_ns\":1000,\"end_ns\":5000,\"duration_ns\":4000,\"bucket_index\":0,\"first_call_index\":10,\"next_call_index\":25}},{{\"start_ns\":6000,\"end_ns\":9000,\"duration_ns\":3000,\"bucket_index\":1,\"first_call_index\":25,\"next_call_index\":40}}],\"gaps\":[]}}],\"frames\":[{{\"id\":\"f0\",\"kind\":\"presented\",\"index\":0,\"start_ns\":1000,\"end_ns\":9000,\"duration_ns\":8000}}]}}'\n\
                 ;;\n\
               scopes)\n\
                 printf '{{\"items\":[{{\"kind\":\"debug_group\",\"id\":\"dg0\",\"label\":\"ShadowPass\",\"start_ns\":1000,\"end_ns\":5000,\"call_start\":10,\"call_stop\":25}}]}}'\n\
                 ;;\n\
               quality)\n\
                 printf '{{\"gpu\":\"NVIDIA GeForce RTX 4090\",\"api\":\"Vulkan 1.3\"}}'\n\
                 ;;\n\
             esac\n",
            calls_log.display()
        ),
    );

    let cache_dir = dir.path().join("cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_NGFX_TRACE", &mock_ngfx);
    guard.set("INSIGHTS_NGFX_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::NsightGraphics);
    assert_eq!(first.device.vendor.as_deref(), Some("NVIDIA"));
    assert_eq!(
        first.device.name.as_deref(),
        Some("NVIDIA GeForce RTX 4090")
    );
    assert_eq!(first.device.backend.as_deref(), Some("Vulkan 1.3"));
    assert_eq!(first.frames.len(), 1);
    assert_eq!(first.frames[0].duration_ns(), 8_000);
    assert_eq!(first.tracks.len(), 2);
    assert_eq!(first.total_slice_count(), 3);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 3);

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.total_slice_count(), 3);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 3);

    let third = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            no_cache: true,
            ..crate::OpenOptions::default()
        },
    )
    .unwrap()
    .session;
    assert_eq!(third.total_slice_count(), 3);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 6);

    guard.set("INSIGHTS_NGFX_TRACE", dir.path().join("missing-ngfx-trace"));
    guard.remove("PATH");
    let fallback = crate::open(&capture).unwrap().session;
    assert_eq!(fallback.source_format, SourceFormat::NsightGraphics);
    assert!(fallback.tracks.is_empty());
}

#[cfg(unix)]
#[test]
fn presentmon_etl_converts_via_cli_caches_and_falls_back_when_missing() {
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let capture = dir.path().join("session.etl");
    fs::write(&capture, b"ETW-BINARY-CAPTURE").unwrap();

    let calls_log = dir.path().join("presentmon_calls.log");
    let mock_pm = dir.path().join("PresentMon");
    write_executable_script(
        &mock_pm,
        &format!(
            "#!/bin/sh\n\
             echo called >> \"{}\"\n\
             out=\"\"\n\
             while [ $# -gt 0 ]; do\n\
               if [ \"$1\" = \"--output_file\" ]; then out=\"$2\"; shift 2; continue; fi\n\
               shift\n\
             done\n\
             printf 'Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,Dropped,TimeInSeconds,MsBetweenPresents,MsInPresentAPI,MsBetweenDisplayChange,MsUntilRenderComplete,MsUntilDisplayed\\ngame.exe,100,0x1,DXGI,0,0,0,0.016,16.0,0.5,16.0,12.0,15.5\\ngame.exe,100,0x1,DXGI,0,0,0,0.036,20.0,0.6,20.0,15.0,19.2\\n' > \"$out\"\n",
            calls_log.display()
        ),
    );

    let cache_dir = dir.path().join("etl_cache");
    let mut guard = EnvGuard::new();
    guard.set("INSIGHTS_PRESENTMON", &mock_pm);
    guard.set("INSIGHTS_ETL_CACHE_DIR", &cache_dir);

    let first = crate::open(&capture).unwrap().session;
    assert_eq!(first.source_format, SourceFormat::PresentMon);
    assert_eq!(first.frames.len(), 2);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

    let second = crate::open(&capture).unwrap().session;
    assert_eq!(second.frames.len(), 2);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

    let filter = Columns {
        process: Some("999".into()),
        ..Default::default()
    };
    let err = crate::read_asset(&capture, ManifestAssetKind::PresentMon, &filter).unwrap_err();
    assert!(err.to_string().contains("no rows for selected process"));
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 1);

    let third = crate::open_with_options(
        &capture,
        crate::OpenOptions {
            no_cache: true,
            ..crate::OpenOptions::default()
        },
    )
    .unwrap()
    .session;
    assert_eq!(third.frames.len(), 2);
    assert_eq!(fs::read_to_string(&calls_log).unwrap().lines().count(), 2);

    guard.set("INSIGHTS_PRESENTMON", dir.path().join("missing-presentmon"));
    guard.remove("PATH");
    let fallback = crate::open(&capture).unwrap().session;
    assert_eq!(fallback.source_format, SourceFormat::PresentMon);
    assert!(fallback.frames.is_empty());
}

#[test]
fn duration_scale_from_header_respects_unit_boundaries() {
    assert_eq!(duration_scale_from_header("Duration (ns)"), 1.0);
    assert_eq!(duration_scale_from_header("duration_ns"), 1.0);
    assert_eq!(duration_scale_from_header("Duration (us)"), 1_000.0);
    assert_eq!(duration_scale_from_header("Duration (µs)"), 1_000.0);
    assert_eq!(duration_scale_from_header("duration_us"), 1_000.0);
    assert_eq!(duration_scale_from_header("Duration (ms)"), 1_000_000.0);
    assert_eq!(duration_scale_from_header("duration ms"), 1_000_000.0);
    assert_eq!(duration_scale_from_header("Duration (s)"), 1_000_000_000.0);
    assert_eq!(duration_scale_from_header("Status"), 1.0);
    assert_eq!(duration_scale_from_header("Minus"), 1.0);
    assert_eq!(duration_scale_from_header("Items"), 1.0);
    assert_eq!(duration_scale_from_header("Runs"), 1.0);
}

#[test]
fn pix_event_list_csv_shifts_counter_timestamps_with_non_zero_start_time() {
    let dir = tempfile::tempdir().unwrap();
    let csv_path = dir.path().join("pix_events.csv");
    fs::write(
        &csv_path,
        "Event ID,Name,Start Time (ns),Duration (ns),Queue,VS Invocations\n\
         10,ShadowPass,5000000,1000000,DirectQueue,2048\n\
         11,GBuffer,6500000,2000000,DirectQueue,8192\n",
    )
    .unwrap();

    let session = parse_pix_event_list_csv(&csv_path).unwrap();
    assert_eq!(session.end_ns, 3_500_000);
    assert_eq!(session.counters.len(), 1);
    let timestamps = session.counters[0].timestamps();
    assert_eq!(timestamps.len(), 2);
    assert_eq!(timestamps[0], 0);
    assert_eq!(timestamps[1], 1_500_000);
    assert!(timestamps.iter().all(|&ts| ts <= session.end_ns));
}
