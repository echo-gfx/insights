//! Queue-level timestamps only. Layout references: Mesa ac_rgp.c and PAL
//! palQueueTimingsTraceSource.h + asicInfoTraceSource.h. Unknown versions
//! are never interpreted as our synthetic round-trip test layout.
use super::*;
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
    queues: BTreeMap<u64, u8>,
    events: Vec<Event>,
}
struct Event {
    queue: u64,
    kind: u32,
    frame: u64,
    api: u64,
    start: u64,
    end: u64,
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
        s.warnings.push("RGP queue timings reflect command buffers rather than individual passes. Untimed semaphore events and SQTT are excluded.".into());
        let origin = self
            .events
            .iter()
            .filter(|e| e.start > 0)
            .map(|e| e.start)
            .min()
            .ok_or_else(|| invalid("no timestamped queue work in this capture"))?;
        let mut lanes: BTreeMap<u64, Vec<RawSlice>> = BTreeMap::new();
        let mut presents = vec![];
        for e in self.events.into_iter().filter(|e| e.start > 0) {
            let start = ticks_to_ns(e.start - origin, self.frequency);
            if e.kind == 3 {
                presents.push((start, e.frame));
            }
            let label = match e.kind {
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
                    name: format!("{label} (queue {})", e.queue),
                });
                continue;
            }
            lanes.entry(e.queue).or_default().push(RawSlice {
                start_ns: start,
                dur_ns: end - start,
                depth: 0,
                name_id: s.strings.intern(label),
                category_id: s.strings.intern("rgp.queue"),
                correlation_key: (e.api != 0).then_some(e.api),
            });
        }
        if lanes.is_empty() {
            return Err(invalid("no timed command buffers, open the capture in RGP"));
        }
        for (id, slices) in lanes {
            let prefix = match self.queues.get(&id) {
                Some(1) => "Graphics",
                Some(2) => "Compute",
                Some(3) => "DMA",
                _ => "GPU",
            };
            let queue_name = format!("{prefix} Queue {id}");
            s.tracks.push(Track::from_raw_slices(
                s.tracks.len() as u32,
                s.strings.intern(&queue_name),
                TrackKind::GpuQueue { queue_name },
                None,
                slices,
            ));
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
        if matches!(kind, "AsicInfo" | "QueueInfo" | "QueueEvent") {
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
            ("QueueInfo", 1) if b.len() == 32 => {
                t.queues.insert(u64_at(b, 8)?, b[24]);
            }
            ("QueueEvent", 1) if b.len() == 72 => t.events.push(Event {
                queue: u64_at(b, 8)?,
                kind: u32_at(b, 16)?,
                frame: u64_at(b, 24)?,
                api: u64_at(b, 40)?,
                start: u64_at(b, 56)?,
                end: u64_at(b, 64)?,
            }),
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
                parse_api_info(&b, &mut t.device);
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
