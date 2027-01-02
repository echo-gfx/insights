//! C FFI bindings and callback trampolines for the vendored `TracyWorker` bridge.
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

use insights_model::{AnnotationValue, CounterTrack, FrameRecord, RawAnnotation, RawSlice};

use crate::TracyError;
use crate::builder::{Collector, PendingCpuTrack, PendingGpuFlow, PendingGpuTrack};
use crate::live::LiveCallbackState;

#[repr(C)]
pub(crate) struct InsightsTracySessionMeta {
    pub(crate) capture_name: *const c_char,
    pub(crate) capture_program: *const c_char,
    pub(crate) host_info: *const c_char,
    pub(crate) pid: u64,
    pub(crate) first_time: i64,
    pub(crate) last_time: i64,
    pub(crate) trace_version: i32,
    pub(crate) capture_time: u64,
}

#[repr(C)]
struct InsightsTracyZone {
    start_ns: i64,
    end_ns: i64,
    name: *const c_char,
    function_name: *const c_char,
    file_name: *const c_char,
    line: u32,
    depth: u16,
    source_id: i16,
    open: bool,
}

#[repr(C)]
pub(crate) struct InsightsTracyCallbacks {
    pub(crate) on_meta: Option<unsafe extern "C" fn(*mut c_void, *const InsightsTracySessionMeta)>,
    pub(crate) on_segment_begin: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) on_worker_disconnect: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) on_snapshot_begin: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) on_snapshot_complete: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    pub(crate) should_stop: Option<unsafe extern "C" fn(*mut c_void) -> bool>,
    pub(crate) on_frame: Option<unsafe extern "C" fn(*mut c_void, u64, i64, i64)>,
    pub(crate) on_cpu_thread_begin: Option<unsafe extern "C" fn(*mut c_void, u64, *const c_char)>,
    on_cpu_zone: Option<unsafe extern "C" fn(*mut c_void, *const InsightsTracyZone, *const c_char)>,
    pub(crate) on_cpu_thread_end: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) on_gpu_ctx_begin:
        Option<unsafe extern "C" fn(*mut c_void, u32, *const c_char, *const c_char)>,
    on_gpu_zone: Option<unsafe extern "C" fn(*mut c_void, *const InsightsTracyZone, i64, u64)>,
    pub(crate) on_gpu_ctx_end: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(crate) on_plot_begin:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char)>,
    pub(crate) on_plot_sample: Option<unsafe extern "C" fn(*mut c_void, i64, f64)>,
    pub(crate) on_plot_end: Option<unsafe extern "C" fn(*mut c_void)>,
}

unsafe extern "C" {
    pub(crate) fn insights_tracy_parse_file(
        path: *const c_char,
        cb: *const InsightsTracyCallbacks,
        ctx: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;

    pub(crate) fn insights_tracy_stream(
        address: *const c_char,
        port: u16,
        memory_limit_bytes: i64,
        snapshot_interval_ms: u32,
        cb: *const InsightsTracyCallbacks,
        ctx: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;

    pub(crate) fn insights_tracy_write_sample_file(
        path: *const c_char,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;
}

pub(crate) struct CallbackContext {
    pub(crate) collector: Collector,
    pub(crate) live: Option<LiveCallbackState>,
}

pub(crate) fn callbacks(live: bool) -> InsightsTracyCallbacks {
    InsightsTracyCallbacks {
        on_meta: Some(on_meta),
        on_segment_begin: live.then_some(on_segment_begin),
        on_worker_disconnect: live.then_some(on_worker_disconnect),
        on_snapshot_begin: live.then_some(on_snapshot_begin),
        on_snapshot_complete: live.then_some(on_snapshot_complete),
        should_stop: live.then_some(should_stop),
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
    }
}

unsafe fn callback_context<'a>(ctx: *mut c_void) -> &'a mut CallbackContext {
    // SAFETY: Every callback receives the `CallbackContext` pointer supplied by the FFI caller.
    unsafe { &mut *(ctx as *mut CallbackContext) }
}

pub(crate) unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    // SAFETY: Caller guarantees `ptr` is a valid NUL-terminated C string for the callback lifetime.
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

pub(crate) fn path_to_cstring(path: &Path) -> Result<CString, TracyError> {
    let path_str = path.to_string_lossy();
    CString::new(path_str.as_ref()).map_err(|_| TracyError::InvalidPath(path_str.into_owned()))
}

pub(crate) fn ffi_parse_error(err_buf: &[c_char], fallback: impl FnOnce() -> String) -> TracyError {
    // SAFETY: `err_buf` is zero-initialized and NUL-terminated by the C++ bridge.
    let msg = unsafe { cstr_to_str(err_buf.as_ptr()) };
    TracyError::ParseFailed(if msg.is_empty() {
        fallback()
    } else {
        msg.to_owned()
    })
}

unsafe extern "C" fn on_meta(ctx: *mut c_void, meta: *const InsightsTracySessionMeta) {
    if ctx.is_null() || meta.is_null() {
        return;
    }
    let context = unsafe { callback_context(ctx) };
    let collector = &mut context.collector;
    // SAFETY: `meta` is a valid pointer passed by the C++ bridge.
    let meta = unsafe { &*meta };
    collector.capture_name = unsafe { cstr_to_str(meta.capture_name) }.to_owned();
    collector.capture_program = unsafe { cstr_to_str(meta.capture_program) }.to_owned();
    collector.host_info = unsafe { cstr_to_str(meta.host_info) }.to_owned();
    collector.pid = meta.pid;
    if context.live.is_some() {
        collector.capture_time = meta.capture_time;
    }
    if meta.first_time >= 0 && meta.last_time > meta.first_time {
        collector.note_range(meta.first_time as u64, meta.last_time as u64);
    }
}

unsafe extern "C" fn on_segment_begin(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let context = unsafe { callback_context(ctx) };
    if let Some(live) = &mut context.live {
        live.origin_ns = None;
        if live.has_segment {
            live.segment_id = live.segment_id.saturating_add(1);
        } else {
            live.has_segment = true;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (live.on_connection)(true);
        }));
    }
}

unsafe extern "C" fn on_worker_disconnect(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let context = unsafe { callback_context(ctx) };
    if let Some(live) = &mut context.live {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (live.on_connection)(false);
        }));
    }
}

unsafe extern "C" fn on_snapshot_begin(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    unsafe { callback_context(ctx) }.collector = Collector::new();
}

unsafe extern "C" fn on_snapshot_complete(ctx: *mut c_void, cutoff_ns: i64) -> i64 {
    if ctx.is_null() {
        return cutoff_ns;
    }
    let context = unsafe { callback_context(ctx) };
    let collector = std::mem::replace(&mut context.collector, Collector::new());
    let Some(live) = &mut context.live else {
        return cutoff_ns;
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        live.complete_snapshot(collector, cutoff_ns as u64) as i64
    }))
    .unwrap_or(cutoff_ns)
}

unsafe extern "C" fn should_stop(ctx: *mut c_void) -> bool {
    if ctx.is_null() {
        return true;
    }
    let context = unsafe { callback_context(ctx) };
    context
        .live
        .as_ref()
        .is_none_or(|live| live.cancel.is_cancelled())
}

unsafe extern "C" fn on_frame(ctx: *mut c_void, frame_index: u64, start_ns: i64, end_ns: i64) {
    if ctx.is_null() || start_ns < 0 || end_ns <= start_ns {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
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
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    let name = unsafe { cstr_to_str(name) }.to_owned();
    collector.current_cpu = Some(PendingCpuTrack {
        tid,
        name,
        slices: Vec::new(),
        annotations: Vec::new(),
    });
}

enum ZoneKind {
    Cpu { text: *const c_char },
    Gpu,
}

// SAFETY: The C++ bridge holds the worker lock until the callback returns.
// Intern borrowed strings here so no pointer escapes into the session.
unsafe fn collect_zone(
    collector: &mut Collector,
    zone: *const InsightsTracyZone,
    kind: ZoneKind,
) -> Option<(RawSlice, [Option<RawAnnotation>; 4])> {
    let zone = unsafe { zone.as_ref() }?;
    if zone.start_ns < 0 || zone.end_ns < zone.start_ns {
        return None;
    }
    let start = zone.start_ns as u64;
    let end = zone.end_ns as u64;
    collector.note_range(start, end);

    let name = unsafe { cstr_to_str(zone.name) };
    let function = unsafe { cstr_to_str(zone.function_name) };
    let file = unsafe { cstr_to_str(zone.file_name) };
    let (category, fallback) = match kind {
        ZoneKind::Cpu { .. } => ("tracy.cpu", "<unnamed>"),
        ZoneKind::Gpu => ("tracy.gpu", "<unnamed gpu>"),
    };
    let name = [name, function]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or(fallback);
    let slice = RawSlice {
        start_ns: start,
        dur_ns: end - start,
        depth: zone.depth,
        name_id: collector.strings.intern(name),
        category_id: collector.strings.intern(category),
        correlation_key: None,
    };
    let (text, function) = match kind {
        ZoneKind::Cpu { text } => {
            let text = unsafe { cstr_to_str(text) };
            let mut annotation = |key: &str, value: &str| RawAnnotation {
                key_id: collector.strings.intern(key),
                value: AnnotationValue::String(collector.strings.intern(value)),
            };
            (
                (!text.is_empty()).then(|| annotation("text", text)),
                (!function.is_empty() && function != name)
                    .then(|| annotation("function", function)),
            )
        }
        ZoneKind::Gpu => (None, None),
    };
    let source = collector.source_annotation(zone.source_id, file, zone.line);
    let open = zone.open.then(|| collector.open_annotation());
    Some((slice, [text, function, source, open]))
}

unsafe extern "C" fn on_cpu_zone(
    ctx: *mut c_void,
    zone: *const InsightsTracyZone,
    text: *const c_char,
) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    if let Some((slice, annotations)) =
        unsafe { collect_zone(collector, zone, ZoneKind::Cpu { text }) }
        && let Some(track) = collector.current_cpu.as_mut()
    {
        let index = track.slices.len();
        track.slices.push(slice);
        track
            .annotations
            .extend(annotations.into_iter().flatten().map(|a| (index, a)));
    }
}

unsafe extern "C" fn on_cpu_thread_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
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
    let collector = &mut unsafe { callback_context(ctx) }.collector;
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
    zone: *const InsightsTracyZone,
    cpu_start_ns: i64,
    cpu_tid: u64,
) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    if let Some((slice, annotations)) = unsafe { collect_zone(collector, zone, ZoneKind::Gpu) }
        && let Some(track) = collector.current_gpu.as_mut()
    {
        let index = track.slices.len();
        track.slices.push(slice);
        track
            .annotations
            .extend(annotations.into_iter().flatten().map(|a| (index, a)));
        if cpu_start_ns >= 0 && cpu_tid != 0 {
            track.pending_flows.push(PendingGpuFlow {
                gpu_slice_orig_idx: index,
                cpu_tid,
                cpu_start_ns: cpu_start_ns as u64,
                gpu_start_ns: slice.start_ns,
            });
        }
    }
}

unsafe extern "C" fn on_gpu_ctx_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    if let Some(track) = collector.current_gpu.take() {
        collector.gpu_tracks.push(track);
    }
}

unsafe extern "C" fn on_plot_begin(ctx: *mut c_void, name: *const c_char, unit: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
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
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    let ts = time_ns as u64;
    collector.note_range(ts, ts.saturating_add(1));
    if let Some(counter) = collector.current_counter.as_mut() {
        counter.push_raw(ts, value);
    }
}

unsafe extern "C" fn on_plot_end(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let collector = &mut unsafe { callback_context(ctx) }.collector;
    if let Some(counter) = collector.current_counter.take()
        && !counter.is_empty()
    {
        // The collector normalizes counters once after releasing the Worker lock.
        collector.counters.push(counter);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_cpu_and_gpu_callbacks_keep_source_metadata_and_flow_endpoints() {
        let mut context = CallbackContext {
            collector: Collector::new(),
            live: None,
        };
        let ctx = std::ptr::from_mut(&mut context).cast::<c_void>();
        let cpu = InsightsTracyZone {
            start_ns: 100,
            end_ns: 150,
            name: c"Submit".as_ptr(),
            function_name: c"submit_gpu".as_ptr(),
            file_name: c"frame.cpp".as_ptr(),
            line: 42,
            depth: 0,
            source_id: -4,
            open: false,
        };
        let gpu = InsightsTracyZone {
            start_ns: 119,
            end_ns: 211,
            name: c"Draw".as_ptr(),
            open: true,
            ..cpu
        };
        // SAFETY: The context and both zone descriptors live through the
        // synchronous calls. Every string is a static NUL-terminated literal.
        unsafe {
            on_cpu_thread_begin(ctx, 4, c"Render".as_ptr());
            on_cpu_zone(ctx, &cpu, c"frame=1".as_ptr());
            on_cpu_thread_end(ctx);
            on_gpu_ctx_begin(ctx, 0, c"Graphics".as_ptr(), c"Vulkan".as_ptr());
            on_gpu_zone(ctx, &gpu, 110, 4);
            on_gpu_ctx_end(ctx);
        }
        let session = context.collector.into_session();
        assert_eq!(session.device.backend.as_deref(), Some("Vulkan"));
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(session.flows.len(), 1);
        let edge = &session.flows[0];
        assert_eq!((edge.src_ts_ns, edge.dst_ts_ns), (10, 19));
        for (track, name) in session.tracks.iter().zip(["Submit", "Draw"]) {
            assert_eq!(
                session.strings.get(track.slice(0, 0).unwrap().name_id),
                Some(name)
            );
            let annotations = track.annotations_for(0, 0);
            assert!(annotations.iter().any(|ann| session.strings.get(ann.key_id) == Some("source")
                && matches!(ann.value, AnnotationValue::String(id) if session.strings.get(id) == Some("frame.cpp:42"))));
            assert_eq!(
                annotations
                    .iter()
                    .any(|ann| session.strings.get(ann.key_id) == Some("tracy.open")),
                name == "Draw"
            );
        }
    }
}
