//! Native `.rgp` trace ingestor backed by upstream AMD `GPUOpen-Drivers/libamdrdf`.

mod queue;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;

use insights_model::{DeviceInfo, TraceSession};
use thiserror::Error;

// Force Cargo to link `zstd-sys` required by libamdrdf.
use zstd_sys as _;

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
    queue::rdf(&chunks)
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

fn parse_legacy_api_info(payload: &[u8], device: &mut DeviceInfo) {
    let Some(api_type) = read_u32_le(payload, 0) else {
        return;
    };
    // Mesa `enum sqtt_api_type` (ac_rgp.c)
    let name = match api_type {
        0 => "Direct3D 12",
        1 => "Vulkan",
        2 => "Generic",
        3 => "OpenCL",
        _ => return,
    };
    let version_suffix = match (read_u16_le(payload, 4), read_u16_le(payload, 6)) {
        (Some(major), Some(minor)) if major > 0 => format!(" {major}.{minor}"),
        _ => String::new(),
    };
    device.backend = Some(format!("{name}{version_suffix}"));
}

fn parse_pal_api_info(payload: &[u8], device: &mut DeviceInfo) {
    let Some(api_type) = read_u32_le(payload, 0) else {
        return;
    };
    // AMD PAL `GpuUtil::TraceChunk::ApiType` (apiInfoTraceSource.h, version 2)
    let name = match api_type {
        0 => "Generic",
        1 => "Direct3D 9",
        2 => "Direct3D 11",
        3 => "Direct3D 12",
        4 => "Vulkan",
        5 => "OpenGL",
        6 => "OpenCL",
        8 => "HIP",
        _ => return,
    };
    let version_suffix = match (read_u16_le(payload, 4), read_u16_le(payload, 6)) {
        (Some(major), Some(minor)) if major > 0 => format!(" {major}.{minor}"),
        _ => String::new(),
    };
    device.backend = Some(format!("{name}{version_suffix}"));
}

/// Writes a valid Zstd-compressed sample `.rgp` RDF capture file using upstream `libamdrdf`
/// and genuine PAL `AsicInfo` (v3) / `QueueInfo` (v1) / `QueueEvent` (v1) chunk layouts.
pub fn write_sample_file(path: &Path) -> Result<(), RgpError> {
    const PCI_ID: u32 = 0x744c;

    let mut asic = vec![0_u8; 416];
    asic[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
    // GPU timestamp frequency = 100 MHz (10 ns per tick)
    asic[24..32].copy_from_slice(&100_000_000_u64.to_le_bytes());
    let gpu_name = b"AMD Radeon RX 7900 XTX";
    asic[160..160 + gpu_name.len()].copy_from_slice(gpu_name);

    let system_info = br#"{"api":"Vulkan 1.3"}"#;

    let make_queue_info = |queue_id: u64, queue_type: u8| {
        let mut rec = [0_u8; 32];
        rec[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        rec[8..16].copy_from_slice(&queue_id.to_le_bytes());
        rec[24] = queue_type;
        rec
    };
    let gfx_queue = make_queue_info(0, 1); // Graphics
    let compute_queue = make_queue_info(1, 2); // Compute

    let make_queue_event = |queue: u64, kind: u32, frame: u64, api: u64, start: u64, end: u64| {
        let mut rec = [0_u8; 72];
        rec[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        rec[8..16].copy_from_slice(&queue.to_le_bytes());
        rec[16..20].copy_from_slice(&kind.to_le_bytes());
        rec[24..32].copy_from_slice(&frame.to_le_bytes());
        rec[40..48].copy_from_slice(&api.to_le_bytes());
        rec[56..64].copy_from_slice(&start.to_le_bytes());
        rec[64..72].copy_from_slice(&end.to_le_bytes());
        rec
    };

    // At 100 MHz: 100_000 ticks = 1.0 ms.
    let ev_f0_gfx = make_queue_event(0, 0, 0, 101, 100_000, 650_000);
    let ev_f0_present = make_queue_event(0, 3, 0, 0, 700_000, 700_000);
    let ev_f1_gfx = make_queue_event(0, 0, 1, 201, 800_000, 1_450_000);
    let ev_f1_present = make_queue_event(0, 3, 1, 0, 1_500_000, 1_500_000);
    let ev_f0_compute = make_queue_event(1, 0, 0, 301, 150_000, 450_000);

    let chunks = [
        RdfWriteChunk {
            identifier: "AsicInfo",
            version: 3,
            header: &[],
            payload: &asic,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "SystemInfo",
            version: 1,
            header: &[],
            payload: system_info,
            compressed: false,
        },
        RdfWriteChunk {
            identifier: "QueueInfo",
            version: 1,
            header: &[],
            payload: &gfx_queue,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueInfo",
            version: 1,
            header: &[],
            payload: &compute_queue,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &ev_f0_gfx,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &ev_f0_present,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &ev_f1_gfx,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &ev_f1_present,
            compressed: true,
        },
        RdfWriteChunk {
            identifier: "QueueEvent",
            version: 1,
            header: &[],
            payload: &ev_f0_compute,
            compressed: true,
        },
    ];

    write_chunks(path, &chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::SourceFormat;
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
        assert!(err.to_string().contains("unknown capture container"));
    }

    #[test]
    fn round_trips_zstd_compressed_rdf_rgp_capture() {
        let path = unique_temp_path("-sample.rgp");
        write_sample_file(&path).expect("write compressed RDF/RGP file via libamdrdf");

        let chunks = read_chunks(&path).expect("read chunks via libamdrdf");
        assert_eq!(chunks.len(), 9);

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
        assert_eq!(session.end_ns, 14_000_000);
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(session.frames.len(), 1);
        assert_eq!(session.frames[0].duration_ns(), 8_000_000);

        let gfx = session
            .tracks
            .iter()
            .find(|t| session.strings.get(t.name_id) == Some("Graphics Queue 0"))
            .expect("Graphics Queue 0 present");
        let gfx_lanes = gfx.lanes();
        assert_eq!(gfx_lanes[0].len(), 2);
        assert_eq!(gfx_lanes[0].dur_ns(0), 5_500_000);
        assert_eq!(
            session.strings.get(gfx_lanes[0].name_id(0)),
            Some("Command buffer")
        );

        let compute = session
            .tracks
            .iter()
            .find(|t| session.strings.get(t.name_id) == Some("Compute Queue 1"))
            .expect("Compute Queue 1 present");
        let compute_lanes = compute.lanes();
        assert_eq!(compute_lanes[0].len(), 1);
        assert_eq!(compute_lanes[0].dur_ns(0), 3_000_000);
        assert_eq!(session.checkpoints.len(), 2);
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

    #[test]
    fn decodes_pal_api_info_clock_calibration_and_user_markers() {
        const PCI_ID: u32 = 0x744c;
        let mut asic = vec![0_u8; 416];
        asic[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        asic[24..32].copy_from_slice(&100_000_000_u64.to_le_bytes());
        let gpu_name = b"AMD Radeon RX 7800 XT";
        asic[160..160 + gpu_name.len()].copy_from_slice(gpu_name);

        // PAL ApiInfo v2: Vulkan (4) 1.3
        let mut api_info = [0_u8; 8];
        api_info[0..4].copy_from_slice(&4_u32.to_le_bytes());
        api_info[4..6].copy_from_slice(&1_u16.to_le_bytes());
        api_info[6..8].copy_from_slice(&3_u16.to_le_bytes());

        // PAL ClockCalibration v2: pciId(4) + pad(4) + cpuTs(8) + gpuTs(8)
        let mut clock_calib = [0_u8; 24];
        clock_calib[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        clock_calib[8..16].copy_from_slice(&1_000_000_u64.to_le_bytes());
        clock_calib[16..24].copy_from_slice(&50_000_u64.to_le_bytes());

        // PAL QueueInfo v1: Decode queue (type 5)
        let mut decode_q = [0_u8; 32];
        decode_q[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        decode_q[8..16].copy_from_slice(&7_u64.to_le_bytes());
        decode_q[24] = 5;

        // PAL StringTable v1 (tableId=1, 2 strings: "ShadowPass", "Cascades")
        let mut st_hdr = [0_u8; 8];
        st_hdr[0..4].copy_from_slice(&1_u32.to_le_bytes());
        st_hdr[4..8].copy_from_slice(&2_u32.to_le_bytes());
        let s0 = b"ShadowPass\0";
        let s1 = b"Cascades\0";
        let base_off = 8_u32;
        let mut st_payload = Vec::new();
        st_payload.extend_from_slice(&base_off.to_le_bytes());
        st_payload.extend_from_slice(&(base_off + s0.len() as u32).to_le_bytes());
        st_payload.extend_from_slice(s0);
        st_payload.extend_from_slice(s1);

        // PAL UserMarkerHist v1 (sqttCbId=42, tableId=1, 4 ops: Push(1), Push(2), Pop, Pop)
        let mut um_hdr = [0_u8; 12];
        um_hdr[0..4].copy_from_slice(&42_u32.to_le_bytes());
        um_hdr[4..8].copy_from_slice(&1_u32.to_le_bytes());
        um_hdr[8..12].copy_from_slice(&4_u32.to_le_bytes());
        let op = |kind: u32, str_idx: u32| (kind & 0x3) | (str_idx << 2);
        let mut um_payload = Vec::new();
        for w in [op(1, 1), op(1, 2), op(2, 0), op(2, 0)] {
            um_payload.extend_from_slice(&w.to_le_bytes());
        }

        // PAL QueueEvent v1 with sqttCmdBufId=42
        let mut ev = [0_u8; 72];
        ev[0..4].copy_from_slice(&PCI_ID.to_le_bytes());
        ev[8..16].copy_from_slice(&7_u64.to_le_bytes());
        ev[16..20].copy_from_slice(&0_u32.to_le_bytes()); // CmdBufSubmit
        ev[20..24].copy_from_slice(&42_u32.to_le_bytes()); // sqttCmdBufId
        ev[56..64].copy_from_slice(&100_000_u64.to_le_bytes());
        ev[64..72].copy_from_slice(&350_000_u64.to_le_bytes());

        let path = unique_temp_path("-pal-markers.rgp");
        write_chunks(
            &path,
            &[
                RdfWriteChunk {
                    identifier: "AsicInfo",
                    version: 3,
                    header: &[],
                    payload: &asic,
                    compressed: true,
                },
                RdfWriteChunk {
                    identifier: "ApiInfo",
                    version: 2,
                    header: &[],
                    payload: &api_info,
                    compressed: false,
                },
                RdfWriteChunk {
                    identifier: "ClockCalibration",
                    version: 2,
                    header: &[],
                    payload: &clock_calib,
                    compressed: false,
                },
                RdfWriteChunk {
                    identifier: "QueueInfo",
                    version: 1,
                    header: &[],
                    payload: &decode_q,
                    compressed: false,
                },
                RdfWriteChunk {
                    identifier: "StringTable",
                    version: 1,
                    header: &st_hdr,
                    payload: &st_payload,
                    compressed: false,
                },
                RdfWriteChunk {
                    identifier: "UserMarkerHist",
                    version: 1,
                    header: &um_hdr,
                    payload: &um_payload,
                    compressed: false,
                },
                RdfWriteChunk {
                    identifier: "QueueEvent",
                    version: 1,
                    header: &[],
                    payload: &ev,
                    compressed: false,
                },
            ],
        )
        .expect("write PAL RGP capture");

        let session = parse_file(&path).expect("parse PAL RGP capture");
        let _ = std::fs::remove_file(&path);

        assert_eq!(session.device.backend.as_deref(), Some("Vulkan 1.3"));
        assert_eq!(
            session.metadata.clock_id.as_deref(),
            Some("amd_pal_calibrated")
        );
        assert_eq!(session.tracks.len(), 1);
        let track = &session.tracks[0];
        assert_eq!(session.strings.get(track.name_id), Some("Decode Queue 7"));
        assert_eq!(track.lanes()[0].len(), 1);
        assert_eq!(
            session.strings.get(track.lanes()[0].name_id(0)),
            Some("ShadowPass")
        );
        let anns = track.annotations_for(0, 0);
        assert!(anns.iter().any(|a| {
            session.strings.get(a.key_id) == Some("user_markers")
                && matches!(
                    a.value,
                    insights_model::AnnotationValue::String(id)
                        if session.strings.get(id) == Some("ShadowPass > Cascades")
                )
        }));
    }
}
