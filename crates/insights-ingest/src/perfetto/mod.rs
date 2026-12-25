//! Streaming Perfetto `.pftrace` / `.pftrace.gz` ingestion for TrackEvent and GPU events.

mod clock;
mod frames;
mod parser;
#[cfg(test)]
mod tests;
mod wire;

use std::fs::File;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

use insights_model::{SourceFormat, TraceSession};
use prost::Message;
use prost::bytes::Buf;
use prost::encoding::{WireType, decode_key, decode_varint, skip_field};
use rustc_hash::FxHashSet;
use thiserror::Error;

use crate::Ingestor;
use crate::perfetto_proto::TracePacket;

pub(crate) use frames::detect_frames;
use parser::StreamingParser;
use wire::{MAX_TRACE_PACKET_BYTES, READER_CAPACITY, unframed};

#[derive(Debug, Error)]
pub enum PerfettoError {
    #[error("failed to decode Perfetto protobuf trace: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("invalid Perfetto protobuf wire format: {0}")]
    WireFormat(&'static str),
    #[error("failed to read Perfetto trace: {0}")]
    Io(#[from] std::io::Error),
}

pub struct PerfettoIngestor;

impl Ingestor for PerfettoIngestor {
    fn can_ingest(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".pftrace") || lower.ends_with(".pftrace.gz")
    }

    fn ingest(&self, path: &Path) -> anyhow::Result<TraceSession> {
        let file = File::open(path).map_err(PerfettoError::Io)?;
        let reader = BufReader::with_capacity(READER_CAPACITY, file);
        Ok(parse_reader(reader)?)
    }
}

/// Parses a Perfetto trace (plain or gzip-compressed) from an in-memory byte slice.
pub fn parse_bytes(bytes: &[u8]) -> Result<TraceSession, PerfettoError> {
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        return parse_reader(Cursor::new(bytes));
    }
    let mut parser = StreamingParser::new();
    let mut cursor = bytes;
    while cursor.has_remaining() {
        let (tag, wire_type) = decode_key(&mut cursor)?;
        if tag == 1 && wire_type == WireType::LengthDelimited {
            let len_u64 = decode_varint(&mut cursor)?;
            if len_u64 > MAX_TRACE_PACKET_BYTES {
                return Err(PerfettoError::WireFormat(
                    "TracePacket exceeds maximum allowed size",
                ));
            }
            let len = usize::try_from(len_u64)
                .map_err(|_| PerfettoError::WireFormat("TracePacket length overflow"))?;
            if cursor.remaining() < len {
                return Err(PerfettoError::WireFormat("truncated TracePacket length"));
            }
            let packet_slice = &cursor[..len];
            cursor.advance(len);
            let packet = TracePacket::decode(packet_slice)?;
            parser.ingest_packet(packet);
        } else {
            skip_field(
                wire_type,
                tag,
                &mut cursor,
                prost::encoding::DecodeContext::default(),
            )?;
        }
    }
    let mut s = parser.finish();
    detect_frames(&mut s);
    Ok(s)
}

/// Streams `TracePacket` messages (plain or gzip-compressed) without materializing `Vec<TracePacket>`.
pub fn parse_reader<R: Read>(reader: R) -> Result<TraceSession, PerfettoError> {
    let mut s = unframed(reader)?;
    detect_frames(&mut s);
    Ok(s)
}

/// Restrict a system capture to the named producer's tracks. Preserve the
/// original time origin and track IDs so external correlation stays valid.
pub(crate) fn read_filtered(path: &Path, prefix: &str) -> anyhow::Result<TraceSession> {
    anyhow::ensure!(!prefix.trim().is_empty(), "empty Perfetto track prefix");
    let mut s = unframed(BufReader::with_capacity(READER_CAPACITY, File::open(path)?))?;
    s.tracks.retain(|t| {
        s.strings
            .get(t.name_id)
            .is_some_and(|name| name.starts_with(prefix))
    });
    anyhow::ensure!(
        s.tracks.iter().any(|t| !t.lanes.is_empty()),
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
    if s.source_format == SourceFormat::Perfetto {
        detect_frames(&mut s);
    }
    Ok(s)
}
