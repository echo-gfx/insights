use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use insights_model::{AnnotationValue, SourceFormat};
use insights_rdc::{
    NO_TIMING_WARNING, ReplayBackend, ReplayOptions, SEQUENTIAL_TIMING_WARNING,
    discover_backend_with_cancel, open_session,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn write_dummy_rdc(path: &Path) {
    let mut bytes = b"RDOC\0\0\0\0".to_vec();
    bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
    bytes.extend_from_slice(&32_u32.to_le_bytes());
    let mut version = [0_u8; 16];
    version[..5].copy_from_slice(b"v1.34");
    bytes.extend_from_slice(&version);
    fs::write(path, bytes).unwrap();
}

fn find_python() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_absolute() && insights_tools::is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

const FAKE_RENDERDOC_TIMED: &str = r#"
from pathlib import Path
from types import SimpleNamespace as Data
import os
import sys

ResultCode = Data(Succeeded=0)
GlobalEnvironment = ReplayOptions = Data
ActionFlags = Data(Drawcall=1, Dispatch=2, Clear=4, Copy=8, Resolve=16, Present=32, BeginPass=64, PushMarker=128)
GPUCounter = Data(EventGPUDuration=1, InputVerticesRead=2, PSInvocations=3)
CompType = Data(Float=1, UInt=2, SInt=3)
TextureCategory = Data(SwapBuffer=1, ColorTarget=2)

def InitialiseReplay(*args):
    stderr_bytes = int(os.environ.get("FAKE_STDERR_BYTES", "0"))
    if stderr_bytes > 0:
        sys.stderr.write("x" * stderr_bytes)
        sys.stderr.flush()
    counter_file = os.environ.get("FAKE_REPLAY_LOG")
    if counter_file:
        with open(counter_file, "a", encoding="utf-8") as f:
            f.write("run\n")

def ShutdownReplay():
    pass

def _action(eid, name, flags, children=None, indices=0, instances=0, dispatch=(0, 0, 0)):
    return Data(
        eventId=eid,
        children=children or [],
        GetName=lambda _: name,
        flags=flags,
        numIndices=indices,
        numInstances=instances,
        dispatchDimension=dispatch,
    )

class Controller:
    def GetStructuredFile(self):
        return None
    def GetAPIProperties(self):
        return Data(pipelineType="GraphicsAPI.Vulkan", vendor="GPUVendor.AMD")
    def GetTextures(self):
        return [Data(width=2560, height=1440, creationFlags=TextureCategory.SwapBuffer)]
    def GetRootActions(self):
        return [
            _action(10, "GBuffer", ActionFlags.PushMarker, [
                _action(11, "DrawOpaque", ActionFlags.Drawcall, indices=360, instances=4),
                _action(12, "LightCull", ActionFlags.Dispatch, dispatch=(16, 16, 1)),
            ]),
        ]
    def EnumerateCounters(self):
        if os.environ.get("FAKE_NO_TIMING") == "1":
            return [GPUCounter.PSInvocations]
        return [GPUCounter.EventGPUDuration, GPUCounter.PSInvocations]
    def DescribeCounter(self, cid):
        if cid == GPUCounter.EventGPUDuration:
            return Data(resultType=CompType.Float, resultByteWidth=8, unit="CounterUnit.Seconds")
        return Data(resultType=CompType.UInt, resultByteWidth=8, unit="CounterUnit.Absolute")
    def FetchCounters(self, cids):
        out = []
        if GPUCounter.EventGPUDuration in cids:
            out.append(Data(eventId=11, counter=GPUCounter.EventGPUDuration, value=Data(d=0.0025)))
            out.append(Data(eventId=12, counter=GPUCounter.EventGPUDuration, value=Data(d=0.0010)))
        if GPUCounter.PSInvocations in cids:
            out.append(Data(eventId=11, counter=GPUCounter.PSInvocations, value=Data(u64=4096)))
        return out
    def Shutdown(self):
        pass

class OpenCaptureFile:
    def OpenFile(self, *args):
        return 0
    def LocalReplaySupport(self):
        return os.environ.get("FAKE_UNSUPPORTED") != "1"
    def DriverName(self):
        return "Vulkan"
    def OpenCapture(self, *args):
        return 0, Controller()
    def Shutdown(self):
        pass
"#;

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(pairs.len());
        for &(key, value) in pairs {
            saved.push((key, std::env::var_os(key)));
            // SAFETY: Serialized by `ENV_LOCK` across all tests in this binary.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..).rev() {
            // SAFETY: Serialized by `ENV_LOCK` across all tests in this binary.
            unsafe {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

#[test]
fn python_backend_extracts_timings_counters_caches_and_honors_no_cache() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("scene.rdc");
    let log_path = dir.path().join("runs.log");
    write_dummy_rdc(&rdc_path);
    fs::write(dir.path().join("renderdoc.py"), FAKE_RENDERDOC_TIMED).unwrap();

    let _env = EnvGuard::set(&[
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
        ("FAKE_REPLAY_LOG", Some(log_path.to_str().unwrap())),
        ("FAKE_NO_TIMING", None),
        ("FAKE_UNSUPPORTED", None),
    ]);

    let opts = ReplayOptions {
        python: Some(python.clone()),
        use_cache: true,
        ..ReplayOptions::default()
    };

    // First open runs replay and populates cache.
    let session = open_session(&rdc_path, &opts).unwrap();
    assert_eq!(session.source_format, SourceFormat::RenderDoc);
    assert_eq!(session.frames.len(), 1);
    assert_eq!(session.frames[0].duration_ns(), 3_500_000);
    assert_eq!(session.metadata.backend.as_deref(), Some("Vulkan"));
    assert_eq!(session.metadata.driver, None);
    assert_eq!(session.metadata.resolution.as_deref(), Some("2560x1440"));
    assert_eq!(session.warnings, vec![SEQUENTIAL_TIMING_WARNING]);
    assert_eq!(session.counters.len(), 1);
    assert_eq!(session.counters[0].name, "PSInvocations");
    assert_eq!(session.counters[0].samples[0].value, 4096.0);
    assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);

    // Check EID annotation on DrawOpaque slice (depth 1, index 0).
    let anns = session.tracks[0].annotations_for(1, 0);
    assert!(anns.iter().any(|a| {
        session.strings.get(a.key_id) == Some("rdc.event_id")
            && a.value == AnnotationValue::Uint(11)
    }));

    // Second open hits local disk cache without spawning Python again.
    let cached = open_session(&rdc_path, &opts).unwrap();
    assert_eq!(cached.frames[0].duration_ns(), 3_500_000);
    assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);

    // Forcing `use_cache: false` invokes replay again.
    let fresh_opts = ReplayOptions {
        use_cache: false,
        ..opts
    };
    let fresh = open_session(&rdc_path, &fresh_opts).unwrap();
    assert_eq!(fresh.frames[0].duration_ns(), 3_500_000);
    assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 2);
}

#[test]
fn untimed_driver_keeps_zero_durations_and_unsupported_capture_degrades_gracefully() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("untimed.rdc");
    write_dummy_rdc(&rdc_path);
    fs::write(dir.path().join("renderdoc.py"), FAKE_RENDERDOC_TIMED).unwrap();

    // Case 1: Driver lacks EventGPUDuration.
    {
        let _env = EnvGuard::set(&[
            ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
            ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
            ("FAKE_NO_TIMING", Some("1")),
            ("FAKE_UNSUPPORTED", None),
        ]);
        let opts = ReplayOptions {
            python: Some(python.clone()),
            use_cache: false,
            ..ReplayOptions::default()
        };
        let session = open_session(&rdc_path, &opts).unwrap();
        assert!(session.frames.is_empty());
        assert_eq!(session.end_ns, 0);
        assert_eq!(session.tracks[0].slice_count(), 3);
        assert_eq!(session.warnings, vec![NO_TIMING_WARNING]);
        assert_eq!(session.counters.len(), 1);
    }

    // Case 2: Local replay unsupported -> graceful fallback to header-only with warning.
    {
        let _env = EnvGuard::set(&[
            ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
            ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
            ("FAKE_NO_TIMING", None),
            ("FAKE_UNSUPPORTED", Some("1")),
        ]);
        let opts = ReplayOptions {
            python: Some(python),
            use_cache: false,
            ..ReplayOptions::default()
        };
        let session = open_session(&rdc_path, &opts).unwrap();
        assert_eq!(session.source_format, SourceFormat::RenderDoc);
        assert_eq!(session.metadata.driver, None);
        assert!(session.tracks.is_empty());
        assert!(session.frames.is_empty());
        assert!(
            session
                .warnings
                .iter()
                .any(|w| w.contains("Local replay unsupported"))
        );
    }
}

#[cfg(unix)]
#[test]
fn qrenderdoc_fallback_extracts_capture_via_headless_python_flag() {
    use std::os::unix::fs::PermissionsExt;

    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("ui_fallback.rdc");
    write_dummy_rdc(&rdc_path);
    fs::write(dir.path().join("renderdoc.py"), FAKE_RENDERDOC_TIMED).unwrap();

    // Executable fake `qrenderdoc` that mimics `qrenderdoc --python <script>`.
    let fake_qrenderdoc = dir.path().join("qrenderdoc");
    let shim = format!(
        r#"#!{python}
import runpy
import sys

# Expect: --python <script>
assert sys.argv[1] == "--python", sys.argv
runpy.run_path(sys.argv[2])
"#,
        python = python.display()
    );
    fs::write(&fake_qrenderdoc, shim).unwrap();
    let mut perms = fs::metadata(&fake_qrenderdoc).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_qrenderdoc, perms).unwrap();

    // Point PATH to an empty dir so Python auto-probe does not match, forcing qrenderdoc fallback.
    let empty_bin = dir.path().join("empty_bin");
    fs::create_dir_all(&empty_bin).unwrap();

    let _env = EnvGuard::set(&[
        ("PATH", Some(empty_bin.to_str().unwrap())),
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RENDERDOC_PYTHON", None),
        (
            "INSIGHTS_QRENDERDOC",
            Some(fake_qrenderdoc.to_str().unwrap()),
        ),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
        ("FAKE_NO_TIMING", None),
        ("FAKE_UNSUPPORTED", None),
    ]);

    let opts = ReplayOptions {
        use_cache: false,
        ..ReplayOptions::default()
    };
    let session = open_session(&rdc_path, &opts).unwrap();
    assert_eq!(session.source_format, SourceFormat::RenderDoc);
    assert_eq!(session.frames.len(), 1);
    assert_eq!(session.frames[0].duration_ns(), 3_500_000);
    assert_eq!(session.tracks[0].slice_count(), 3);
}

#[test]
fn heavy_stderr_output_does_not_deadlock_replay() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("noisy.rdc");
    write_dummy_rdc(&rdc_path);
    fs::write(dir.path().join("renderdoc.py"), FAKE_RENDERDOC_TIMED).unwrap();

    // Emit well over the 64 KiB Linux pipe buffer to verify continuous stderr draining.
    let _env = EnvGuard::set(&[
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
        ("FAKE_STDERR_BYTES", Some("262144")),
        ("FAKE_NO_TIMING", None),
        ("FAKE_UNSUPPORTED", None),
    ]);

    let opts = ReplayOptions {
        python: Some(python),
        use_cache: false,
        timeout: Duration::from_secs(10),
        ..ReplayOptions::default()
    };
    let session = open_session(&rdc_path, &opts).unwrap();
    assert_eq!(session.frames.len(), 1);
    assert_eq!(session.frames[0].duration_ns(), 3_500_000);
}

#[test]
fn no_cache_re_replay_refreshes_stale_disk_cache() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("refresh.rdc");
    let log_path = dir.path().join("runs.log");
    write_dummy_rdc(&rdc_path);
    fs::write(dir.path().join("renderdoc.py"), FAKE_RENDERDOC_TIMED).unwrap();

    let opts = ReplayOptions {
        python: Some(python),
        use_cache: true,
        ..ReplayOptions::default()
    };

    // 1. Seed cache with an untimed replay result.
    {
        let _env = EnvGuard::set(&[
            ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
            ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
            ("FAKE_REPLAY_LOG", Some(log_path.to_str().unwrap())),
            ("FAKE_NO_TIMING", Some("1")),
            ("FAKE_UNSUPPORTED", None),
            ("FAKE_STDERR_BYTES", None),
        ]);
        let seeded = open_session(&rdc_path, &opts).unwrap();
        assert!(seeded.frames.is_empty());
        assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);
    }

    // 2. Normal cached open still sees the stale untimed entry; `use_cache: false`
    //    forces a fresh replay AND writes the refreshed result back to disk.
    {
        let _env = EnvGuard::set(&[
            ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
            ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
            ("FAKE_REPLAY_LOG", Some(log_path.to_str().unwrap())),
            ("FAKE_NO_TIMING", None),
            ("FAKE_UNSUPPORTED", None),
            ("FAKE_STDERR_BYTES", None),
        ]);
        let stale = open_session(&rdc_path, &opts).unwrap();
        assert!(stale.frames.is_empty());
        assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);

        let refresh_opts = ReplayOptions {
            use_cache: false,
            ..opts.clone()
        };
        let refreshed = open_session(&rdc_path, &refresh_opts).unwrap();
        assert_eq!(refreshed.frames.len(), 1);
        assert_eq!(refreshed.frames[0].duration_ns(), 3_500_000);
        assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 2);

        // 3. Subsequent cached open returns the updated entry without re-running Python.
        let reloaded = open_session(&rdc_path, &opts).unwrap();
        assert_eq!(reloaded.frames.len(), 1);
        assert_eq!(reloaded.frames[0].duration_ns(), 3_500_000);
        assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 2);
    }
}

#[cfg(unix)]
#[test]
fn misconfigured_python_without_renderdoc_falls_back_to_qrenderdoc() {
    use std::os::unix::fs::PermissionsExt;

    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let empty_bin = dir.path().join("empty_bin");
    fs::create_dir_all(&empty_bin).unwrap();

    let fake_python = dir.path().join("fake_python");
    fs::write(&fake_python, "#!/bin/sh\nexit 1\n").unwrap();
    let mut py_perms = fs::metadata(&fake_python).unwrap().permissions();
    py_perms.set_mode(0o755);
    fs::set_permissions(&fake_python, py_perms).unwrap();

    let fake_qrenderdoc = dir.path().join("qrenderdoc");
    fs::write(&fake_qrenderdoc, "#!/bin/sh\nexit 0\n").unwrap();
    let mut rd_perms = fs::metadata(&fake_qrenderdoc).unwrap().permissions();
    rd_perms.set_mode(0o755);
    fs::set_permissions(&fake_qrenderdoc, rd_perms).unwrap();

    let _env = EnvGuard::set(&[
        ("PATH", Some(empty_bin.to_str().unwrap())),
        ("PYTHONPATH", None),
        (
            "INSIGHTS_RENDERDOC_PYTHON",
            Some(fake_python.to_str().unwrap()),
        ),
        (
            "INSIGHTS_QRENDERDOC",
            Some(fake_qrenderdoc.to_str().unwrap()),
        ),
    ]);

    assert_eq!(
        discover_backend_with_cancel(None, None).unwrap(),
        Some(ReplayBackend::QRenderDoc {
            executable: fake_qrenderdoc
        })
    );
}

#[test]
fn counters_only_without_timings_and_sint_u64_fallback() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("counters_only.rdc");
    write_dummy_rdc(&rdc_path);

    let fake_rd = r#"
from types import SimpleNamespace as Data

ResultCode = Data(Succeeded=0)
GlobalEnvironment = ReplayOptions = Data
ActionFlags = Data(Drawcall=1, PushMarker=128)
GPUCounter = Data(EventGPUDuration=1, VSInvocations=2)
CompType = Data(Float=1, UInt=2, SInt=3)

def InitialiseReplay(*args): pass
def ShutdownReplay(): pass

def _a(eid, name, flags, children=None):
    return Data(eventId=eid, children=children or [], GetName=lambda _: name,
                flags=flags, numIndices=0, numInstances=0)

class Controller:
    def GetStructuredFile(self): return None
    def GetAPIProperties(self): return Data(pipelineType="GraphicsAPI.Vulkan", vendor="GPUVendor.AMD")
    def GetRootActions(self):
        return [_a(10, "Pass", ActionFlags.PushMarker, [_a(11, "Draw", ActionFlags.Drawcall)])]
    def EnumerateCounters(self): return [GPUCounter.EventGPUDuration, GPUCounter.VSInvocations]
    def DescribeCounter(self, cid):
        if cid == GPUCounter.EventGPUDuration:
            return Data(name="Duration", resultType=CompType.Float, resultByteWidth=8, unit="CounterUnit.Seconds")
        # SInt counter whose CounterValue only exposes `.u64` (two's-complement -42)
        return Data(name="SignedDelta", resultType=CompType.SInt, resultByteWidth=8, unit="CounterUnit.Absolute")
    def FetchCounters(self, cids):
        out = []
        if GPUCounter.VSInvocations in cids:
            out.append(Data(eventId=10, counter=GPUCounter.VSInvocations, value=Data(u64=(1 << 64) - 42)))
            out.append(Data(eventId=11, counter=GPUCounter.VSInvocations, value=Data(u64=10)))
        return out
    def Shutdown(self): pass

class OpenCaptureFile:
    def OpenFile(self, *args): return 0
    def LocalReplaySupport(self): return True
    def DriverName(self): return "Vulkan"
    def OpenCapture(self, *args): return 0, Controller()
    def Shutdown(self): pass
"#;
    fs::write(dir.path().join("renderdoc.py"), fake_rd).unwrap();

    let _env = EnvGuard::set(&[
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
    ]);
    let opts = ReplayOptions {
        python: Some(python),
        use_cache: false,
        include_timings: false,
        include_counters: true,
        ..ReplayOptions::default()
    };
    let session = open_session(&rdc_path, &opts).unwrap();
    let counter = session
        .counters
        .iter()
        .find(|c| c.name == "VSInvocations")
        .expect("counters must still be extracted when include_timings=false");
    assert_eq!(counter.samples.len(), 2);
    assert!(
        counter
            .samples
            .windows(2)
            .all(|w| w[0].timestamp_ns <= w[1].timestamp_ns),
        "counter samples must be timestamp-sorted"
    );
    assert!(
        counter
            .samples
            .iter()
            .any(|s| (s.value - (-42.0)).abs() < 1e-6),
        "expected SInt two's-complement -42, got {:?}",
        counter.samples
    );
}

#[test]
fn lingering_shutdown_after_atomic_output_is_reaped_and_cached() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("hang_shutdown.rdc");
    let log_path = dir.path().join("runs.log");
    write_dummy_rdc(&rdc_path);

    // Simulate a Windows Vulkan/Qt driver that hangs inside Shutdown() after
    // `worker.py` has already atomically written `replay.json`.
    let hanging_rd = FAKE_RENDERDOC_TIMED.replace(
        "    def Shutdown(self):\n        pass",
        "    def Shutdown(self):\n        import time\n        time.sleep(30)",
    );
    fs::write(dir.path().join("renderdoc.py"), hanging_rd).unwrap();

    let _env = EnvGuard::set(&[
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
        ("FAKE_REPLAY_LOG", Some(log_path.to_str().unwrap())),
        ("FAKE_NO_TIMING", None),
        ("FAKE_UNSUPPORTED", None),
        ("FAKE_STDERR_BYTES", None),
    ]);

    let opts = ReplayOptions {
        python: Some(python),
        use_cache: true,
        timeout: Duration::from_secs(15),
        output_grace: Duration::from_millis(150),
        ..ReplayOptions::default()
    };
    let started = std::time::Instant::now();
    let session = open_session(&rdc_path, &opts).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "must reap lingering Shutdown() promptly after atomic output write"
    );
    assert_eq!(session.frames.len(), 1);
    assert_eq!(session.frames[0].duration_ns(), 3_500_000);
    assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);

    // Result must have been persisted to the disk cache.
    let cached = open_session(&rdc_path, &opts).unwrap();
    assert_eq!(cached.frames[0].duration_ns(), 3_500_000);
    assert_eq!(fs::read_to_string(&log_path).unwrap().lines().count(), 1);
}

#[test]
fn cancelling_replay_terminates_worker_without_header_only_fallback() {
    let _lock = ENV_LOCK.lock().unwrap();
    let Some(python) = find_python() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let rdc_path = dir.path().join("slow_cancel.rdc");
    write_dummy_rdc(&rdc_path);

    let slow_rd = FAKE_RENDERDOC_TIMED.replace(
        "    def OpenCapture(self, *args):\n        return 0, Controller()",
        "    def OpenCapture(self, *args):\n        import time\n        time.sleep(30)\n        return 0, Controller()",
    );
    fs::write(dir.path().join("renderdoc.py"), slow_rd).unwrap();

    let _env = EnvGuard::set(&[
        ("PYTHONPATH", Some(dir.path().to_str().unwrap())),
        ("INSIGHTS_RDC_CACHE_DIR", Some(cache_dir.to_str().unwrap())),
        ("FAKE_NO_TIMING", None),
        ("FAKE_UNSUPPORTED", None),
        ("FAKE_STDERR_BYTES", None),
    ]);

    let cancel = insights_tools::process::CancelToken::new();
    let cancel_bg = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        cancel_bg.cancel();
    });

    let opts = ReplayOptions {
        python: Some(python),
        use_cache: false,
        timeout: Duration::from_secs(15),
        cancel: Some(cancel),
        ..ReplayOptions::default()
    };
    let started = std::time::Instant::now();
    let err = open_session(&rdc_path, &opts).unwrap_err();
    assert!(
        insights_rdc::is_cancelled(&err),
        "unexpected error: {err:#}"
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}
