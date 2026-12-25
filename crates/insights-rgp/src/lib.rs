//! Native `.rgp` trace ingestor backed by upstream AMD `GPUOpen-Drivers/libamdrdf`.

mod queue;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

use insights_model::{
    AnnotationValue, CounterSample, CounterTrack, DeviceInfo, FrameRecord, RawAnnotation, RawSlice,
    SourceFormat, StringInterner, TraceSession, Track, TrackId, TrackKind,
};
use thiserror::Error;

// Force Cargo to link the shared vendored Zstandard library required by libamdrdf.
use insights_zstd_sys as _;

/// Synthetic fixture record layout for `QueueEvent` chunks (120 bytes, little-endian).
const QUEUE_EVENT_RECORD_SIZE: usize = 120;

/// Synthetic fixture record layout for `UserEvent` / `RgpMarker` chunks (96 bytes, little-endian).
const USER_EVENT_RECORD_SIZE: usize = 96;

/// Synthetic fixture record layout for `QueueInfo` chunks (40 bytes, little-endian).
const QUEUE_INFO_RECORD_SIZE: usize = 40;

#[derive(Debug, Error)]
pub enum RgpError {
    #[error("path contains interior NUL byte: {0}")]
    InvalidPath(String),
    #[error("failed to parse AMD RDF/RGP file: {0}")]
    ParseFailed(String),
}

/// Raw chunk extracted from an AMD RDF container via `libamdrdf`.
#[derive(Clone, Debug)]
pub struct RdfChunk {
    pub identifier: String,
    pub chunk_index: i64,
    pub version: u32,
    pub header: Vec<u8>,
    pub payload: Vec<u8>,
}

/// Input chunk descriptor for writing RDF/RGP containers via `libamdrdf`.
#[derive(Clone, Debug)]
pub struct RdfWriteChunk<'a> {
    pub identifier: &'a str,
    pub version: u32,
    pub header: &'a [u8],
    pub payload: &'a [u8],
    pub compressed: bool,
}

#[repr(C)]
struct InsightsRgpWriteChunk {
    identifier: *const c_char,
    version: u32,
    header_data: *const u8,
    header_size: usize,
    payload_data: *const u8,
    payload_size: usize,
    compressed: i32,
}

type InsightsRgpChunkCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    identifier: *const c_char,
    chunk_index: i64,
    version: u32,
    header_data: *const u8,
    header_size: usize,
    payload_data: *const u8,
    payload_size: usize,
);

unsafe extern "C" {
    fn insights_rgp_read_chunks(
        path: *const c_char,
        cb: InsightsRgpChunkCallback,
        ctx: *mut c_void,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;

    fn insights_rgp_write_chunks(
        path: *const c_char,
        chunks: *const InsightsRgpWriteChunk,
        chunk_count: usize,
        err_buf: *mut c_char,
        err_buf_len: usize,
    ) -> i32;
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    // SAFETY: Caller guarantees `ptr` is a valid NUL-terminated C string.
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

fn path_to_cstring(path: &Path) -> Result<CString, RgpError> {
    let path_str = path.to_string_lossy();
    CString::new(path_str.as_ref()).map_err(|_| RgpError::InvalidPath(path_str.into_owned()))
}

fn ffi_parse_error(err_buf: &[c_char], fallback: impl FnOnce() -> String) -> RgpError {
    // SAFETY: `err_buf` is zero-initialized and NUL-terminated by the C++ bridge.
    let msg = unsafe { cstr_to_str(err_buf.as_ptr()) };
    RgpError::ParseFailed(if msg.is_empty() {
        fallback()
    } else {
        msg.to_owned()
    })
}

unsafe extern "C" fn on_chunk(
    ctx: *mut c_void,
    identifier: *const c_char,
    chunk_index: i64,
    version: u32,
    header_data: *const u8,
    header_size: usize,
    payload_data: *const u8,
    payload_size: usize,
) {
    if ctx.is_null() {
        return;
    }
    let chunks = unsafe { &mut *(ctx as *mut Vec<RdfChunk>) };
    let id = unsafe { cstr_to_str(identifier) }
        .trim_end_matches('\0')
        .to_owned();
    let header = if !header_data.is_null() && header_size > 0 {
        unsafe { std::slice::from_raw_parts(header_data, header_size) }.to_vec()
    } else {
        Vec::new()
    };
    let payload = if !payload_data.is_null() && payload_size > 0 {
        unsafe { std::slice::from_raw_parts(payload_data, payload_size) }.to_vec()
    } else {
        Vec::new()
    };
    chunks.push(RdfChunk {
        identifier: id,
        chunk_index,
        version,
        header,
        payload,
    });
}

/// Maximum permitted RDF index table size (64 MiB -> ~1M chunk entries).
const MAX_RDF_INDEX_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum permitted RDF chunk header or payload size (compressed or uncompressed).
const MAX_RDF_CHUNK_BYTES: u64 = 256 * 1024 * 1024;

const RDF_HEADER_SIZE: u64 = 32;
const RDF_INDEX_ENTRY_SIZE: usize = 64;

fn validate_rdf_container(path: &Path) -> Result<(), RgpError> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).map_err(queue::io_err)?;
    let file_len = file.metadata().map_err(queue::io_err)?.len();
    if file_len < RDF_HEADER_SIZE {
        return Err(RgpError::ParseFailed("truncated RDF header".into()));
    }

    let mut header = [0_u8; RDF_HEADER_SIZE as usize];
    file.read_exact(&mut header).map_err(queue::io_err)?;
    if &header[..8] != b"AMD_RDF " && &header[..8] != b"RTA_DATA" {
        return Err(RgpError::ParseFailed("invalid RDF header magic".into()));
    }
    let version = u32::from_le_bytes(header[8..12].try_into().unwrap());
    if version != 3 {
        return Err(RgpError::ParseFailed(format!(
            "unsupported RDF version {version}"
        )));
    }
    let index_offset = i64::from_le_bytes(header[16..24].try_into().unwrap());
    let index_size = i64::from_le_bytes(header[24..32].try_into().unwrap());
    if index_offset < RDF_HEADER_SIZE as i64 || index_size < 0 {
        return Err(RgpError::ParseFailed("invalid RDF index bounds".into()));
    }
    let index_offset = index_offset as u64;
    let index_size = index_size as u64;
    if index_size > MAX_RDF_INDEX_BYTES
        || !index_size.is_multiple_of(RDF_INDEX_ENTRY_SIZE as u64)
        || index_offset
            .checked_add(index_size)
            .is_none_or(|end| end > file_len)
    {
        return Err(RgpError::ParseFailed(
            "RDF index exceeds file bounds or size limit".into(),
        ));
    }

    file.seek(SeekFrom::Start(index_offset))
        .map_err(queue::io_err)?;
    let mut index_bytes = vec![0_u8; index_size as usize];
    file.read_exact(&mut index_bytes).map_err(queue::io_err)?;

    for entry in index_bytes.as_chunks::<RDF_INDEX_ENTRY_SIZE>().0 {
        let compression = entry[16];
        if compression > 1 {
            return Err(RgpError::ParseFailed(format!(
                "unsupported RDF chunk compression {compression}"
            )));
        }
        let check_span =
            |offset_off: usize, size_off: usize, label: &str| -> Result<u64, RgpError> {
                let offset =
                    i64::from_le_bytes(entry[offset_off..offset_off + 8].try_into().unwrap());
                let size = i64::from_le_bytes(entry[size_off..size_off + 8].try_into().unwrap());
                if offset < 0 || size < 0 {
                    return Err(RgpError::ParseFailed(format!(
                        "negative RDF chunk {label} offset or size"
                    )));
                }
                let offset = offset as u64;
                let size = size as u64;
                if size > MAX_RDF_CHUNK_BYTES {
                    return Err(RgpError::ParseFailed(format!(
                        "RDF chunk {label} size {size} exceeds {MAX_RDF_CHUNK_BYTES}-byte limit"
                    )));
                }
                if size > 0 && offset.checked_add(size).is_none_or(|end| end > file_len) {
                    return Err(RgpError::ParseFailed(format!(
                        "RDF chunk {label} exceeds file bounds"
                    )));
                }
                Ok(size)
            };

        let _ = check_span(24, 32, "header")?;
        let _ = check_span(40, 48, "data")?;
        let uncompressed = i64::from_le_bytes(entry[56..64].try_into().unwrap());
        if uncompressed < 0 || (uncompressed as u64) > MAX_RDF_CHUNK_BYTES {
            return Err(RgpError::ParseFailed(
                "RDF uncompressed chunk size exceeds limit".into(),
            ));
        }
    }
    Ok(())
}

/// Reads all chunks (transparently Zstd-decompressed by `libamdrdf`) from an `.rgp` RDF container.
pub fn read_chunks(path: &Path) -> Result<Vec<RdfChunk>, RgpError> {
    validate_rdf_container(path)?;
    let c_path = path_to_cstring(path)?;

    let mut chunks = Vec::new();
    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_rgp_read_chunks(
            c_path.as_ptr(),
            on_chunk,
            (&mut chunks as *mut Vec<RdfChunk>).cast::<c_void>(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        return Err(ffi_parse_error(&err_buf, || {
            format!("libamdrdf returned error code {rc}")
        }));
    }
    Ok(chunks)
}

/// Writes an AMD RDF container file using upstream `libamdrdf`'s `rdf::ChunkFileWriter`.
pub fn write_chunks(path: &Path, chunks: &[RdfWriteChunk<'_>]) -> Result<(), RgpError> {
    let c_path = path_to_cstring(path)?;

    let mut c_ids = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        c_ids.push(
            CString::new(chunk.identifier)
                .map_err(|_| RgpError::InvalidPath(chunk.identifier.to_owned()))?,
        );
    }

    let ffi_chunks: Vec<InsightsRgpWriteChunk> = chunks
        .iter()
        .zip(c_ids.iter())
        .map(|(chunk, c_id)| InsightsRgpWriteChunk {
            identifier: c_id.as_ptr(),
            version: chunk.version,
            header_data: if chunk.header.is_empty() {
                std::ptr::null()
            } else {
                chunk.header.as_ptr()
            },
            header_size: chunk.header.len(),
            payload_data: if chunk.payload.is_empty() {
                std::ptr::null()
            } else {
                chunk.payload.as_ptr()
            },
            payload_size: chunk.payload.len(),
            compressed: i32::from(chunk.compressed),
        })
        .collect();

    let mut err_buf = [0 as c_char; 512];
    let rc = unsafe {
        insights_rgp_write_chunks(
            c_path.as_ptr(),
            ffi_chunks.as_ptr(),
            ffi_chunks.len(),
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != 0 {
        return Err(ffi_parse_error(&err_buf, || {
            format!("libamdrdf writer returned error code {rc}")
        }));
    }
    Ok(())
}

/// Parses an AMD Radeon GPU Profiler (`.rgp`) capture file via `libamdrdf` into [`TraceSession`].
pub fn parse_file(path: &Path) -> Result<TraceSession, RgpError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(queue::io_err)?;
    let mut magic = [0; 8];
    file.read_exact(&mut magic).map_err(queue::io_err)?;
    if &magic[..4] == b"B00P" {
        return queue::legacy(file);
    }
    if &magic != b"AMD_RDF " && &magic != b"RTA_DATA" {
        return Err(RgpError::ParseFailed("unknown capture container".into()));
    }
    let chunks = read_chunks(path)?;
    // The test writer uses an explicitly private chunk version. Never guess
    // real vendor record layout from its payload length.
    if chunks
        .iter()
        .any(|c| c.identifier == "AsicInfo" && c.version == 0xec01)
    {
        return Ok(decode_chunks(&chunks));
    }
    queue::rdf(&chunks)
}

struct PendingQueueTrack {
    name: String,
    slices: Vec<RawSlice>,
    annotations: Vec<(usize, RawAnnotation)>,
}

struct ChunkDecoder {
    freq_hz: u64,
    queue_names: BTreeMap<u32, String>,
    queue_tracks: BTreeMap<u32, PendingQueueTrack>,
    present_timestamps: Vec<u64>,
    strings: StringInterner,
    min_ts: u64,
    max_ts: u64,
    has_ts: bool,
}

impl ChunkDecoder {
    fn new(freq_hz: u64, queue_names: BTreeMap<u32, String>) -> Self {
        Self {
            freq_hz,
            queue_names,
            queue_tracks: BTreeMap::new(),
            present_timestamps: Vec::new(),
            strings: StringInterner::default(),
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

    fn queue_track_mut(&mut self, queue_idx: u32) -> &mut PendingQueueTrack {
        let queue_names = &self.queue_names;
        self.queue_tracks.entry(queue_idx).or_insert_with(|| {
            let name = queue_names
                .get(&queue_idx)
                .cloned()
                .unwrap_or_else(|| format!("Graphics Queue #{queue_idx}"));
            PendingQueueTrack {
                name,
                slices: Vec::new(),
                annotations: Vec::new(),
            }
        })
    }

    fn parse_queue_events(&mut self, payload: &[u8]) {
        for record in payload.as_chunks::<QUEUE_EVENT_RECORD_SIZE>().0 {
            let event_type = read_u32_le(record, 0).unwrap_or(0);
            let cb_id = read_u32_le(record, 4).unwrap_or(0);
            let frame_index = read_u64_le(record, 8).unwrap_or(0);
            let queue_idx = read_u32_le(record, 16).unwrap_or(0);
            let _submit_sub_idx = read_u32_le(record, 20).unwrap_or(0);
            let api_id = read_u64_le(record, 24).unwrap_or(0);
            let _cpu_ts = read_u64_le(record, 32).unwrap_or(0);
            let gpu_start_tick = read_u64_le(record, 40).unwrap_or(0);
            let gpu_end_tick = read_u64_le(record, 48).unwrap_or(gpu_start_tick);
            let custom_name = read_cstr_slice(&record[56..120]);

            let start_ns = ticks_to_ns(gpu_start_tick, self.freq_hz);
            let end_ns = ticks_to_ns(gpu_end_tick.max(gpu_start_tick), self.freq_hz);
            self.note_range(start_ns, end_ns);

            if event_type == 3 {
                self.present_timestamps.push(end_ns);
            }

            let (kind_label, default_name) = match event_type {
                0 => ("cmd_buf_submit", format!("CmdBufSubmit #{cb_id}")),
                1 => ("signal_semaphore", "SignalSemaphore".to_owned()),
                2 => ("wait_semaphore", "WaitSemaphore".to_owned()),
                3 => ("present", format!("Present Frame {frame_index}")),
                4 => ("render_pass", format!("RenderPass #{cb_id}")),
                5 => ("barrier", "PipelineBarrier".to_owned()),
                _ => ("queue_event", format!("QueueEvent #{event_type}")),
            };
            let slice_name = if !custom_name.is_empty() {
                custom_name.to_owned()
            } else {
                default_name
            };

            let name_id = self.strings.intern(&slice_name);
            let category_id = self.strings.intern("rgp.queue");
            let kind_key = self.strings.intern("rgp.event_type");
            let kind_val = self.strings.intern(kind_label);
            let cb_key = self.strings.intern("rgp.cb_id");

            let track = self.queue_track_mut(queue_idx);
            let orig_idx = track.slices.len();
            track.slices.push(RawSlice {
                start_ns,
                dur_ns: end_ns.saturating_sub(start_ns),
                depth: 0,
                name_id,
                category_id,
                correlation_key: (api_id != 0).then_some(api_id),
            });
            track.annotations.push((
                orig_idx,
                RawAnnotation {
                    key_id: kind_key,
                    value: AnnotationValue::String(kind_val),
                },
            ));
            if cb_id != 0 {
                track.annotations.push((
                    orig_idx,
                    RawAnnotation {
                        key_id: cb_key,
                        value: AnnotationValue::Uint(cb_id as u64),
                    },
                ));
            }
        }
    }

    fn parse_user_events(&mut self, payload: &[u8]) {
        for record in payload.as_chunks::<USER_EVENT_RECORD_SIZE>().0 {
            let queue_idx = read_u32_le(record, 0).unwrap_or(0);
            let depth = read_u16_le(record, 4).unwrap_or(1);
            let gpu_start_tick = read_u64_le(record, 8).unwrap_or(0);
            let gpu_end_tick = read_u64_le(record, 16).unwrap_or(gpu_start_tick);
            let marker_name = read_cstr_slice(&record[24..88]);
            let api_id = read_u64_le(record, 88).unwrap_or(0);

            let start_ns = ticks_to_ns(gpu_start_tick, self.freq_hz);
            let end_ns = ticks_to_ns(gpu_end_tick.max(gpu_start_tick), self.freq_hz);
            self.note_range(start_ns, end_ns);

            let name_id = self.strings.intern(if marker_name.is_empty() {
                "RGP Marker"
            } else {
                marker_name
            });
            let category_id = self.strings.intern("rgp.marker");

            let track = self.queue_track_mut(queue_idx);
            track.slices.push(RawSlice {
                start_ns,
                dur_ns: end_ns.saturating_sub(start_ns),
                depth,
                name_id,
                category_id,
                correlation_key: (api_id != 0).then_some(api_id),
            });
        }
    }
}

fn decode_chunks(chunks: &[RdfChunk]) -> TraceSession {
    let mut device = DeviceInfo {
        name: None,
        vendor: Some("AMD".to_owned()),
        backend: None,
    };
    let mut gpu_timestamp_freq: u64 = 1_000_000_000;
    let mut queue_names: BTreeMap<u32, String> = BTreeMap::new();
    let mut sqtt_samples: Vec<CounterSample> = Vec::new();
    let mut clock_samples: Vec<CounterSample> = Vec::new();

    // First pass: metadata chunks (`AsicInfo`, `SystemInfo`, `ApiInfo`, `QueueInfo`).
    for chunk in chunks {
        match chunk.identifier.as_str() {
            "AsicInfo" => {
                parse_asic_info(
                    &chunk.payload,
                    &mut device,
                    &mut gpu_timestamp_freq,
                    &mut clock_samples,
                );
            }
            "SystemInfo" => {
                parse_system_info(&chunk.payload, &mut device);
            }
            "ApiInfo" => {
                parse_api_info(&chunk.payload, &mut device);
            }
            "QueueInfo" => {
                parse_queue_info(&chunk.payload, &mut queue_names);
            }
            _ => {}
        }
    }

    let mut decoder = ChunkDecoder::new(gpu_timestamp_freq, queue_names);

    // Second pass: timeline events, markers, and SQTT buffer descriptors.
    for chunk in chunks {
        match chunk.identifier.as_str() {
            "QueueEvent" => decoder.parse_queue_events(&chunk.payload),
            "UserEvent" | "RgpMarker" => decoder.parse_user_events(&chunk.payload),
            "SqttDesc" | "SqttData" | "SQTT" => {
                let se_index = read_u32_le(&chunk.header, 0)
                    .or_else(|| u32::try_from(chunk.chunk_index).ok())
                    .unwrap_or(0);
                let byte_count = read_u64_le(&chunk.header, 8)
                    .filter(|&v| v > 0)
                    .unwrap_or(chunk.payload.len() as u64);
                sqtt_samples.push(CounterSample {
                    timestamp_ns: se_index as u64,
                    value: byte_count as f64,
                });
            }
            _ => {}
        }
    }

    let ChunkDecoder {
        queue_names,
        queue_tracks,
        mut present_timestamps,
        mut strings,
        min_ts,
        max_ts,
        has_ts,
        ..
    } = decoder;

    let base_ts = if has_ts { min_ts } else { 0 };
    let mut tracks = Vec::new();
    let mut next_track_id: TrackId = 0;

    for (queue_idx, mut pending) in queue_tracks {
        if pending.slices.is_empty() {
            continue;
        }
        for slice in &mut pending.slices {
            slice.start_ns = slice.start_ns.saturating_sub(base_ts);
        }
        let queue_name = queue_names.get(&queue_idx).cloned().unwrap_or(pending.name);
        let name_id = strings.intern(&queue_name);
        let id = next_track_id;
        next_track_id += 1;
        let (track, _) = Track::from_raw_slices_detailed(
            id,
            name_id,
            TrackKind::GpuQueue { queue_name },
            None,
            pending.slices,
            pending.annotations,
        );
        tracks.push(track);
    }

    present_timestamps.sort_unstable();
    present_timestamps.dedup();
    let mut frames = Vec::new();
    if present_timestamps.len() >= 2 {
        for (idx, pair) in present_timestamps.windows(2).enumerate() {
            let start = pair[0].saturating_sub(base_ts);
            let end = pair[1].saturating_sub(base_ts);
            if end > start {
                frames.push(FrameRecord {
                    frame_number: idx as u64,
                    start_ns: start,
                    end_ns: end,
                });
            }
        }
    } else if let Some(&present_ts) = present_timestamps.first()
        && has_ts
        && present_ts > base_ts
    {
        frames.push(FrameRecord {
            frame_number: 0,
            start_ns: 0,
            end_ns: present_ts.saturating_sub(base_ts),
        });
    }

    let mut counters = Vec::new();
    if !clock_samples.is_empty() {
        let track = CounterTrack::new(
            "GPU Shader Core Clock".to_owned(),
            Some("MHz".to_owned()),
            clock_samples,
        );
        if !track.samples.is_empty() {
            counters.push(track);
        }
    }
    if !sqtt_samples.is_empty() {
        let track = CounterTrack::new(
            "SQTT Shader Engine Bytes".to_owned(),
            Some("bytes".to_owned()),
            sqtt_samples,
        );
        if !track.samples.is_empty() {
            counters.push(track);
        }
    }

    TraceSession {
        source_format: SourceFormat::RadeonGpuProfiler,
        metadata: Default::default(),
        checkpoints: Vec::new(),
        resources: Vec::new(),
        warnings: Vec::new(),
        device,
        start_ns: 0,
        end_ns: max_ts.saturating_sub(base_ts),
        strings,
        frames,
        tracks,
        counters,
        flows: Vec::new(),
        correlation_anchors: Vec::new(),
    }
}

fn ticks_to_ns(ticks: u64, freq_hz: u64) -> u64 {
    if freq_hz == 0 || freq_hz == 1_000_000_000 {
        return ticks;
    }
    u64::try_from((ticks as u128).saturating_mul(1_000_000_000) / (freq_hz as u128))
        .unwrap_or(u64::MAX)
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(slice))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(slice))
}

fn read_u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(slice))
}

fn read_cstr_slice(bytes: &[u8]) -> &str {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("").trim()
}

fn parse_asic_info(
    payload: &[u8],
    device: &mut DeviceInfo,
    gpu_timestamp_freq: &mut u64,
    clock_samples: &mut Vec<CounterSample>,
) {
    if let Some(shader_clock_hz) = read_u64_le(payload, 0)
        && shader_clock_hz > 0
    {
        let mhz = if shader_clock_hz > 100_000 {
            shader_clock_hz as f64 / 1_000_000.0
        } else {
            shader_clock_hz as f64
        };
        clock_samples.push(CounterSample {
            timestamp_ns: 0,
            value: mhz,
        });
    }
    if let Some(name_bytes) = payload.get(44..300) {
        let name = read_cstr_slice(name_bytes);
        if !name.is_empty() {
            device.name = Some(name.to_owned());
        }
    }
    if let Some(freq) = read_u64_le(payload, 300)
        && freq > 0
    {
        *gpu_timestamp_freq = freq;
    }
}

fn parse_system_info(payload: &[u8], device: &mut DeviceInfo) {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return;
    };
    if device.name.is_none()
        && let Some(name) = value
            .get("gpus")
            .and_then(|g| g.as_array())
            .and_then(|arr| arr.first())
            .and_then(|gpu| gpu.get("name"))
            .and_then(|n| n.as_str())
    {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            device.name = Some(trimmed.to_owned());
        }
    }
    if device.backend.is_none()
        && let Some(backend) = value.get("api").and_then(|v| v.as_str())
    {
        let trimmed = backend.trim();
        if !trimmed.is_empty() {
            device.backend = Some(trimmed.to_owned());
        }
    }
}

fn parse_api_info(payload: &[u8], device: &mut DeviceInfo) {
    let Some(api_type) = read_u32_le(payload, 0) else {
        return;
    };
    let name = match api_type {
        0 => "Direct3D 12",
        1 => "Vulkan",
        2 => "Generic",
        3 => "OpenCL",
        4 => "HIP",
        _ => return,
    };
    let version_suffix = match (read_u16_le(payload, 4), read_u16_le(payload, 6)) {
        (Some(major), Some(minor)) if major > 0 => format!(" {major}.{minor}"),
        _ => String::new(),
    };
    device.backend = Some(format!("{name}{version_suffix}"));
}

fn parse_queue_info(payload: &[u8], queue_names: &mut BTreeMap<u32, String>) {
    for chunk in payload.as_chunks::<QUEUE_INFO_RECORD_SIZE>().0 {
        let Some(index) = read_u32_le(chunk, 0) else {
            continue;
        };
        let queue_type = read_u32_le(chunk, 4).unwrap_or(0);
        let custom_name = read_cstr_slice(&chunk[8..40]);
        let resolved = if !custom_name.is_empty() {
            custom_name.to_owned()
        } else {
            let prefix = match queue_type {
                0 => "Graphics Queue",
                1 => "Compute Queue",
                2 => "DMA Queue",
                _ => "GPU Queue",
            };
            format!("{prefix} #{index}")
        };
        queue_names.insert(index, resolved);
    }
}

/// Writes a valid Zstd-compressed sample `.rgp` RDF capture file using upstream `libamdrdf`
/// (intended for integration tests and CLI smoke tests).
pub fn write_sample_file(path: &Path) -> Result<(), RgpError> {
    let mut asic = vec![0_u8; 308];
    // Shader core clock = 2450 MHz (in Hz)
    asic[0..8].copy_from_slice(&2_450_000_000_u64.to_le_bytes());
    let gpu_name = b"AMD Radeon RX 7900 XTX";
    asic[44..44 + gpu_name.len()].copy_from_slice(gpu_name);
    // GPU timestamp frequency = 100 MHz (10 ns per tick)
    asic[300..308].copy_from_slice(&100_000_000_u64.to_le_bytes());

    let mut api = vec![0_u8; 8];
    api[0..4].copy_from_slice(&1_u32.to_le_bytes()); // Vulkan
    api[4..6].copy_from_slice(&1_u16.to_le_bytes());
    api[6..8].copy_from_slice(&3_u16.to_le_bytes());

    let mut queue_info = Vec::new();
    for (idx, qtype, label) in [
        (0_u32, 0_u32, "Universal Graphics"),
        (1_u32, 1_u32, "Async Compute"),
    ] {
        let mut rec = [0_u8; QUEUE_INFO_RECORD_SIZE];
        rec[0..4].copy_from_slice(&idx.to_le_bytes());
        rec[4..8].copy_from_slice(&qtype.to_le_bytes());
        let bytes = label.as_bytes();
        rec[8..8 + bytes.len()].copy_from_slice(bytes);
        queue_info.extend_from_slice(&rec);
    }

    let make_queue_event = |event_type: u32,
                            cb_id: u32,
                            frame_idx: u64,
                            queue_idx: u32,
                            start_tick: u64,
                            end_tick: u64,
                            label: &str| {
        let mut rec = [0_u8; QUEUE_EVENT_RECORD_SIZE];
        rec[0..4].copy_from_slice(&event_type.to_le_bytes());
        rec[4..8].copy_from_slice(&cb_id.to_le_bytes());
        rec[8..16].copy_from_slice(&frame_idx.to_le_bytes());
        rec[16..20].copy_from_slice(&queue_idx.to_le_bytes());
        rec[40..48].copy_from_slice(&start_tick.to_le_bytes());
        rec[48..56].copy_from_slice(&end_tick.to_le_bytes());
        let bytes = label.as_bytes();
        rec[56..56 + bytes.len().min(63)].copy_from_slice(&bytes[..bytes.len().min(63)]);
        rec
    };

    // At 100 MHz: 100_000 ticks = 1.0 ms
    let mut queue_events = Vec::new();
    queue_events.extend_from_slice(&make_queue_event(
        0,
        101,
        0,
        0,
        100_000,
        650_000,
        "Frame0_GraphicsSubmit",
    ));
    queue_events.extend_from_slice(&make_queue_event(
        5,
        101,
        0,
        0,
        650_000,
        690_000,
        "Barrier: DepthToSampled",
    ));
    queue_events.extend_from_slice(&make_queue_event(3, 0, 0, 0, 700_000, 720_000, "Present"));
    queue_events.extend_from_slice(&make_queue_event(
        0,
        201,
        1,
        0,
        800_000,
        1_450_000,
        "Frame1_GraphicsSubmit",
    ));
    queue_events.extend_from_slice(&make_queue_event(
        3, 0, 1, 0, 1_500_000, 1_520_000, "Present",
    ));
    queue_events.extend_from_slice(&make_queue_event(
        0,
        301,
        0,
        1,
        150_000,
        450_000,
        "AsyncLightCull",
    ));

    let make_user_event =
        |queue_idx: u32, depth: u16, start_tick: u64, end_tick: u64, name: &str| {
            let mut rec = [0_u8; USER_EVENT_RECORD_SIZE];
            rec[0..4].copy_from_slice(&queue_idx.to_le_bytes());
            rec[4..6].copy_from_slice(&depth.to_le_bytes());
            rec[8..16].copy_from_slice(&start_tick.to_le_bytes());
            rec[16..24].copy_from_slice(&end_tick.to_le_bytes());
            let bytes = name.as_bytes();
            rec[24..24 + bytes.len().min(63)].copy_from_slice(&bytes[..bytes.len().min(63)]);
            rec
        };

    let mut user_events = Vec::new();
    user_events.extend_from_slice(&make_user_event(0, 1, 120_000, 340_000, "ShadowPass"));
    user_events.extend_from_slice(&make_user_event(0, 1, 350_000, 620_000, "GBufferPass"));

    let mut sqtt_header = [0_u8; 16];
    sqtt_header[0..4].copy_from_slice(&0_u32.to_le_bytes());
    sqtt_header[8..16].copy_from_slice(&4096_u64.to_le_bytes());
    let sqtt_payload = vec![0x5A_u8; 128];

    let chunks = [
        RdfWriteChunk {
            identifier: "AsicInfo",
            version: 0xec01,
            header: &[],
            payload: &asic,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "ApiInfo",
            version: 1,
            header: &[],
            payload: &api,
            compressed: false,
        },
        RdfWriteChunk {
            identifier: "QueueInfo",
            version: 1,
            header: &[],
            payload: &queue_info,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &queue_events,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "UserEvent",
            version: 1,
            header: &[],
            payload: &user_events,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "SqttDesc",
            version: 1,
            header: &sqtt_header,
            payload: &sqtt_payload,
            compressed: true,
        },
    ];

    write_chunks(path, &chunks)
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
            "insights-rgp-{}-{nanos}{suffix}",
            std::process::id()
        ))
    }

    #[test]
    fn rejects_invalid_or_missing_rgp_file() {
        let missing = unique_temp_path("-missing.rgp");
        assert!(parse_file(&missing).is_err());

        let bad = unique_temp_path("-bad.rgp");
        std::fs::write(&bad, b"not an rdf chunk container").expect("write bad file");
        let err = parse_file(&bad).expect_err("corrupt RDF container must fail");
        let _ = std::fs::remove_file(&bad);
        assert!(err.to_string().contains("failed to parse AMD RDF/RGP file"));
    }

    #[test]
    fn round_trips_zstd_compressed_rdf_rgp_capture() {
        let path = unique_temp_path("-sample.rgp");
        write_sample_file(&path).expect("write compressed RDF/RGP file via libamdrdf");

        let chunks = read_chunks(&path).expect("read chunks via libamdrdf");
        assert_eq!(chunks.len(), 6);

        let session = parse_file(&path).expect("parse RGP session via libamdrdf");
        let _ = std::fs::remove_file(&path);

        assert_eq!(session.source_format, SourceFormat::RadeonGpuProfiler);
        assert_eq!(
            session.device.name.as_deref(),
            Some("AMD Radeon RX 7900 XTX")
        );
        assert_eq!(session.device.vendor.as_deref(), Some("AMD"));
        assert_eq!(session.device.backend.as_deref(), Some("Vulkan 1.3"));
        assert_eq!(session.start_ns, 0);
        assert_eq!(session.end_ns, 14_200_000);
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(session.frames.len(), 1);
        assert_eq!(session.frames[0].duration_ns(), 8_000_000);

        let gfx = session
            .tracks
            .iter()
            .find(|t| session.strings.get(t.name_id) == Some("Universal Graphics"))
            .expect("Universal Graphics queue present");
        assert_eq!(gfx.depth_count(), 2);
        assert!(
            gfx.lanes[1]
                .slices
                .iter()
                .any(|s| session.strings.get(s.name_id) == Some("ShadowPass"))
        );
        assert!(
            gfx.lanes[0]
                .slices
                .iter()
                .any(|s| session.strings.get(s.name_id) == Some("Barrier: DepthToSampled"))
        );

        assert_eq!(session.counters.len(), 2);
        assert!(session.counters.iter().any(
            |c| c.name == "GPU Shader Core Clock" && (c.samples[0].value - 2450.0).abs() < 0.1
        ));
        assert!(
            session
                .counters
                .iter()
                .any(|c| c.name == "SQTT Shader Engine Bytes"
                    && (c.samples[0].value - 4096.0).abs() < 0.1)
        );
    }

    #[test]
    fn rejects_corrupt_rdf_headers_and_oversized_chunks_without_oom() {
        // 32-byte RDF header: identifier[8], version(4), reserved(4), indexOffset(8), indexSize(8).
        let header = |index_offset: i64, index_size: i64| -> Vec<u8> {
            let mut header = Vec::new();
            header.extend_from_slice(b"AMD_RDF ");
            header.extend_from_slice(&3_u32.to_le_bytes()); // version
            header.extend_from_slice(&0_u32.to_le_bytes()); // reserved
            header.extend_from_slice(&index_offset.to_le_bytes());
            header.extend_from_slice(&index_size.to_le_bytes());
            header
        };

        // 1. Huge indexSize beyond file length must be rejected before libamdrdf allocates.
        let huge_index = header(32, 100 * 1024 * 1024 * 1024); // indexSize = 100 GiB
        let path1 = unique_temp_path("-huge-index.rgp");
        std::fs::write(&path1, &huge_index).unwrap();
        let err1 = parse_file(&path1).expect_err("huge index must fail cleanly");
        let _ = std::fs::remove_file(&path1);
        assert!(
            err1.to_string()
                .contains("RDF index exceeds file bounds or size limit"),
            "unexpected error: {err1}"
        );

        // 2. Single chunk entry claiming >256 MiB uncompressed size must be rejected.
        let mut bad_chunk = header(32, 64); // indexOffset = 32, indexSize = 1 entry
        // 64-byte IndexEntry: identifier[16], compression(1), reserved(3), version(4),
        // headerOffset(8), headerSize(8), chunkOffset(8), chunkSize(8), uncompressedSize(8)
        let mut entry = [0_u8; 64];
        entry[..8].copy_from_slice(b"SQTTDATA");
        entry[20..24].copy_from_slice(&1_u32.to_le_bytes()); // version
        entry[40..48].copy_from_slice(&96_i64.to_le_bytes()); // chunkOffset
        entry[48..56].copy_from_slice(&16_i64.to_le_bytes()); // chunkSize
        entry[56..64].copy_from_slice(&(512_i64 * 1024 * 1024).to_le_bytes()); // uncompressedSize = 512 MiB
        bad_chunk.extend_from_slice(&entry);
        bad_chunk.extend_from_slice(&[0_u8; 16]); // backing bytes for the declared chunk span
        let path2 = unique_temp_path("-huge-chunk.rgp");
        std::fs::write(&path2, &bad_chunk).unwrap();
        let err2 = parse_file(&path2).expect_err("oversized chunk must fail cleanly");
        let _ = std::fs::remove_file(&path2);
        assert!(
            err2.to_string()
                .contains("RDF uncompressed chunk size exceeds limit"),
            "unexpected error: {err2}"
        );

        // 3. ticks_to_ns must saturate instead of wrapping on extreme tick counts.
        assert_eq!(ticks_to_ns(u64::MAX, 1), u64::MAX);
    }
}
