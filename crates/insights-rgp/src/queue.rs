//! Queue-level timestamps and PAL trace metadata. Layout references: Mesa `ac_rgp.c`
//! and AMD PAL `palQueueTimingsTraceSource.h`, `asicInfoTraceSource.h`,
//! `apiInfoTraceSource.h`, `clockCalibTraceSource.h`, `palStringTableTraceSource.h`,
//! and `palUserMarkerHistoryTraceSource.h`.
use super::*;
use insights_model::{
    AnnotationValue, FrameRecord, RawAnnotation, RawSlice, SourceFormat, Track, TrackKind,
};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

fn invalid(msg: &str) -> RgpError {
    RgpError::ParseFailed(msg.into())
}
fn u32_at(b: &[u8], offset: usize) -> Result<u32, RgpError> {
    read_u32_le(b, offset).ok_or_else(|| invalid("truncated queue chunk"))
}
fn u64_at(b: &[u8], offset: usize) -> Result<u64, RgpError> {
    read_u64_le(b, offset).ok_or_else(|| invalid("truncated queue chunk"))
}

#[derive(Default)]
struct Timings {
    device: DeviceInfo,
    frequency: u64,
    calibrated_clock: bool,
    queues: BTreeMap<u64, u8>,
    events: Vec<Event>,
    string_tables: HashMap<u32, Vec<String>>,
    marker_histories: HashMap<u32, (u32, Vec<u32>)>,
}
struct Event {
    queue: u64,
    kind: u32,
    sqtt_cb_id: u32,
    frame: u64,
    api: u64,
    start: u64,
    end: u64,
}

const MAX_STRING_TABLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CB_MARKER_PATHS: usize = 64;

fn parse_string_table_chunk(header: &[u8], payload: &[u8]) -> Option<(u32, Vec<String>)> {
    let table_id = read_u32_le(header, 0)?;
    let num_strings = read_u32_le(header, 4)? as usize;
    let offsets_bytes = num_strings.checked_mul(4)?;
    if offsets_bytes > payload.len() {
        return None;
    }
    let mut strings = Vec::with_capacity(num_strings);
    let mut total_bytes = 0usize;
    for i in 0..num_strings {
        let off = read_u32_le(payload, i * 4)? as usize;
        if off < payload.len() {
            let s = read_cstr_slice(&payload[off..]);
            total_bytes = total_bytes.checked_add(s.len())?;
            if total_bytes > MAX_STRING_TABLE_BYTES {
                return None;
            }
            strings.push(s.to_owned());
        } else {
            strings.push(String::new());
        }
    }
    Some((table_id, strings))
}

fn parse_user_marker_hist_chunk(header: &[u8], payload: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    let sqtt_cb_id = read_u32_le(header, 0)?;
    let table_id = read_u32_le(header, 4)?;
    let num_ops = read_u32_le(header, 8)? as usize;
    let ops_bytes = num_ops.checked_mul(4)?;
    if ops_bytes > payload.len() {
        return None;
    }
    let mut ops = Vec::with_capacity(num_ops);
    for i in 0..num_ops {
        ops.push(read_u32_le(payload, i * 4)?);
    }
    Some((sqtt_cb_id, table_id, ops))
}

/// Resolve PAL `UserMarkerOpInfo` history (`opType: 2 bits`, `strIndex: 30 bits`, 1-based)
/// into `(primary_label, joined_paths)` for a command buffer.
fn resolve_cb_markers(table: &[String], ops: &[u32]) -> Option<(String, String)> {
    let mut stack: Vec<Option<&str>> = Vec::new();
    let mut roots: Vec<&str> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for &word in ops {
        let op_type = word & 0x3;
        let str_idx = (word >> 2) as usize;
        match op_type {
            // UserMarkerOpType::Push (1)
            1 => {
                let label = str_idx
                    .checked_sub(1)
                    .and_then(|i| table.get(i))
                    .map(String::as_str)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    let has_active_ancestor = stack.iter().any(Option::is_some);
                    if !has_active_ancestor && !roots.contains(&label) {
                        roots.push(label);
                    }
                    stack.push(Some(label));
                    let path = stack
                        .iter()
                        .flatten()
                        .copied()
                        .collect::<Vec<_>>()
                        .join(" > ");
                    // Replace a strict hierarchical prefix if this push deepens the previous path.
                    if paths.last().is_some_and(|prev| {
                        path.strip_prefix(prev.as_str())
                            .is_some_and(|rest| rest.starts_with(" > "))
                    }) {
                        *paths.last_mut().unwrap() = path;
                    } else if paths.len() < MAX_CB_MARKER_PATHS && !paths.contains(&path) {
                        paths.push(path);
                    }
                } else {
                    // Keep Push/Pop balanced without polluting joined paths or blocking root detection.
                    stack.push(None);
                }
            }
            // UserMarkerOpType::Pop (2)
            2 => {
                stack.pop();
            }
            // UserMarkerOpType::Set (3)
            3 => {
                if let Some(label) = str_idx
                    .checked_sub(1)
                    .and_then(|i| table.get(i))
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if roots.is_empty() {
                        roots.push(label);
                    }
                    let owned = label.to_owned();
                    if paths.len() < MAX_CB_MARKER_PATHS && !paths.contains(&owned) {
                        paths.push(owned);
                    }
                }
            }
            _ => {}
        }
    }
    let primary = match roots.as_slice() {
        [] => return None,
        [only] => (*only).to_owned(),
        [first, rest @ ..] => format!("{first} (+{})", rest.len()),
    };
    Some((primary, paths.join(", ")))
}

impl Timings {
    fn finish(self) -> Result<TraceSession, RgpError> {
        if self.frequency == 0 {
            return Err(invalid(
                "missing GPU timestamp frequency or unsupported ASIC version",
            ));
        }
        let mut s = TraceSession::empty();
        s.source_format = SourceFormat::RadeonGpuProfiler;
        s.device = self.device;
        s.device.vendor = Some("AMD".into());
        s.metadata.gpu = s.device.name.clone();
        s.metadata.capture_mode = Some("profile".into());
        if self.calibrated_clock {
            s.metadata.clock_id = Some("amd_pal_calibrated".into());
        }
        s.warnings.push("RGP queue timings reflect command buffers rather than individual passes. Untimed semaphore events and SQTT are excluded.".into());
        let origin = self
            .events
            .iter()
            .filter(|e| e.start > 0)
            .map(|e| e.start)
            .min()
            .ok_or_else(|| invalid("no timestamped queue work in this capture"))?;
        type QueueLane = (Vec<RawSlice>, Vec<(usize, RawAnnotation)>);
        let mut lanes: BTreeMap<u64, QueueLane> = BTreeMap::new();
        let mut presents = vec![];
        for e in self.events.into_iter().filter(|e| e.start > 0) {
            let start = ticks_to_ns(e.start - origin, self.frequency);
            if e.kind == 3 {
                presents.push((start, e.frame));
            }
            let base_label = match e.kind {
                0 => "Command buffer",
                1 => "Signal semaphore",
                2 => "Wait semaphore",
                3 => "Present",
                _ => continue,
            };
            let end = if e.kind == 0 && e.end > e.start {
                ticks_to_ns(e.end - origin, self.frequency)
            } else {
                start
            };
            if end < start {
                return Err(invalid("invalid GPU timestamp range"));
            }
            s.end_ns = s.end_ns.max(end);
            if end == start {
                s.checkpoints.push(insights_model::Checkpoint {
                    timestamp_ns: start,
                    name: format!("{base_label} (queue {})", e.queue),
                });
                continue;
            }
            let markers = (e.kind == 0 && e.sqtt_cb_id != 0)
                .then(|| self.marker_histories.get(&e.sqtt_cb_id))
                .flatten()
                .and_then(|(table_id, ops)| {
                    self.string_tables
                        .get(table_id)
                        .and_then(|tbl| resolve_cb_markers(tbl, ops))
                });
            let slice_label = markers
                .as_ref()
                .map_or(base_label, |(primary, _)| primary.as_str());
            let name_id = s.strings.intern(slice_label);
            let category_id = s.strings.intern("rgp.queue");
            let entry = lanes.entry(e.queue).or_default();
            let orig_idx = entry.0.len();
            entry.0.push(RawSlice {
                start_ns: start,
                dur_ns: end - start,
                depth: 0,
                name_id,
                category_id,
                correlation_key: (e.api != 0).then_some(e.api),
            });
            if let Some((_, full_paths)) = markers {
                let k = s.strings.intern("user_markers");
                let v = s.strings.intern(full_paths);
                entry.1.push((
                    orig_idx,
                    RawAnnotation {
                        key_id: k,
                        value: AnnotationValue::String(v),
                    },
                ));
            }
            if e.sqtt_cb_id != 0 {
                let k = s.strings.intern("sqtt_cb_id");
                entry.1.push((
                    orig_idx,
                    RawAnnotation {
                        key_id: k,
                        value: AnnotationValue::Int(i64::from(e.sqtt_cb_id)),
                    },
                ));
            }
        }
        if lanes.is_empty() {
            return Err(invalid("no timed command buffers, open the capture in RGP"));
        }
        for (id, (slices, annotations)) in lanes {
            let prefix = match self.queues.get(&id) {
                Some(1) => "Graphics",
                Some(2) => "Compute",
                Some(3) => "DMA",
                Some(4) => "Encode",
                Some(5) => "Decode",
                Some(6) => "Security",
                Some(7) => "Video",
                _ => "GPU",
            };
            let queue_name = format!("{prefix} Queue {id}");
            let (track, _) = Track::from_raw_slices_detailed(
                s.tracks.len() as u32,
                s.strings.intern(&queue_name),
                TrackKind::GpuQueue { queue_name },
                None,
                slices,
                annotations,
            );
            s.tracks.push(track);
        }
        presents.sort_unstable();
        for (i, pair) in presents.windows(2).enumerate() {
            if pair[1].0 > pair[0].0 {
                s.frames.push(FrameRecord {
                    frame_number: i as u64,
                    start_ns: pair[0].0,
                    end_ns: pair[1].0,
                });
            }
        }
        if !s.frames.is_empty() {
            s.metadata.frame_source = Some("gpu_present".into());
        }
        Ok(s)
    }
}

pub(super) fn rdf(chunks: &[RdfChunk]) -> Result<TraceSession, RgpError> {
    let mut t = Timings::default();
    let mut pci = None;
    for chunk in chunks {
        let b = &chunk.payload;
        let kind = chunk.identifier.as_str();
        if matches!(
            kind,
            "AsicInfo" | "QueueInfo" | "QueueEvent" | "ClockCalibration"
        ) {
            let id = u32_at(b, 0)?;
            if pci.replace(id).is_some_and(|prev| prev != id) {
                return Err(invalid("multiple GPUs in a single RDF are not supported"));
            }
        }
        match (kind, chunk.version) {
            ("AsicInfo", 3) if b.len() >= 416 => {
                t.frequency = u64_at(b, 24)?;
                let name = read_cstr_slice(&b[160..416]);
                if !name.is_empty() {
                    t.device.name = Some(name.into());
                }
            }
            ("ApiInfo", 2) if b.len() >= 8 => {
                parse_pal_api_info(b, &mut t.device);
            }
            ("ClockCalibration", 2) if b.len() >= 24 => {
                t.calibrated_clock = true;
            }
            ("QueueInfo", 1) if b.len() == 32 => {
                t.queues.insert(u64_at(b, 8)?, b[24]);
            }
            ("QueueEvent", 1) if b.len() == 72 => t.events.push(Event {
                queue: u64_at(b, 8)?,
                kind: u32_at(b, 16)?,
                sqtt_cb_id: u32_at(b, 20)?,
                frame: u64_at(b, 24)?,
                api: u64_at(b, 40)?,
                start: u64_at(b, 56)?,
                end: u64_at(b, 64)?,
            }),
            ("StringTable", 1) => {
                if let Some((table_id, strings)) = parse_string_table_chunk(&chunk.header, b) {
                    t.string_tables.insert(table_id, strings);
                }
            }
            ("UserMarkerHist", 1) => {
                if let Some((cb_id, table_id, ops)) = parse_user_marker_hist_chunk(&chunk.header, b)
                {
                    t.marker_histories.insert(cb_id, (table_id, ops));
                }
            }
            ("SystemInfo", _) => parse_system_info(b, &mut t.device),
            ("AsicInfo" | "QueueInfo" | "QueueEvent", _) => {
                return Err(invalid("unsupported PAL queue layout or version"));
            }
            _ => {}
        }
    }
    t.finish()
}

pub(super) fn legacy(mut file: File) -> Result<TraceSession, RgpError> {
    let size = file.metadata().map_err(io_err)?.len();
    file.rewind().map_err(io_err)?;
    let mut header = [0; 56];
    file.read_exact(&mut header).map_err(io_err)?;
    if u32_at(&header, 4)? != 1 {
        return Err(invalid("unsupported legacy SQTT major version"));
    }
    let mut offset = u32_at(&header, 16)? as u64;
    if offset < 56 || offset > size {
        return Err(invalid("invalid SQTT header length"));
    }
    let mut t = Timings::default();
    while offset < size {
        file.seek(SeekFrom::Start(offset)).map_err(io_err)?;
        let mut h = [0; 16];
        file.read_exact(&mut h).map_err(io_err)?;
        let len = u32_at(&h, 8)? as u64;
        if len < 16 || len > size - offset {
            return Err(invalid("bad SQTT chunk size"));
        }
        offset += len;
        let version = u32_at(&h, 4)?;
        match h[0] {
            0 if version == 5 && len == 768 => {
                let mut b = [0; 752];
                file.read_exact(&mut b).map_err(io_err)?;
                t.frequency = u64_at(&b, 424 - 16)?;
                t.device.name = Some(read_cstr_slice(&b[136..392]).to_string());
            }
            3 if version == 2 && len >= 24 => {
                let mut b = [0; 8];
                file.read_exact(&mut b).map_err(io_err)?;
                parse_legacy_api_info(&b, &mut t.device);
            }
            5 if version == 0x10001 && len >= 32 => {
                let mut b = [0; 16];
                file.read_exact(&mut b).map_err(io_err)?;
                let nq = u32_at(&b, 0)? as u64;
                let ne = u32_at(&b, 8)? as u64;
                if nq * 24 != u32_at(&b, 4)? as u64
                    || ne * 56 != u32_at(&b, 12)? as u64
                    || 32 + nq * 24 + ne * 56 != len
                {
                    return Err(invalid("unsupported queue record stride"));
                }
                for i in 0..nq {
                    let mut row = [0; 24];
                    file.read_exact(&mut row).map_err(io_err)?;
                    t.queues.insert(i, row[16]);
                }
                for _ in 0..ne {
                    let mut row = [0; 56];
                    file.read_exact(&mut row).map_err(io_err)?;
                    let queue = u32_at(&row, 16)? as u64;
                    if queue >= nq {
                        return Err(invalid("unknown SQTT queue index"));
                    }
                    t.events.push(Event {
                        queue,
                        kind: u32_at(&row, 0)?,
                        sqtt_cb_id: 0,
                        frame: u64_at(&row, 8)?,
                        api: u64_at(&row, 24)?,
                        start: u64_at(&row, 40)?,
                        end: u64_at(&row, 48)?,
                    });
                }
            }
            _ => {}
        }
    }
    t.finish()
}
pub(super) fn io_err(e: std::io::Error) -> RgpError {
    RgpError::ParseFailed(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_cb_markers_handles_empty_push_and_sibling_prefixes() {
        let table = vec![
            "Shadow".to_owned(),
            "Shadow Pass".to_owned(),
            "Cascade0".to_owned(),
        ];
        // Push(OOB/empty), Push("Shadow"), Push("Cascade0"), Pop, Pop, Pop, Push("Shadow Pass"), Pop
        let op = |ty: u32, idx_1based: u32| (idx_1based << 2) | (ty & 0x3);
        let ops = [
            op(1, 99), // out-of-bounds push -> pushed as None
            op(1, 1),  // Push "Shadow" (still recognized as root!)
            op(1, 3),  // Push "Cascade0" -> deepens "Shadow" to "Shadow > Cascade0"
            op(2, 0),  // Pop "Cascade0"
            op(2, 0),  // Pop "Shadow"
            op(2, 0),  // Pop None
            op(3, 1),  // Set "Shadow"
            op(1, 2),  // Push "Shadow Pass" -> must NOT overwrite sibling "Shadow"
            op(2, 0),  // Pop "Shadow Pass"
        ];
        let (primary, joined) = resolve_cb_markers(&table, &ops).expect("markers resolved");
        assert_eq!(primary, "Shadow (+1)");
        assert!(joined.contains("Shadow > Cascade0"), "{joined}");
        assert!(joined.contains("Shadow, Shadow Pass"), "{joined}");
        assert!(!joined.starts_with(" > "), "{joined}");
    }

    #[test]
    fn parse_string_table_rejects_amplification_past_byte_cap() {
        // Point 5000 offset entries to the same 4096-byte string (> 16 MiB total).
        let num_strings: u32 = 5000;
        let offsets_len = (num_strings as usize) * 4;
        let mut header = Vec::new();
        header.extend_from_slice(&1_u32.to_le_bytes());
        header.extend_from_slice(&num_strings.to_le_bytes());

        let mut payload = Vec::with_capacity(offsets_len + 4097);
        for _ in 0..num_strings {
            payload.extend_from_slice(&(offsets_len as u32).to_le_bytes());
        }
        payload.extend_from_slice(&vec![b'x'; 4096]);
        payload.push(0);

        assert!(parse_string_table_chunk(&header, &payload).is_none());
    }
}
