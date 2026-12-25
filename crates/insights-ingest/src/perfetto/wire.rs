use std::io::{BufRead, BufReader, Cursor, Read};

use flate2::read::MultiGzDecoder;
use insights_model::TraceSession;
use prost::Message;
use prost::encoding::WireType;

use crate::perfetto_proto::TracePacket;

use super::PerfettoError;
use super::parser::StreamingParser;

pub(super) const READER_CAPACITY: usize = 64 * 1024;
pub(super) const MAX_TRACE_PACKET_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn unframed<R: Read>(mut reader: R) -> Result<TraceSession, PerfettoError> {
    let mut first_bytes = [0_u8; 2];
    let first_read = read_up_to(&mut reader, &mut first_bytes)?;
    if first_read == 0 {
        return Ok(StreamingParser::new().finish());
    }
    let chained = Read::chain(Cursor::new(first_bytes[..first_read].to_vec()), reader);
    if first_read >= 2 && first_bytes[0] == 0x1f && first_bytes[1] == 0x8b {
        let decoder = MultiGzDecoder::new(chained);
        parse_plain_reader(BufReader::with_capacity(READER_CAPACITY, decoder))
    } else {
        parse_plain_reader(BufReader::with_capacity(READER_CAPACITY, chained))
    }
}

fn parse_plain_reader<R: BufRead>(mut reader: R) -> Result<TraceSession, PerfettoError> {
    let mut parser = StreamingParser::new();
    let mut packet_buf = Vec::new();
    while let Some(key) = read_varint_opt(&mut reader)? {
        let raw_tag = key >> 3;
        if raw_tag == 0 || raw_tag > u64::from(u32::MAX) {
            return Err(PerfettoError::WireFormat("invalid protobuf field number"));
        }
        let tag = raw_tag as u32;
        let wire_type = WireType::try_from(key & 0x7)
            .map_err(|_| PerfettoError::WireFormat("invalid protobuf wire type"))?;
        match (tag, wire_type) {
            (1, WireType::LengthDelimited) => {
                let len = read_varint(&mut reader)?;
                if len > MAX_TRACE_PACKET_BYTES {
                    return Err(PerfettoError::WireFormat(
                        "TracePacket exceeds maximum allowed size",
                    ));
                }
                let len_usize = usize::try_from(len)
                    .map_err(|_| PerfettoError::WireFormat("TracePacket length overflow"))?;
                packet_buf.clear();
                let read = reader.by_ref().take(len).read_to_end(&mut packet_buf)?;
                if read != len_usize {
                    return Err(PerfettoError::WireFormat("truncated TracePacket payload"));
                }
                let packet = TracePacket::decode(packet_buf.as_slice())?;
                parser.ingest_packet(packet);
            }
            (_, WireType::Varint) => {
                let _ = read_varint(&mut reader)?;
            }
            (_, WireType::SixtyFourBit) => {
                let mut skip = [0_u8; 8];
                reader.read_exact(&mut skip)?;
            }
            (_, WireType::ThirtyTwoBit) => {
                let mut skip = [0_u8; 4];
                reader.read_exact(&mut skip)?;
            }
            (_, WireType::LengthDelimited) => {
                let len = read_varint(&mut reader)?;
                let skipped = std::io::copy(&mut reader.by_ref().take(len), &mut std::io::sink())?;
                if skipped != len {
                    return Err(PerfettoError::WireFormat(
                        "truncated length-delimited field",
                    ));
                }
            }
            _ => {
                return Err(PerfettoError::WireFormat(
                    "unsupported group wire type in Trace",
                ));
            }
        }
    }
    Ok(parser.finish())
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<usize, std::io::Error> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn read_varint_opt<R: BufRead>(reader: &mut R) -> Result<Option<u64>, PerfettoError> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if shift == 0 {
                return Ok(None);
            }
            return Err(PerfettoError::WireFormat(
                "unexpected EOF while reading varint",
            ));
        }
        let mut consumed = 0;
        for &byte in buf {
            consumed += 1;
            if shift >= 64 || (shift == 63 && byte > 1) {
                reader.consume(consumed);
                return Err(PerfettoError::WireFormat("varint overflow"));
            }
            result |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                reader.consume(consumed);
                return Ok(Some(result));
            }
            shift += 7;
        }
        reader.consume(consumed);
    }
}

fn read_varint<R: BufRead>(reader: &mut R) -> Result<u64, PerfettoError> {
    read_varint_opt(reader)?.ok_or(PerfettoError::WireFormat(
        "unexpected EOF while reading varint",
    ))
}
