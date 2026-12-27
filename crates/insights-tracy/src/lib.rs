//! Native `.tracy` trace ingestor backed by upstream `wolfpld/tracy` (`TracyWorker`).

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

use insights_model::{
    AnnotationValue, CounterSample, CounterTrack, DeviceInfo, FlowEdge, FlowKind, FrameRecord,
    RawAnnotation, RawSlice, SourceFormat, StringInterner, TraceSession, Track, TrackId, TrackKind,
};
use thiserror::Error;

// Force Cargo to link `zstd-sys` required by TracyServer.
use zstd_sys as _;

/// Minimum `.tracy` file format version supported by the vendored `TracyWorker`.
pub const SUPPORTED_MIN_VERSION: &str = "0.11.0";
/// Maximum `.tracy` file format version supported by the vendored `TracyWorker`.
pub const SUPPORTED_MAX_VERSION: &str = "0.15.1";

#[derive(Debug, Error)]
pub enum TracyError {
    #[error("path contains interior NUL byte: {0}")]
    InvalidPath(String),
    #[error("unsupported Tracy file version: {0}")]
    VersionMismatch(String),
    #[error("failed to parse Tracy trace: {0}")]
    ParseFailed(String),
}

#[repr(C)]
struct InsightsTracySessionMeta {
    capture_name: *const c_char,
    capture_program: *const c_char,
    host_info: *const c_char,
    pid: u64,
    first_time: i64,
    last_time: i64,
    trace_version: i32,
}

#[repr(C)]
struct InsightsTracyCallbacks {
    on_meta: Option<unsafe extern "C" fn(*mut c_void, *const InsightsTracySessionMeta)>,
    on_frame: Option<unsafe extern "C" fn(*mut c_void, u64, i64, i64)>,
    on_cpu_thread_begin: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_char)>,
    on_cpu_zone: Option<
        unsafe extern "C" fn(
            *mut c_void,
            i64,
            i64,
            u16,
            *const c_char,
            *const c_char,
            *const c_char,
            u32,
            *const c_char,
        ),
    >,
    on_cpu_thread_end: Option<unsafe extern "C" fn(*mut c_void)>,
    on_gpu_ctx_begin: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char, *const c_char)>,
    on_gpu_zone: Option<
        unsafe extern "C" fn(
            *mut c_void,
            i64,
            i64,
            i64,
            u64,
            u16,
            *const c_char,
            *const c_char,
            *const c_char,
            u32,
        ),
    >,
    on_gpu_ctx_end: Option<unsafe extern "C" fn(*mut c_void)>,
    on_plot_begin: Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char)>,
    on_plot_sample: Option<unsafe extern "C" fn(*mut c_void, i64, f64)>,
    on_plot_end: Option<unsafe extern "C" fn(*mut c_void)>,
}

unsafe extern "C" {
    fn insights_tracy_parse_file(
        path: *const c_char,
        cb: *const InsightsTracyCallbacks,
        ctx: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;

    fn insights_tracy_write_sample_file(
        path: *const c_char,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;
}

struct PendingCpuTrack {
    tid: u64,
    name: String,
    slices: Vec<RawSlice>,
    annotations: Vec<(usize, RawAnnotation)>,
}

struct PendingGpuFlow {
    gpu_slice_orig_idx: usize,
    cpu_tid: u64,
    cpu_start_ns: u64,
    gpu_start_ns: u64,
}

struct PendingGpuTrack {
    name: String,
    backend: String,
    slices: Vec<RawSlice>,
    annotations: Vec<(usize, RawAnnotation)>,
    pending_flows: Vec<PendingGpuFlow>,
}

struct Collector {
    strings: StringInterner,
    capture_name: String,
    capture_program: String,
    host_info: String,
    pid: u64,
    gpu_backend: Option<String>,
    frames: Vec<FrameRecord>,
    cpu_tracks: Vec<PendingCpuTrack>,
    current_cpu: Option<PendingCpuTrack>,
    gpu_tracks: Vec<PendingGpuTrack>,
    current_gpu: Option<PendingGpuTrack>,
    counters: Vec<CounterTrack>,
    current_counter: Option<CounterTrack>,
    min_ts: u64,
    max_ts: u64,
    has_ts: bool,
}

impl Collector {
    fn new() -> Self {
        Self {
            strings: StringInterner::default(),
            capture_name: String::new(),
            capture_program: String::new(),
            host_info: String::new(),
            pid: 0,
            gpu_backend: None,
            frames: Vec::new(),
            cpu_tracks: Vec::new(),
            current_cpu: None,
            gpu_tracks: Vec::new(),
            current_gpu: None,
            counters: Vec::new(),
            current_counter: None,
            min_ts: u64::MAX,
            max_ts: 0,
            has_ts: false,
        }
    }

    fn note_range(&mut self, start_ns: u64, end_ns: u64) {
        self.has_ts = true;
        self.min_ts = self.min_ts.min(start_ns);
        self.max_ts = self.max_ts.max(end_ns);
    }

    fn into_session(mut self) -> TraceSession {
        let base_ts = if self.has_ts { self.min_ts } else { 0 };
        let mut tracks = Vec::new();
        let mut next_track_id: TrackId = 0;

        let process_parent_id = if self.pid != 0 {
            let label = if !self.capture_program.is_empty() {
                format!("{} (PID {})", self.capture_program, self.pid)
            } else {
                format!("Process {}", self.pid)
            };
            let name_id = self.strings.intern(label);
            let id = next_track_id;
            next_track_id += 1;
            tracks.push(Track {
                id,
                name_id,
                kind: TrackKind::Process {
                    pid: self.pid as u32,
                },
                parent_id: None,
                lanes: Vec::new(),
                correlations: Vec::new(),
                annotations: Vec::new(),
            });
            Some(id)
        } else {
            None
        };

        let mut cpu_tid_to_track_idx: HashMap<u64, usize> = HashMap::new();
        for mut cpu in self.cpu_tracks {
            if cpu.slices.is_empty() {
                continue;
            }
            for slice in &mut cpu.slices {
                slice.start_ns = slice.start_ns.saturating_sub(base_ts);
            }
            let label = if cpu.name.trim().is_empty() || cpu.name.trim() == "???" {
                format!("Thread {}", cpu.tid)
            } else {
                cpu.name
            };
            let name_id = self.strings.intern(label);
            let id = next_track_id;
            next_track_id += 1;
            let (track, _) = Track::from_raw_slices_detailed(
                id,
                name_id,
                TrackKind::Thread { tid: cpu.tid },
                process_parent_id,
                cpu.slices,
                cpu.annotations,
            );
            cpu_tid_to_track_idx.insert(cpu.tid, tracks.len());
            tracks.push(track);
        }

        let mut flows = Vec::new();
        let mut next_flow_id = 1_u64;

        for mut gpu in self.gpu_tracks {
            if gpu.slices.is_empty() {
                continue;
            }
            for slice in &mut gpu.slices {
                slice.start_ns = slice.start_ns.saturating_sub(base_ts);
            }
            let queue_name = if !gpu.name.trim().is_empty() {
                gpu.name
            } else if !gpu.backend.is_empty() {
                format!("GPU ({})", gpu.backend)
            } else {
                "GPU Queue".to_owned()
            };
            let name_id = self.strings.intern(&queue_name);
            let gpu_track_id = next_track_id;
            next_track_id += 1;
            let (track, placements) = Track::from_raw_slices_detailed(
                gpu_track_id,
                name_id,
                TrackKind::GpuQueue { queue_name },
                process_parent_id,
                gpu.slices,
                gpu.annotations,
            );

            for pending in gpu.pending_flows {
                let Some(&Some((dst_depth, dst_slice_index))) =
                    placements.get(pending.gpu_slice_orig_idx)
                else {
                    continue;
                };
                let Some(&cpu_track_vec_idx) = cpu_tid_to_track_idx.get(&pending.cpu_tid) else {
                    continue;
                };
                let cpu_track = &tracks[cpu_track_vec_idx];
                let shifted_cpu_ts = pending.cpu_start_ns.saturating_sub(base_ts);
                let shifted_gpu_ts = pending.gpu_start_ns.saturating_sub(base_ts);
                if let Some((src_depth, src_slice_index)) =
                    find_deepest_enclosing_slice(cpu_track, shifted_cpu_ts)
                {
                    flows.push(FlowEdge {
                        flow_id: next_flow_id,
                        kind: FlowKind::CpuToGpu,
                        src_track_id: cpu_track.id,
                        src_depth,
                        src_slice_index,
                        src_ts_ns: shifted_cpu_ts,
                        dst_track_id: gpu_track_id,
                        dst_depth,
                        dst_slice_index,
                        dst_ts_ns: shifted_gpu_ts,
                    });
                    next_flow_id += 1;
                }
            }

            tracks.push(track);
        }

        for frame in &mut self.frames {
            frame.start_ns = frame.start_ns.saturating_sub(base_ts);
            frame.end_ns = frame.end_ns.saturating_sub(base_ts);
        }
        self.frames
            .sort_unstable_by_key(|frame| (frame.start_ns, frame.frame_number));

        for counter in &mut self.counters {
            for sample in &mut counter.samples {
                sample.timestamp_ns = sample.timestamp_ns.saturating_sub(base_ts);
            }
            counter
                .samples
                .sort_unstable_by_key(|sample| sample.timestamp_ns);
        }

        let device_name = if !self.capture_program.trim().is_empty() {
            Some(self.capture_program.trim().to_owned())
        } else if !self.capture_name.trim().is_empty() {
            Some(self.capture_name.trim().to_owned())
        } else {
            None
        };
        let vendor = self
            .host_info
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned);

        TraceSession {
            source_format: SourceFormat::Tracy,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo {
                name: device_name,
                vendor,
                backend: self.gpu_backend,
            },
            start_ns: 0,
            end_ns: self.max_ts.saturating_sub(base_ts),
            strings: self.strings,
            frames: self.frames,
            tracks,
            counters: self.counters,
            flows,
        }
    }
}

fn find_deepest_enclosing_slice(track: &Track, timestamp_ns: u64) -> Option<(u16, u32)> {
    for (depth_idx, lane) in track.lanes.iter().enumerate().rev() {
        if let Some(slice_idx) = lane.find_slice_at(timestamp_ns, 0)
            && let (Ok(depth), Ok(index)) = (u16::try_from(depth_idx), u32::try_from(slice_idx))
        {
            return Some((depth, index));
        }
    }
    None
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    // SAFETY: Caller guarantees `ptr` is a valid NUL-terminated C string for the callback lifetime.
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

fn path_to_cstring(path: &Path) -> Result<CString, TracyError> {
    let path_str = path.to_string_lossy();
    CString::new(path_str.as_ref()).map_err(|_| TracyError::InvalidPath(path_str.into_owned()))
}

fn ffi_parse_error(err_buf: &[c_char], fallback: impl FnOnce() -> String) -> TracyError {
    // SAFETY: `err_buf` is zero-initialized and NUL-terminated by the C++ bridge.
    let msg = unsafe { cstr_to_str(err_buf.as_ptr()) };
    TracyError::ParseFailed(if msg.is_empty() {
        fallback()
    } else {
        msg.to_owned()
    })
}

fn push_source_annotation(
    strings: &mut StringInterner,
    anns: &mut Vec<RawAnnotation>,
    file_str: &str,
    line: u32,
) {
    if file_str.is_empty() {
        return;
    }
    let k = strings.intern("source");
    let loc = if line > 0 {
        format!("{file_str}:{line}")
    } else {
        file_str.to_owned()
    };
    let v = strings.intern(loc);
    anns.push(RawAnnotation {
        key_id: k,
        value: AnnotationValue::String(v),
    });
}

unsafe extern "C" fn on_meta(ctx: *mut c_void, meta: *const InsightsTracySessionMeta) {
    if ctx.is_null() || meta.is_null() {
        return;
    }
    // SAFETY: `ctx` points to our live `Collector` for the duration of `insights_tracy_parse_file`.
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    // SAFETY: `meta` is a valid pointer passed by the C++ bridge.
    let meta = unsafe { &*meta };
    collector.capture_name = unsafe { cstr_to_str(meta.capture_name) }.to_owned();
    collector.capture_program = unsafe { cstr_to_str(meta.capture_program) }.to_owned();
    collector.host_info = unsafe { cstr_to_str(meta.host_info) }.to_owned();
    collector.pid = meta.pid;
    if meta.first_time >= 0 && meta.last_time > meta.first_time {
        collector.note_range(meta.first_time as u64, meta.last_time as u64);
    }
}

unsafe extern "C" fn on_frame(ctx: *mut c_void, frame_index: u64, start_ns: i64, end_ns: i64) {
    if ctx.is_null() || start_ns < 0 || end_ns <= start_ns {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let start = start_ns as u64;
    let end = end_ns as u64;
    collector.note_range(start, end);
    collector.frames.push(FrameRecord {
        frame_number: frame_index,
        start_ns: start,
        end_ns: end,
    });
}

unsafe extern "C" fn on_cpu_thread_begin(ctx: *mut c_void, tid: u64, name: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let name = unsafe { cstr_to_str(name) }.to_owned();
    collector.current_cpu = Some(PendingCpuTrack {
        tid,
        name,
        slices: Vec::new(),
        annotations: Vec::new(),
    });
}

unsafe extern "C" fn on_cpu_zone(
    ctx: *mut c_void,
    start_ns: i64,
    end_ns: i64,
    depth: u16,
    name: *const c_char,
    function_name: *const c_char,
    file_name: *const c_char,
    line: u32,
    text: *const c_char,
) {
    if ctx.is_null() || start_ns < 0 || end_ns < start_ns {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let start = start_ns as u64;
    let end = end_ns as u64;
    collector.note_range(start, end);

    let name_str = unsafe { cstr_to_str(name) };
    let func_str = unsafe { cstr_to_str(function_name) };
    let file_str = unsafe { cstr_to_str(file_name) };
    let text_str = unsafe { cstr_to_str(text) };

    let resolved_name = if !name_str.is_empty() {
        name_str
    } else if !func_str.is_empty() {
        func_str
    } else {
        "<unnamed>"
    };
    let name_id = collector.strings.intern(resolved_name);
    let category_id = collector.strings.intern("tracy.cpu");

    let mut anns = Vec::new();
    if !text_str.is_empty() {
        let k = collector.strings.intern("text");
        let v = collector.strings.intern(text_str);
        anns.push(RawAnnotation {
            key_id: k,
            value: AnnotationValue::String(v),
        });
    }
    if !func_str.is_empty() && func_str != resolved_name {
        let k = collector.strings.intern("function");
        let v = collector.strings.intern(func_str);
        anns.push(RawAnnotation {
            key_id: k,
            value: AnnotationValue::String(v),
        });
    }
    push_source_annotation(&mut collector.strings, &mut anns, file_str, line);

    if let Some(track) = collector.current_cpu.as_mut() {
        let orig_idx = track.slices.len();
        track.slices.push(RawSlice {
            start_ns: start,
            dur_ns: end.saturating_sub(start),
            depth,
            name_id,
            category_id,
            correlation_key: None,
        });
        for ann in anns {
            track.annotations.push((orig_idx, ann));
        }
    }
}

unsafe extern "C" fn on_cpu_thread_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    if let Some(track) = collector.current_cpu.take() {
        collector.cpu_tracks.push(track);
    }
}

unsafe extern "C" fn on_gpu_ctx_begin(
    ctx: *mut c_void,
    ctx_index: u32,
    name: *const c_char,
    backend: *const c_char,
) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let name_str = unsafe { cstr_to_str(name) };
    let backend_str = unsafe { cstr_to_str(backend) };
    if collector.gpu_backend.is_none() && !backend_str.is_empty() {
        collector.gpu_backend = Some(backend_str.to_owned());
    }
    let track_name = if !name_str.is_empty() {
        name_str.to_owned()
    } else if !backend_str.is_empty() {
        format!("{backend_str} Queue #{ctx_index}")
    } else {
        format!("GPU Context #{ctx_index}")
    };
    collector.current_gpu = Some(PendingGpuTrack {
        name: track_name,
        backend: backend_str.to_owned(),
        slices: Vec::new(),
        annotations: Vec::new(),
        pending_flows: Vec::new(),
    });
}

unsafe extern "C" fn on_gpu_zone(
    ctx: *mut c_void,
    gpu_start_ns: i64,
    gpu_end_ns: i64,
    cpu_start_ns: i64,
    cpu_tid: u64,
    depth: u16,
    name: *const c_char,
    function_name: *const c_char,
    file_name: *const c_char,
    line: u32,
) {
    if ctx.is_null() || gpu_start_ns < 0 || gpu_end_ns < gpu_start_ns {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let start = gpu_start_ns as u64;
    let end = gpu_end_ns as u64;
    collector.note_range(start, end);

    let name_str = unsafe { cstr_to_str(name) };
    let func_str = unsafe { cstr_to_str(function_name) };
    let file_str = unsafe { cstr_to_str(file_name) };

    let resolved_name = if !name_str.is_empty() {
        name_str
    } else if !func_str.is_empty() {
        func_str
    } else {
        "<unnamed gpu>"
    };
    let name_id = collector.strings.intern(resolved_name);
    let category_id = collector.strings.intern("tracy.gpu");

    let mut anns = Vec::new();
    push_source_annotation(&mut collector.strings, &mut anns, file_str, line);

    if let Some(track) = collector.current_gpu.as_mut() {
        let orig_idx = track.slices.len();
        track.slices.push(RawSlice {
            start_ns: start,
            dur_ns: end.saturating_sub(start),
            depth,
            name_id,
            category_id,
            correlation_key: None,
        });
        for ann in anns {
            track.annotations.push((orig_idx, ann));
        }
        if cpu_start_ns >= 0 && cpu_tid != 0 {
            track.pending_flows.push(PendingGpuFlow {
                gpu_slice_orig_idx: orig_idx,
                cpu_tid,
                cpu_start_ns: cpu_start_ns as u64,
                gpu_start_ns: start,
            });
        }
    }
}

unsafe extern "C" fn on_gpu_ctx_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    if let Some(track) = collector.current_gpu.take() {
        collector.gpu_tracks.push(track);
    }
}

unsafe extern "C" fn on_plot_begin(ctx: *mut c_void, name: *const c_char, unit: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let name_str = unsafe { cstr_to_str(name) };
    let unit_str = unsafe { cstr_to_str(unit) };
    collector.current_counter = Some(CounterTrack::new(
        if name_str.is_empty() {
            "Plot".to_owned()
        } else {
            name_str.to_owned()
        },
        (!unit_str.is_empty()).then(|| unit_str.to_owned()),
        Vec::new(),
    ));
}

unsafe extern "C" fn on_plot_sample(ctx: *mut c_void, time_ns: i64, value: f64) {
    if ctx.is_null() || time_ns < 0 || !value.is_finite() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    let ts = time_ns as u64;
    collector.note_range(ts, ts.saturating_add(1));
    if let Some(counter) = collector.current_counter.as_mut() {
        counter.samples.push(CounterSample {
            timestamp_ns: ts,
            value,
        });
    }
}

unsafe extern "C" fn on_plot_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = unsafe { &mut *(ctx as *mut Collector) };
    if let Some(mut counter) = collector.current_counter.take() {
        counter.normalize();
        if !counter.samples.is_empty() {
            collector.counters.push(counter);
        }
    }
}

/// Parses a `.tracy` capture file on disk using upstream `tracy::Worker`.
pub fn parse_file(path: &Path) -> Result<TraceSession, TracyError> {
    let c_path = path_to_cstring(path)?;

    let mut collector = Collector::new();
    let callbacks = InsightsTracyCallbacks {
        on_meta: Some(on_meta),
        on_frame: Some(on_frame),
        on_cpu_thread_begin: Some(on_cpu_thread_begin),
        on_cpu_zone: Some(on_cpu_zone),
        on_cpu_thread_end: Some(on_cpu_thread_end),
        on_gpu_ctx_begin: Some(on_gpu_ctx_begin),
        on_gpu_zone: Some(on_gpu_zone),
        on_gpu_ctx_end: Some(on_gpu_ctx_end),
        on_plot_begin: Some(on_plot_begin),
        on_plot_sample: Some(on_plot_sample),
        on_plot_end: Some(on_plot_end),
    };

    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_tracy_parse_file(
            c_path.as_ptr(),
            &callbacks,
            (&mut collector as *mut Collector).cast::<c_void>(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        let msg = unsafe { cstr_to_str(err_buf.as_ptr()) };
        let detail = if msg.is_empty() {
            format!("TracyWorker returned error code {rc}")
        } else {
            msg.to_owned()
        };
        if matches!(rc, 5 | 6) {
            return Err(TracyError::VersionMismatch(detail));
        }
        return Err(TracyError::ParseFailed(detail));
    }

    Ok(collector.into_session())
}

/// Writes a valid Zstd-compressed sample `.tracy` capture file using upstream `tracy::Worker`
/// and `tracy::FileWrite` (intended for integration tests and CLI smoke tests).
pub fn write_sample_file(path: &Path) -> Result<(), TracyError> {
    let c_path = path_to_cstring(path)?;
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_tracy_write_sample_file(c_path.as_ptr(), err_buf.as_mut_ptr(), err_buf.len())
    };
    if rc != 0 {
        return Err(ffi_parse_error(&err_buf, || {
            format!("failed to write sample Tracy file (code {rc})")
        }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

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
        assert_eq!(main_track.lanes[0].slices.len(), 1);
        assert_eq!(main_track.lanes[0].slices[0].dur_ns, 3_500_000);
        assert_eq!(main_track.lanes[1].slices.len(), 2);

        let shadow_slice_idx = main_track.lanes[1]
            .slices
            .iter()
            .position(|s| session.strings.get(s.name_id) == Some("ShadowPass"))
            .expect("ShadowPass slice present");
        assert_eq!(
            main_track.lanes[1].slices[shadow_slice_idx].dur_ns,
            1_200_000
        );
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
        assert_eq!(vram.samples.len(), 2);
        let last_plot_ns = vram.samples.last().unwrap().timestamp_ns;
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
}
