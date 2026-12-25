//! Streaming Perfetto `.pftrace` / `.pftrace.gz` ingestion for TrackEvent and GPU events.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use flate2::read::MultiGzDecoder;
use insights_ir::{
    AnnotationValue, CounterSample, CounterTrack, DeviceInfo, FlowEdge, FlowKind, FrameRecord,
    RawAnnotation, RawSlice, SourceFormat, StringInterner, TraceSession, Track, TrackDomain,
    TrackId, TrackKind,
};
use prost::Message;
use prost::bytes::Buf;
use prost::encoding::{WireType, decode_key, decode_varint, skip_field};
use thiserror::Error;

use crate::Ingestor;
use crate::perfetto_proto::{
    BuiltinClock, ClockSnapshot, CounterUnit, DebugAnnotation, GpuCounterDescriptor,
    GpuCounterEvent, InternedData, TracePacket, TrackDescriptor, TrackEvent, TrackEventType,
};

const READER_CAPACITY: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum PerfettoError {
    #[error("failed to decode Perfetto protobuf trace: {0}")]
    Decode(#[from] prost::DecodeError),
    #[error("invalid Perfetto protobuf wire format: {0}")]
    WireFormat(&'static str),
    #[error("failed to read Perfetto trace: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug)]
struct ClockConverter {
    multiplier_ns: u64,
    offset_ns: i128,
    incremental: bool,
}

impl Default for ClockConverter {
    fn default() -> Self {
        Self {
            multiplier_ns: 1,
            offset_ns: 0,
            incremental: false,
        }
    }
}

/// Global clock synchronization table shared across all packet sequences.
#[derive(Default)]
struct GlobalClockState {
    primary_clock_id: u32,
    converters: HashMap<u32, ClockConverter>,
}

impl GlobalClockState {
    fn update_from_snapshot(&mut self, snapshot: &ClockSnapshot) {
        let primary_clock_id = snapshot
            .primary_trace_clock
            .unwrap_or(BuiltinClock::Boottime as i32) as u32;
        let primary_time = snapshot
            .clocks
            .iter()
            .find(|clock| clock.clock_id == Some(primary_clock_id))
            .and_then(|clock| clock.timestamp)
            .unwrap_or_default();
        self.primary_clock_id = primary_clock_id;
        for clock in &snapshot.clocks {
            let Some(clock_id) = clock.clock_id else {
                continue;
            };
            let multiplier_ns = if clock_id == primary_clock_id {
                1
            } else {
                clock.unit_multiplier_ns.unwrap_or(1).max(1)
            };
            let source_time_ns = clock
                .timestamp
                .unwrap_or_default()
                .saturating_mul(multiplier_ns);
            let offset_ns = primary_time as i128 - source_time_ns as i128;
            self.converters.insert(
                clock_id,
                ClockConverter {
                    multiplier_ns,
                    offset_ns,
                    incremental: clock.is_incremental.unwrap_or(false),
                },
            );
        }
    }

    fn effective_clock_id(&self, packet_clock: Option<u32>, default_clock: Option<u32>) -> u32 {
        packet_clock.or(default_clock).unwrap_or({
            if self.primary_clock_id == 0 {
                BuiltinClock::Boottime as u32
            } else {
                self.primary_clock_id
            }
        })
    }

    fn convert(
        &self,
        stamp: RawClockStamp,
        incremental_state: &mut HashMap<(u32, u32, u32), u64>,
    ) -> u64 {
        let clock_id = self.effective_clock_id(stamp.clock_id, stamp.default_clock_id);
        let converter = self.converters.get(&clock_id).copied().unwrap_or_default();
        let timestamp = if converter.incremental {
            let value = incremental_state
                .entry((stamp.sequence_id, stamp.reset_epoch, clock_id))
                .or_default();
            *value = value.saturating_add(stamp.raw_timestamp);
            *value
        } else {
            stamp.raw_timestamp
        };
        let converted = timestamp as i128 * converter.multiplier_ns as i128 + converter.offset_ns;
        converted.clamp(0, u64::MAX as i128) as u64
    }
}

/// Deferred raw timestamp captured while streaming so late `ClockSnapshot` packets apply globally.
#[derive(Clone, Copy, Debug)]
struct RawClockStamp {
    raw_timestamp: u64,
    clock_id: Option<u32>,
    default_clock_id: Option<u32>,
    sequence_id: u32,
    reset_epoch: u32,
    order: u64,
}

/// Per-sequence incremental state (interning tables, packet defaults, clock reset epoch).
#[derive(Default)]
struct SequenceState {
    event_names: HashMap<u64, String>,
    categories: HashMap<u64, String>,
    debug_annotation_names: HashMap<u64, String>,
    debug_annotation_string_values: HashMap<u64, String>,
    gpu_names: HashMap<u64, String>,
    gpu_counter_names: HashMap<u64, HashMap<u32, (String, Option<String>)>>,
    default_track_uuid: Option<u64>,
    default_timestamp_clock_id: Option<u32>,
    reset_epoch: u32,
}

enum RawPendingSliceEvent {
    Begin {
        stamp: RawClockStamp,
        name_id: u32,
        category_id: u32,
        annotations: Vec<RawAnnotation>,
        flow_ids: Vec<u64>,
        terminating_flow_ids: Vec<u64>,
    },
    End {
        stamp: RawClockStamp,
    },
}

struct RawDirectSlice {
    stamp: RawClockStamp,
    dur_ns: u64,
    depth: u16,
    name_id: u32,
    category_id: u32,
    correlation_key: Option<u64>,
}

struct RawCounterSample {
    stamp: RawClockStamp,
    value: f64,
}

struct RawCounterTrack {
    name: String,
    unit: Option<String>,
    samples: Vec<RawCounterSample>,
}

enum PendingSliceEvent {
    Begin {
        timestamp_ns: u64,
        order: u64,
        name_id: u32,
        category_id: u32,
        annotations: Vec<RawAnnotation>,
        flow_ids: Vec<u64>,
        terminating_flow_ids: Vec<u64>,
    },
    End {
        timestamp_ns: u64,
        order: u64,
    },
}

impl PendingSliceEvent {
    fn sort_key(&self) -> (u64, u8, u64) {
        match self {
            // Process End before Begin at identical timestamps so back-to-back slices stay at the same depth.
            Self::End {
                timestamp_ns,
                order,
            } => (*timestamp_ns, 0, *order),
            Self::Begin {
                timestamp_ns,
                order,
                ..
            } => (*timestamp_ns, 1, *order),
        }
    }

    fn timestamp_ns(&self) -> u64 {
        match self {
            Self::Begin { timestamp_ns, .. } | Self::End { timestamp_ns, .. } => *timestamp_ns,
        }
    }
}

struct OpenSlice {
    start_ns: u64,
    depth: u16,
    name_id: u32,
    category_id: u32,
    annotations: Vec<RawAnnotation>,
    flow_ids: Vec<u64>,
    terminating_flow_ids: Vec<u64>,
}

struct TrackAccumulator {
    uuid: u64,
    parent_uuid: Option<u64>,
    name_id: u32,
    kind: TrackKind,
    pending_events: Vec<RawPendingSliceEvent>,
    direct_slices: Vec<RawDirectSlice>,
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
            let len = decode_varint(&mut cursor)? as usize;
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

fn unframed<R: Read>(mut reader: R) -> Result<TraceSession, PerfettoError> {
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
        let tag = (key >> 3) as u32;
        let wire_type = WireType::try_from(key & 0x7)
            .map_err(|_| PerfettoError::WireFormat("invalid protobuf wire type"))?;
        match (tag, wire_type) {
            (1, WireType::LengthDelimited) => {
                let len = read_varint(&mut reader)? as usize;
                packet_buf.clear();
                packet_buf.resize(len, 0);
                reader.read_exact(&mut packet_buf)?;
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
                std::io::copy(&mut reader.by_ref().take(len), &mut std::io::sink())?;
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
            if shift >= 64 {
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

struct StreamingParser {
    strings: StringInterner,
    fallback_category_id: u32,
    gpu_category_id: u32,
    tracks: Vec<TrackAccumulator>,
    track_indexes: HashMap<u64, usize>,
    track_descriptors: HashMap<u64, TrackDescriptor>,
    counter_descriptors: HashMap<u64, (String, Option<String>)>,
    counter_tracks: Vec<RawCounterTrack>,
    counter_indexes: HashMap<String, usize>,
    clocks: GlobalClockState,
    sequences: HashMap<u32, SequenceState>,
    next_gpu_uuid: u64,
    // Interned hardware queue IDs have packet sequence scope. Different
    // apps can publish the same GPU and queue numbers in one system trace.
    // Include the resolved name so an incremental reset can reassign an IID
    // without splitting a queue that is re-declared with the same name.
    gpu_track_uuids: HashMap<(u32, i32, u64, insights_ir::StringId), u64>,
    event_order: u64,
}

impl StreamingParser {
    fn new() -> Self {
        let mut strings = StringInterner::default();
        let fallback_category_id = strings.intern("track_event");
        let gpu_category_id = strings.intern("gpu.render_stage");
        Self {
            strings,
            fallback_category_id,
            gpu_category_id,
            tracks: Vec::new(),
            track_indexes: HashMap::new(),
            track_descriptors: HashMap::new(),
            counter_descriptors: HashMap::new(),
            counter_tracks: Vec::new(),
            counter_indexes: HashMap::new(),
            clocks: GlobalClockState::default(),
            sequences: HashMap::new(),
            next_gpu_uuid: u64::MAX,
            gpu_track_uuids: HashMap::new(),
            event_order: 0,
        }
    }

    fn ingest_packet(&mut self, packet: TracePacket) {
        if let Some(descriptor) = packet.track_descriptor {
            self.register_descriptor(descriptor);
        }

        let sequence_id = packet.trusted_packet_sequence_id.unwrap_or(0);
        let sequence = self.sequences.entry(sequence_id).or_default();

        if packet.sequence_flags.unwrap_or_default() & 1 != 0 {
            sequence.event_names.clear();
            sequence.categories.clear();
            sequence.debug_annotation_names.clear();
            sequence.debug_annotation_string_values.clear();
            sequence.gpu_names.clear();
            sequence.gpu_counter_names.clear();
            sequence.default_track_uuid = None;
            sequence.default_timestamp_clock_id = None;
            sequence.reset_epoch = sequence.reset_epoch.wrapping_add(1);
        }

        if let Some(defaults) = &packet.trace_packet_defaults {
            if let Some(clock_id) = defaults.timestamp_clock_id {
                sequence.default_timestamp_clock_id = Some(clock_id);
            }
            if let Some(track_defaults) = &defaults.track_event_defaults
                && let Some(uuid) = track_defaults.track_uuid
            {
                sequence.default_track_uuid = Some(uuid);
            }
        }

        if let Some(snapshot) = &packet.clock_snapshot {
            self.clocks.update_from_snapshot(snapshot);
            sequence.reset_epoch = sequence.reset_epoch.wrapping_add(1);
        }

        if let Some(interned_data) = &packet.interned_data {
            update_interned_data(sequence, interned_data);
        }

        let default_track_uuid = sequence.default_track_uuid;
        let default_clock_id = sequence.default_timestamp_clock_id;
        let reset_epoch = sequence.reset_epoch;

        let Some(raw_timestamp) = packet.timestamp else {
            return;
        };

        if let Some(event) = &packet.track_event {
            let order = self.event_order;
            self.event_order += 1;
            let stamp = RawClockStamp {
                raw_timestamp,
                clock_id: packet.timestamp_clock_id,
                default_clock_id,
                sequence_id,
                reset_epoch,
                order,
            };
            self.ingest_track_event(sequence_id, event, stamp, default_track_uuid);
        }

        if let Some(event) = &packet.gpu_render_stage_event {
            let order = self.event_order;
            self.event_order += 1;
            let stamp = RawClockStamp {
                raw_timestamp,
                clock_id: packet.timestamp_clock_id,
                default_clock_id,
                sequence_id,
                reset_epoch,
                order,
            };
            self.ingest_gpu_render_stage(sequence_id, event, stamp);
        }

        if let Some(event) = &packet.gpu_counter_event {
            let order = self.event_order;
            self.event_order += 1;
            let stamp = RawClockStamp {
                raw_timestamp,
                clock_id: packet.timestamp_clock_id,
                default_clock_id,
                sequence_id,
                reset_epoch,
                order,
            };
            self.ingest_gpu_counter(sequence_id, event, stamp);
        }
    }

    fn register_descriptor(&mut self, descriptor: TrackDescriptor) {
        let uuid = descriptor.uuid.unwrap_or(0);
        if let Some(counter) = &descriptor.counter {
            let counter_name = descriptor
                .name
                .clone()
                .unwrap_or_else(|| format!("Counter {uuid}"));
            let unit = counter.unit_name.clone().or_else(|| {
                counter
                    .unit
                    .and_then(|unit| CounterUnit::try_from(unit).ok())
                    .map(|unit| match unit {
                        CounterUnit::TimeNs => "ns",
                        CounterUnit::Count => "count",
                        CounterUnit::SizeBytes => "bytes",
                        CounterUnit::Unspecified => "",
                    })
                    .filter(|unit| !unit.is_empty())
                    .map(str::to_owned)
            });
            self.counter_descriptors.insert(uuid, (counter_name, unit));
            self.track_descriptors.insert(uuid, descriptor);
            return;
        }

        let (name, kind) = descriptor_metadata(&descriptor, uuid);
        let name_id = self.strings.intern(name);
        if let Some(index) = self.track_indexes.get(&uuid).copied() {
            self.tracks[index].name_id = name_id;
            self.tracks[index].kind = kind;
            self.tracks[index].parent_uuid = descriptor.parent_uuid;
        } else {
            let index = self.tracks.len();
            self.track_indexes.insert(uuid, index);
            self.tracks.push(TrackAccumulator {
                uuid,
                parent_uuid: descriptor.parent_uuid,
                name_id,
                kind,
                pending_events: Vec::new(),
                direct_slices: Vec::new(),
            });
        }
        self.track_descriptors.insert(uuid, descriptor);
    }

    fn ensure_track(&mut self, uuid: u64) -> usize {
        if let Some(&index) = self.track_indexes.get(&uuid) {
            return index;
        }
        let descriptor = self.track_descriptors.get(&uuid);
        let parent_uuid = descriptor.and_then(|d| d.parent_uuid);
        let (name, kind) = descriptor.map_or_else(
            || {
                let name = format!("Track {uuid}");
                (name, TrackKind::Thread { tid: uuid })
            },
            |descriptor| descriptor_metadata(descriptor, uuid),
        );
        let name_id = self.strings.intern(&name);
        let index = self.tracks.len();
        self.track_indexes.insert(uuid, index);
        self.tracks.push(TrackAccumulator {
            uuid,
            parent_uuid,
            name_id,
            kind,
            pending_events: Vec::new(),
            direct_slices: Vec::new(),
        });
        index
    }

    fn ensure_gpu_track(&mut self, uuid: u64, queue_name: String) -> usize {
        if let Some(&index) = self.track_indexes.get(&uuid) {
            return index;
        }
        let name_id = self.strings.intern(&queue_name);
        let index = self.tracks.len();
        self.track_indexes.insert(uuid, index);
        self.tracks.push(TrackAccumulator {
            uuid,
            parent_uuid: None,
            name_id,
            kind: TrackKind::GpuQueue { queue_name },
            pending_events: Vec::new(),
            direct_slices: Vec::new(),
        });
        index
    }

    fn ingest_track_event(
        &mut self,
        sequence_id: u32,
        event: &TrackEvent,
        stamp: RawClockStamp,
        default_track_uuid: Option<u64>,
    ) {
        let uuid = event.track_uuid.or(default_track_uuid).unwrap_or(0);
        match TrackEventType::try_from(event.event_type.unwrap_or_default()) {
            Ok(TrackEventType::SliceBegin) => {
                let (name, category, extracted_annotations) = {
                    let sequence = self.sequences.get(&sequence_id);
                    let name = event
                        .name
                        .clone()
                        .or_else(|| {
                            event
                                .name_iid
                                .and_then(|iid| sequence?.event_names.get(&iid).cloned())
                        })
                        .unwrap_or_else(|| "Unnamed slice".to_owned());
                    let category = event
                        .categories
                        .first()
                        .cloned()
                        .or_else(|| {
                            event
                                .category_iids
                                .first()
                                .and_then(|iid| sequence?.categories.get(iid).cloned())
                        })
                        .unwrap_or_else(|| "track_event".to_owned());
                    let extracted = extract_debug_annotations(sequence, &event.debug_annotations);
                    (name, category, extracted)
                };
                let name_id = self.strings.intern(&name);
                let category_id = if category == "track_event" {
                    self.fallback_category_id
                } else {
                    self.strings.intern(&category)
                };
                let annotations = extracted_annotations
                    .into_iter()
                    .map(|(key, value)| RawAnnotation {
                        key_id: self.strings.intern(&key),
                        value: match value {
                            ExtractedAnnotationValue::Bool(v) => AnnotationValue::Bool(v),
                            ExtractedAnnotationValue::Int(v) => AnnotationValue::Int(v),
                            ExtractedAnnotationValue::Uint(v) => AnnotationValue::Uint(v),
                            ExtractedAnnotationValue::Double(v) => AnnotationValue::Double(v),
                            ExtractedAnnotationValue::String(v) => {
                                AnnotationValue::String(self.strings.intern(&v))
                            }
                        },
                    })
                    .collect();
                let track_index = self.ensure_track(uuid);
                self.tracks[track_index]
                    .pending_events
                    .push(RawPendingSliceEvent::Begin {
                        stamp,
                        name_id,
                        category_id,
                        annotations,
                        flow_ids: event
                            .flow_ids
                            .iter()
                            .chain(&event.flow_ids_old)
                            .copied()
                            .collect(),
                        terminating_flow_ids: event
                            .terminating_flow_ids
                            .iter()
                            .chain(&event.terminating_flow_ids_old)
                            .copied()
                            .collect(),
                    });
            }
            Ok(TrackEventType::SliceEnd) => {
                let track_index = self.ensure_track(uuid);
                self.tracks[track_index]
                    .pending_events
                    .push(RawPendingSliceEvent::End { stamp });
            }
            Ok(TrackEventType::Counter) => {
                let (name, unit) = self
                    .counter_descriptors
                    .get(&uuid)
                    .cloned()
                    .unwrap_or_else(|| (format!("Counter {uuid}"), None));
                let value = event
                    .double_counter_value
                    .or_else(|| event.counter_value.map(|value| value as f64));
                if let Some(value) = value {
                    add_raw_counter_sample(
                        &mut self.counter_tracks,
                        &mut self.counter_indexes,
                        name,
                        unit,
                        stamp,
                        value,
                    );
                }
            }
            _ => {}
        }
    }

    fn ingest_gpu_render_stage(
        &mut self,
        sequence_id: u32,
        event: &crate::perfetto_proto::GpuRenderStageEvent,
        stamp: RawClockStamp,
    ) {
        let queue_iid = event
            .hw_queue_iid
            .unwrap_or_else(|| event.hw_queue_id.map_or(0, |queue_id| queue_id as u64));
        let sequence = self.sequences.get(&sequence_id);
        let queue_name = sequence
            .and_then(|seq| seq.gpu_names.get(&queue_iid).cloned())
            .unwrap_or_else(|| format!("GPU Queue {queue_iid}"));
        let key = (
            sequence_id,
            event.gpu_id.unwrap_or_default(),
            queue_iid,
            self.strings.intern(&queue_name),
        );
        let gpu_uuid = *self.gpu_track_uuids.entry(key).or_insert_with(|| {
            self.next_gpu_uuid = self.next_gpu_uuid.saturating_sub(1);
            self.next_gpu_uuid
        });
        let name = event
            .name
            .clone()
            .or_else(|| {
                event
                    .name_iid
                    .and_then(|iid| sequence?.event_names.get(&iid).cloned())
            })
            .or_else(|| {
                event
                    .stage_iid
                    .and_then(|iid| sequence?.gpu_names.get(&iid).cloned())
            })
            .unwrap_or_else(|| format!("GPU Stage {}", event.stage_id.unwrap_or_default()));
        let name_id = self.strings.intern(&name);
        let duration_ns = event.duration.unwrap_or_default();
        let track_index = self.ensure_gpu_track(gpu_uuid, queue_name);
        self.tracks[track_index].direct_slices.push(RawDirectSlice {
            stamp,
            dur_ns: duration_ns,
            depth: 0,
            name_id,
            category_id: self.gpu_category_id,
            correlation_key: event.event_id,
        });
    }

    fn ingest_gpu_counter(
        &mut self,
        sequence_id: u32,
        event: &GpuCounterEvent,
        stamp: RawClockStamp,
    ) {
        let sequence = self.sequences.get(&sequence_id);
        let descriptor = event
            .counter_descriptor_iid
            .and_then(|iid| sequence?.gpu_counter_names.get(&iid))
            .cloned()
            .unwrap_or_else(|| gpu_counter_specs(event.counter_descriptor.as_ref()));
        for sample in &event.counters {
            let counter_id = sample.counter_id.unwrap_or_default();
            let (name, unit) = descriptor.get(&counter_id).cloned().unwrap_or_else(|| {
                (
                    format!(
                        "GPU {} Counter {counter_id}",
                        event.gpu_id.unwrap_or_default()
                    ),
                    None,
                )
            });
            let value = sample
                .double_value
                .or_else(|| sample.int_value.map(|value| value as f64));
            if let Some(value) = value {
                add_raw_counter_sample(
                    &mut self.counter_tracks,
                    &mut self.counter_indexes,
                    name,
                    unit,
                    stamp,
                    value,
                );
            }
        }
    }

    fn finish(self) -> TraceSession {
        // Resolve every deferred raw timestamp in emission order after all ClockSnapshots arrived.
        enum StampRef {
            Pending {
                track_idx: usize,
                event_idx: usize,
            },
            Direct {
                track_idx: usize,
                slice_idx: usize,
            },
            Counter {
                counter_idx: usize,
                sample_idx: usize,
            },
        }

        let referenced_parents: HashSet<u64> = self
            .tracks
            .iter()
            .filter(|track| !track.pending_events.is_empty() || !track.direct_slices.is_empty())
            .filter_map(|track| track.parent_uuid)
            .collect();

        let mut active_tracks: Vec<TrackAccumulator> = self
            .tracks
            .into_iter()
            .filter(|track| {
                !track.pending_events.is_empty()
                    || !track.direct_slices.is_empty()
                    || (matches!(track.kind, TrackKind::Process { .. })
                        && referenced_parents.contains(&track.uuid))
            })
            .collect();

        let mut ordered_stamps: Vec<(u64, RawClockStamp, StampRef)> = Vec::new();
        for (track_idx, track) in active_tracks.iter().enumerate() {
            for (event_idx, ev) in track.pending_events.iter().enumerate() {
                let stamp = match ev {
                    RawPendingSliceEvent::Begin { stamp, .. }
                    | RawPendingSliceEvent::End { stamp } => *stamp,
                };
                ordered_stamps.push((
                    stamp.order,
                    stamp,
                    StampRef::Pending {
                        track_idx,
                        event_idx,
                    },
                ));
            }
            for (slice_idx, slice) in track.direct_slices.iter().enumerate() {
                ordered_stamps.push((
                    slice.stamp.order,
                    slice.stamp,
                    StampRef::Direct {
                        track_idx,
                        slice_idx,
                    },
                ));
            }
        }
        for (counter_idx, counter) in self.counter_tracks.iter().enumerate() {
            for (sample_idx, sample) in counter.samples.iter().enumerate() {
                ordered_stamps.push((
                    sample.stamp.order,
                    sample.stamp,
                    StampRef::Counter {
                        counter_idx,
                        sample_idx,
                    },
                ));
            }
        }
        ordered_stamps.sort_unstable_by_key(|(order, _, _)| *order);

        let mut resolved_pending: Vec<Vec<u64>> = active_tracks
            .iter()
            .map(|t| vec![0_u64; t.pending_events.len()])
            .collect();
        let mut resolved_direct: Vec<Vec<u64>> = active_tracks
            .iter()
            .map(|t| vec![0_u64; t.direct_slices.len()])
            .collect();
        let mut resolved_counter: Vec<Vec<u64>> = self
            .counter_tracks
            .iter()
            .map(|c| vec![0_u64; c.samples.len()])
            .collect();

        let mut incremental_state: HashMap<(u32, u32, u32), u64> = HashMap::new();
        let mut min_timestamp = u64::MAX;
        let mut max_timestamp = 0_u64;

        for (_, stamp, target) in ordered_stamps {
            let ts = self.clocks.convert(stamp, &mut incremental_state);
            min_timestamp = min_timestamp.min(ts);
            match target {
                StampRef::Pending {
                    track_idx,
                    event_idx,
                } => {
                    resolved_pending[track_idx][event_idx] = ts;
                    max_timestamp = max_timestamp.max(ts);
                }
                StampRef::Direct {
                    track_idx,
                    slice_idx,
                } => {
                    resolved_direct[track_idx][slice_idx] = ts;
                    let dur = active_tracks[track_idx].direct_slices[slice_idx].dur_ns;
                    max_timestamp = max_timestamp.max(ts.saturating_add(dur));
                }
                StampRef::Counter {
                    counter_idx,
                    sample_idx,
                } => {
                    resolved_counter[counter_idx][sample_idx] = ts;
                    max_timestamp = max_timestamp.max(ts);
                }
            }
        }

        if min_timestamp == u64::MAX {
            min_timestamp = 0;
        }

        let mut uuid_to_new_id: HashMap<u64, TrackId> = HashMap::new();
        for (index, track) in active_tracks.iter().enumerate() {
            uuid_to_new_id.insert(track.uuid, index as TrackId);
        }

        struct FlowEndpoint {
            flow_id: u64,
            track_id: TrackId,
            domain: TrackDomain,
            depth: u16,
            slice_index: u32,
            start_ns: u64,
            end_ns: u64,
            is_terminating: bool,
        }

        let mut built_tracks = Vec::with_capacity(active_tracks.len());
        let mut flow_endpoints: HashMap<u64, Vec<FlowEndpoint>> = HashMap::new();

        for (index, acc) in active_tracks.drain(..).enumerate() {
            let mut raw_slices: Vec<RawSlice> =
                Vec::with_capacity(acc.direct_slices.len() + acc.pending_events.len() / 2);
            let mut raw_annotations: Vec<(usize, RawAnnotation)> = Vec::new();
            let mut raw_flow_refs: Vec<(usize, u64, bool)> = Vec::new();
            let mut track_end_ns = 0_u64;

            for (slice_idx, direct) in acc.direct_slices.into_iter().enumerate() {
                let start_ns = resolved_direct[index][slice_idx];
                track_end_ns = track_end_ns.max(start_ns.saturating_add(direct.dur_ns));
                raw_slices.push(RawSlice {
                    start_ns,
                    dur_ns: direct.dur_ns,
                    depth: direct.depth,
                    name_id: direct.name_id,
                    category_id: direct.category_id,
                    correlation_key: direct.correlation_key,
                });
            }

            let mut pending: Vec<PendingSliceEvent> = acc
                .pending_events
                .into_iter()
                .enumerate()
                .map(|(event_idx, ev)| {
                    let timestamp_ns = resolved_pending[index][event_idx];
                    match ev {
                        RawPendingSliceEvent::Begin {
                            stamp,
                            name_id,
                            category_id,
                            annotations,
                            flow_ids,
                            terminating_flow_ids,
                        } => PendingSliceEvent::Begin {
                            timestamp_ns,
                            order: stamp.order,
                            name_id,
                            category_id,
                            annotations,
                            flow_ids,
                            terminating_flow_ids,
                        },
                        RawPendingSliceEvent::End { stamp } => PendingSliceEvent::End {
                            timestamp_ns,
                            order: stamp.order,
                        },
                    }
                })
                .collect();

            // Sort out-of-order packets by (timestamp_ns, End-before-Begin, packet order) before pairing.
            pending.sort_unstable_by_key(PendingSliceEvent::sort_key);
            let mut open_slices: Vec<OpenSlice> = Vec::new();

            let mut push_closed_slice = |open: OpenSlice, end_ts: u64| {
                let raw_idx = raw_slices.len();
                raw_slices.push(RawSlice {
                    start_ns: open.start_ns,
                    dur_ns: end_ts.saturating_sub(open.start_ns),
                    depth: open.depth,
                    name_id: open.name_id,
                    category_id: open.category_id,
                    correlation_key: None,
                });
                for ann in open.annotations {
                    raw_annotations.push((raw_idx, ann));
                }
                for flow_id in open.flow_ids {
                    raw_flow_refs.push((raw_idx, flow_id, false));
                }
                for flow_id in open.terminating_flow_ids {
                    raw_flow_refs.push((raw_idx, flow_id, true));
                }
            };

            for event in pending {
                track_end_ns = track_end_ns.max(event.timestamp_ns());
                match event {
                    PendingSliceEvent::Begin {
                        timestamp_ns,
                        name_id,
                        category_id,
                        annotations,
                        flow_ids,
                        terminating_flow_ids,
                        ..
                    } => {
                        let depth = open_slices.len().min(u16::MAX as usize) as u16;
                        open_slices.push(OpenSlice {
                            start_ns: timestamp_ns,
                            depth,
                            name_id,
                            category_id,
                            annotations,
                            flow_ids,
                            terminating_flow_ids,
                        });
                    }
                    PendingSliceEvent::End { timestamp_ns, .. } => {
                        if let Some(open) = open_slices.pop() {
                            push_closed_slice(open, timestamp_ns);
                        }
                    }
                }
            }

            // Clamp unclosed slices to this track's own last event timestamp rather than global max.
            while let Some(open) = open_slices.pop() {
                push_closed_slice(open, track_end_ns);
            }

            for slice in &mut raw_slices {
                slice.start_ns = slice.start_ns.saturating_sub(min_timestamp);
            }
            let track_id = index as TrackId;
            let parent_id = acc
                .parent_uuid
                .and_then(|parent_uuid| uuid_to_new_id.get(&parent_uuid).copied());
            let (track, placements) = Track::from_raw_slices_detailed(
                track_id,
                acc.name_id,
                acc.kind,
                parent_id,
                raw_slices,
                raw_annotations,
            );
            let domain = track.domain();
            for (raw_idx, flow_id, is_terminating) in raw_flow_refs {
                if let Some(&(depth, slice_index)) = placements.get(raw_idx)
                    && let Some(slice) = track.slice(depth, slice_index as usize)
                {
                    flow_endpoints
                        .entry(flow_id)
                        .or_default()
                        .push(FlowEndpoint {
                            flow_id,
                            track_id,
                            domain,
                            depth,
                            slice_index,
                            start_ns: slice.start_ns,
                            end_ns: slice.end_ns(),
                            is_terminating,
                        });
                }
            }
            built_tracks.push(track);
        }

        let mut flows = Vec::new();
        for (_, mut endpoints) in flow_endpoints {
            if endpoints.len() < 2 {
                continue;
            }
            endpoints.sort_unstable_by_key(|ep| {
                (
                    ep.start_ns,
                    ep.end_ns,
                    ep.track_id,
                    ep.depth,
                    ep.slice_index,
                )
            });
            for pair in endpoints.windows(2) {
                let src = &pair[0];
                let dst = &pair[1];
                if src.is_terminating {
                    break;
                }
                if (src.track_id, src.depth, src.slice_index)
                    == (dst.track_id, dst.depth, dst.slice_index)
                {
                    continue;
                }
                let kind = if src.domain == TrackDomain::Cpu && dst.domain == TrackDomain::Gpu {
                    FlowKind::CpuToGpu
                } else {
                    FlowKind::CrossTrack
                };
                flows.push(FlowEdge {
                    flow_id: src.flow_id,
                    kind,
                    src_track_id: src.track_id,
                    src_depth: src.depth,
                    src_slice_index: src.slice_index,
                    src_ts_ns: src.end_ns,
                    dst_track_id: dst.track_id,
                    dst_depth: dst.depth,
                    dst_slice_index: dst.slice_index,
                    dst_ts_ns: dst.start_ns,
                });
            }
        }
        flows.sort_unstable_by_key(|edge| (edge.src_ts_ns, edge.dst_ts_ns, edge.flow_id));

        let end_ns = max_timestamp.saturating_sub(min_timestamp);

        let counters: Vec<CounterTrack> = self
            .counter_tracks
            .into_iter()
            .enumerate()
            .map(|(counter_idx, counter)| {
                let mut samples: Vec<CounterSample> = counter
                    .samples
                    .into_iter()
                    .enumerate()
                    .map(|(sample_idx, sample)| CounterSample {
                        timestamp_ns: resolved_counter[counter_idx][sample_idx]
                            .saturating_sub(min_timestamp),
                        value: sample.value,
                    })
                    .collect();
                samples.sort_unstable_by_key(|s| s.timestamp_ns);
                CounterTrack {
                    name: counter.name,
                    unit: counter.unit,
                    samples,
                }
            })
            .collect();

        TraceSession {
            source_format: SourceFormat::Perfetto,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo::default(),
            start_ns: 0,
            end_ns,
            strings: self.strings,
            frames: Vec::new(),
            tracks: built_tracks,
            counters,
            flows,
            correlation_anchors: Vec::new(),
        }
    }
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
    let ids: HashSet<_> = s.tracks.iter().map(|t| t.id).collect();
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
    detect_frames(&mut s);
    Ok(s)
}

/// Two-tier frame boundary detection:
/// 1. Explicit frame slices on the single highest-priority track (avoids duplicated frames across tracks).
/// 2. Fallback to Present / SwapBuffers intervals when explicit frame markers are absent.
pub(crate) fn detect_frames(s: &mut TraceSession) {
    let mut candidates = Vec::new();
    let (frames, source) = frame_ranges(&s.tracks, &s.strings, s.end_ns, &mut candidates);
    s.frames = frames;
    if s.source_format == SourceFormat::Perfetto && candidates.len() > 1 {
        s.metadata.ambiguous_stream = true;
        s.warnings.push(format!("Multiple GPU frame tracks with different boundaries ({}). Select columns.track_prefix for gating.", candidates.join(", ")));
    }
    if let Some(source) = source {
        if source == "present_interval" {
            // Keep the leading fragment visible for navigation. Its initial
            // boundary is unknown, so never use it in pacing or CI statistics.
            s.metadata.warmup_frames = s.metadata.warmup_frames.max(1);
            s.warnings.push("Present-derived intervals. Excluded the incomplete first interval from frame statistics.".into());
        }
        s.metadata.frame_source.get_or_insert_with(|| source.into());
    }
}
fn frame_ranges(
    tracks: &[Track],
    strings: &StringInterner,
    session_end_ns: u64,
    candidates: &mut Vec<String>,
) -> (Vec<FrameRecord>, Option<&'static str>) {
    type ExplicitFrameCandidate = ((u8, usize), Vec<(u64, u64)>);
    let mut best_explicit: Option<ExplicitFrameCandidate> = None;

    for track in tracks {
        let Some(root_lane) = track.lanes.first() else {
            continue;
        };
        let mut ranges = Vec::new();
        for slice in &root_lane.slices {
            let name = strings.get(slice.name_id).unwrap_or("");
            let category = strings.get(slice.category_id).unwrap_or("");
            if is_explicit_frame_slice(name, category) {
                ranges.push((slice.start_ns, slice.end_ns()));
            }
        }
        if ranges.is_empty() {
            continue;
        }
        let track_name = strings
            .get(track.name_id)
            .unwrap_or("")
            .to_ascii_lowercase();
        let priority = if matches!(track.kind, TrackKind::GpuQueue { .. }) {
            3
        } else if track_name.contains("render") {
            2
        } else {
            1
        };
        if priority == 3
            && ranges.len() >= 2
            && (candidates.is_empty()
                || best_explicit
                    .as_ref()
                    .is_some_and(|(_, previous)| previous != &ranges))
        {
            candidates.push(strings.get(track.name_id).unwrap_or("GPU").to_owned());
        }
        let score = (
            priority + if ranges.len() >= 2 { 4 } else { 0 },
            ranges.len(),
        );
        if best_explicit.as_ref().is_none_or(|(best, _)| score > *best) {
            best_explicit = Some((score, ranges));
        }
    }

    if best_explicit.as_ref().is_some_and(|(_, r)| r.len() >= 2)
        && let Some((_, mut ranges)) = best_explicit
    {
        ranges.sort_unstable_by_key(|(start_ns, _)| *start_ns);
        return (
            ranges
                .into_iter()
                .enumerate()
                .map(|(idx, (start_ns, end_ns))| FrameRecord {
                    frame_number: idx as u64,
                    start_ns,
                    end_ns: end_ns.max(start_ns.saturating_add(1)),
                })
                .collect(),
            Some("explicit_slice"),
        );
    }

    // Tier 2: Present / SwapBuffers events across all tracks & depths.
    let mut best_presents: Option<(usize, Vec<(u64, u64)>)> = None;
    for track in tracks {
        let mut presents = Vec::new();
        for lane in &track.lanes {
            for slice in &lane.slices {
                let name = strings.get(slice.name_id).unwrap_or("");
                if is_present_slice(name) {
                    presents.push((slice.start_ns, slice.end_ns()));
                }
            }
        }
        if presents.is_empty() {
            continue;
        }
        let count = presents.len();
        if best_presents.as_ref().is_none_or(|(best, _)| count > *best) {
            best_presents = Some((count, presents));
        }
    }

    if let Some((_, mut presents)) =
        best_presents.filter(|(count, _)| *count >= 2 || best_explicit.is_none())
    {
        presents.sort_unstable_by_key(|(_, end_ns)| *end_ns);
        let mut frames = Vec::with_capacity(presents.len());
        let mut prev_end = 0_u64;
        for (idx, (start_ns, end_ns)) in presents.into_iter().enumerate() {
            let frame_start = if idx == 0 {
                prev_end.min(start_ns)
            } else {
                prev_end
            };
            let frame_end = end_ns
                .max(frame_start.saturating_add(1))
                .min(session_end_ns.max(frame_start.saturating_add(1)));
            frames.push(FrameRecord {
                frame_number: idx as u64,
                start_ns: frame_start,
                end_ns: frame_end,
            });
            prev_end = frame_end;
        }
        return (frames, Some("present_interval"));
    }

    if let Some((_, mut ranges)) = best_explicit {
        ranges.sort_unstable_by_key(|(start_ns, _)| *start_ns);
        return (
            ranges
                .into_iter()
                .enumerate()
                .map(|(idx, (start_ns, end_ns))| FrameRecord {
                    frame_number: idx as u64,
                    start_ns,
                    end_ns: end_ns.max(start_ns.saturating_add(1)),
                })
                .collect(),
            Some("explicit_slice"),
        );
    }

    (Vec::new(), None)
}

fn is_explicit_frame_slice(name: &str, category: &str) -> bool {
    let lower_cat = category.to_ascii_lowercase();
    if lower_cat.contains("frametimeline") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower == "frame"
        || lower.starts_with("frame ")
        || lower.starts_with("frame#")
        || lower == "frametick"
        || lower == "renderframe"
        || lower == "choreographer#doframe"
        || lower == "actual timeline"
        || lower == "expected timeline"
}

fn is_present_slice(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "present"
        || lower.contains("vkqueuepresentkhr")
        || lower.contains("queuepresent")
        || lower.contains("idxgiswapchain::present")
        || lower.contains("eglswapbuffers")
        || lower.contains("glxswapbuffers")
        || lower.contains("swapbuffers")
        || lower.contains("cametaldrawable")
}

fn descriptor_metadata(descriptor: &TrackDescriptor, uuid: u64) -> (String, TrackKind) {
    if let Some(thread) = &descriptor.thread {
        let tid = thread.tid.unwrap_or(uuid as i64).max(0) as u64;
        let name = thread
            .thread_name
            .clone()
            .or_else(|| descriptor.name.clone())
            .unwrap_or_else(|| format!("Thread {tid}"));
        return (name, TrackKind::Thread { tid });
    }
    if let Some(process) = &descriptor.process {
        let pid = process.pid.unwrap_or(uuid as i32).max(0) as u32;
        let name = process
            .process_name
            .clone()
            .or_else(|| descriptor.name.clone())
            .unwrap_or_else(|| format!("Process {pid}"));
        return (name, TrackKind::Process { pid });
    }
    let name = descriptor
        .name
        .clone()
        .unwrap_or_else(|| format!("Track {uuid}"));
    let lower = name.to_ascii_lowercase();
    let kind = if lower == "gpu"
        || lower.starts_with("gpu queue")
        || [
            "graphics queue",
            "compute queue",
            "copy queue",
            "transfer queue",
        ]
        .iter()
        .any(|q| lower.starts_with(q))
    {
        TrackKind::GpuQueue {
            queue_name: name.clone(),
        }
    } else {
        TrackKind::Generic
    };
    (name, kind)
}

fn add_raw_counter_sample(
    counters: &mut Vec<RawCounterTrack>,
    indexes: &mut HashMap<String, usize>,
    name: String,
    unit: Option<String>,
    stamp: RawClockStamp,
    value: f64,
) {
    let index = *indexes.entry(name.clone()).or_insert_with(|| {
        let index = counters.len();
        counters.push(RawCounterTrack {
            name,
            unit,
            samples: Vec::new(),
        });
        index
    });
    counters[index]
        .samples
        .push(RawCounterSample { stamp, value });
}

fn gpu_counter_specs(
    descriptor: Option<&GpuCounterDescriptor>,
) -> HashMap<u32, (String, Option<String>)> {
    descriptor
        .into_iter()
        .flat_map(|descriptor| &descriptor.specs)
        .filter_map(|spec| Some((spec.counter_id?, (spec.name.clone()?, None))))
        .collect()
}

enum ExtractedAnnotationValue {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    String(String),
}

fn extract_debug_annotations(
    sequence: Option<&SequenceState>,
    annotations: &[DebugAnnotation],
) -> Vec<(String, ExtractedAnnotationValue)> {
    let mut out = Vec::with_capacity(annotations.len());
    for ann in annotations {
        let Some(key) = ann.name.clone().or_else(|| {
            ann.name_iid
                .and_then(|iid| sequence?.debug_annotation_names.get(&iid).cloned())
        }) else {
            continue;
        };
        let value = if let Some(v) = ann.bool_value {
            ExtractedAnnotationValue::Bool(v)
        } else if let Some(v) = ann.int_value {
            ExtractedAnnotationValue::Int(v)
        } else if let Some(v) = ann.uint_value {
            ExtractedAnnotationValue::Uint(v)
        } else if let Some(v) = ann.double_value {
            ExtractedAnnotationValue::Double(v)
        } else if let Some(v) = ann.pointer_value {
            ExtractedAnnotationValue::Uint(v)
        } else if let Some(v) = &ann.string_value {
            ExtractedAnnotationValue::String(v.clone())
        } else if let Some(v) = ann
            .string_value_iid
            .and_then(|iid| sequence?.debug_annotation_string_values.get(&iid).cloned())
        {
            ExtractedAnnotationValue::String(v)
        } else {
            continue;
        };
        out.push((key, value));
    }
    out
}

fn update_interned_data(sequence: &mut SequenceState, data: &InternedData) {
    for entry in &data.event_names {
        if let (Some(iid), Some(name)) = (entry.iid, &entry.name) {
            sequence.event_names.insert(iid, name.clone());
        }
    }
    for entry in &data.event_categories {
        if let (Some(iid), Some(name)) = (entry.iid, &entry.name) {
            sequence.categories.insert(iid, name.clone());
        }
    }
    for entry in &data.debug_annotation_names {
        if let (Some(iid), Some(name)) = (entry.iid, &entry.name) {
            sequence.debug_annotation_names.insert(iid, name.clone());
        }
    }
    for entry in &data.debug_annotation_string_values {
        if let (Some(iid), Some(name)) = (entry.iid, &entry.name) {
            sequence
                .debug_annotation_string_values
                .insert(iid, name.clone());
        }
    }
    for entry in &data.gpu_specifications {
        if let (Some(iid), Some(name)) = (entry.iid, &entry.name) {
            sequence.gpu_names.insert(iid, name.clone());
        }
    }
    for entry in &data.gpu_counter_descriptors {
        if let (Some(iid), Some(descriptor)) = (entry.iid, &entry.descriptor) {
            sequence
                .gpu_counter_names
                .insert(iid, gpu_counter_specs(Some(descriptor)));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;
    use crate::perfetto_proto::{
        ClockReading, CounterDescriptor, GpuCounter, GpuCounterSpec, GpuRenderStageEvent,
        InternedGpuSpecification, InternedName, ProcessDescriptor, ThreadDescriptor, Trace,
        TracePacketDefaults, TrackEventDefaults,
    };

    fn event(
        sequence_id: u32,
        timestamp: u64,
        event_type: TrackEventType,
        track_uuid: Option<u64>,
        name_iid: Option<u64>,
    ) -> TracePacket {
        TracePacket {
            timestamp: Some(timestamp),
            trusted_packet_sequence_id: Some(sequence_id),
            track_event: Some(TrackEvent {
                event_type: Some(event_type as i32),
                track_uuid,
                name_iid,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn parses_out_of_order_events_late_clock_snapshot_and_packet_defaults() {
        let trace = Trace {
            packet: vec![
                // Sequence 1 sets default track_uuid = 42 and default clock = 64 BEFORE ClockSnapshot arrives!
                TracePacket {
                    trusted_packet_sequence_id: Some(1),
                    trace_packet_defaults: Some(TracePacketDefaults {
                        timestamp_clock_id: Some(64),
                        track_event_defaults: Some(TrackEventDefaults {
                            track_uuid: Some(42),
                        }),
                    }),
                    interned_data: Some(InternedData {
                        event_names: vec![
                            InternedName {
                                iid: Some(1),
                                name: Some("Frame".to_owned()),
                            },
                            InternedName {
                                iid: Some(2),
                                name: Some("GBuffer".to_owned()),
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(42),
                        name: Some("Render Thread".to_owned()),
                        thread: Some(ThreadDescriptor {
                            pid: Some(10),
                            tid: Some(42),
                            thread_name: Some("Render Thread".to_owned()),
                        }),
                        process: Some(ProcessDescriptor {
                            pid: Some(10),
                            process_name: Some("Renderer".to_owned()),
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(77),
                        name: Some("Draw Calls".to_owned()),
                        counter: Some(CounterDescriptor {
                            unit: Some(CounterUnit::Count as i32),
                            unit_name: None,
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // Intentionally out-of-order End before Begin; clock 64 (+900 offset -> 1000..1400)
                event(1, 500, TrackEventType::SliceEnd, None, None),
                event(1, 100, TrackEventType::SliceBegin, None, Some(1)),
                event(1, 220, TrackEventType::SliceEnd, None, None),
                event(1, 120, TrackEventType::SliceBegin, None, Some(2)),
                TracePacket {
                    timestamp: Some(1_050),
                    timestamp_clock_id: Some(BuiltinClock::Boottime as u32),
                    gpu_render_stage_event: Some(GpuRenderStageEvent {
                        event_id: Some(91),
                        duration: Some(50),
                        hw_queue_id: Some(2),
                        stage_id: Some(4),
                        gpu_id: Some(0),
                        name: Some("GPU ShadowPass".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                TracePacket {
                    timestamp: Some(1_080),
                    timestamp_clock_id: Some(BuiltinClock::Boottime as u32),
                    gpu_counter_event: Some(GpuCounterEvent {
                        counter_descriptor: Some(GpuCounterDescriptor {
                            specs: vec![GpuCounterSpec {
                                counter_id: Some(3),
                                name: Some("GPU Utilization".to_owned()),
                            }],
                        }),
                        counters: vec![GpuCounter {
                            counter_id: Some(3),
                            double_value: Some(0.75),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // Late global ClockSnapshot arriving at the end of the file!
                TracePacket {
                    trusted_packet_sequence_id: Some(99),
                    clock_snapshot: Some(ClockSnapshot {
                        primary_trace_clock: Some(BuiltinClock::Boottime as i32),
                        clocks: vec![
                            ClockReading {
                                clock_id: Some(BuiltinClock::Boottime as u32),
                                timestamp: Some(1_000),
                                is_incremental: Some(false),
                                unit_multiplier_ns: Some(1),
                            },
                            ClockReading {
                                clock_id: Some(64),
                                timestamp: Some(100),
                                is_incremental: Some(false),
                                unit_multiplier_ns: Some(1),
                            },
                        ],
                    }),
                    ..Default::default()
                },
            ],
        };

        let bytes = trace.encode_to_vec();
        let session = parse_bytes(&bytes).unwrap();
        let from_reader = parse_reader(Cursor::new(&bytes)).unwrap();
        assert_eq!(session.tracks.len(), 2);
        assert_eq!(from_reader.tracks.len(), 2);
        assert_eq!(session.frames.len(), 1);
        assert_eq!(session.frames[0].start_ns, 0);
        assert_eq!(session.frames[0].end_ns, 400);
        assert_eq!(session.tracks[0].depth_count(), 2);
        assert_eq!(session.tracks[0].lanes[0].slices[0].dur_ns, 400);
        assert_eq!(session.tracks[0].lanes[1].slices[0].dur_ns, 100);
        assert_eq!(session.tracks[1].lanes[0].slices[0].start_ns, 50);
        assert_eq!(session.tracks[1].lanes[0].slices[0].dur_ns, 50);
        assert_eq!(session.counters[0].name, "GPU Utilization");
        assert_eq!(session.counters[0].samples[0].timestamp_ns, 80);
    }

    #[test]
    fn unclosed_slice_clamps_to_its_own_track_end_not_global_max() {
        let trace = Trace {
            packet: vec![
                event(1, 100, TrackEventType::SliceBegin, Some(1), None),
                event(1, 150, TrackEventType::SliceBegin, Some(1), None),
                event(1, 150, TrackEventType::SliceEnd, Some(1), None),
                event(2, 10_000, TrackEventType::SliceBegin, Some(2), None),
                event(2, 10_100, TrackEventType::SliceEnd, Some(2), None),
            ],
        };
        let session = parse_bytes(&trace.encode_to_vec()).unwrap();
        let track1 = &session.tracks[0];
        assert_eq!(track1.lanes[0].slices[0].dur_ns, 50);
    }

    #[test]
    fn parses_gzip_pftrace_and_rejects_malformed_protobuf() {
        let trace = Trace {
            packet: vec![
                TracePacket {
                    timestamp: Some(1_000),
                    trusted_packet_sequence_id: Some(1),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(1),
                        name: Some("Frame 0".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(1, 2_000, TrackEventType::SliceEnd, Some(1), None),
            ],
        };
        let raw = trace.encode_to_vec();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).unwrap();
        let gz = encoder.finish().unwrap();

        let from_bytes = parse_bytes(&gz).unwrap();
        let from_reader = parse_reader(Cursor::new(&gz)).unwrap();
        assert_eq!(from_bytes.total_slice_count(), 1);
        assert_eq!(from_reader.total_slice_count(), 1);
        assert_eq!(from_bytes.frames.len(), 1);
        assert!(PerfettoIngestor.can_ingest(Path::new("capture.pftrace.gz")));
        assert!(PerfettoIngestor.can_ingest(Path::new("capture.pftrace")));
        assert!(parse_bytes(&[0x0a, 0x05]).is_err());
    }

    #[test]
    fn detects_frames_from_present_and_deduplicates_explicit_frame_tracks() {
        // Deduplicate explicit Frame slices across multiple tracks.
        let dup_trace = Trace {
            packet: vec![
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(1),
                        name: Some("Main Thread".to_owned()),
                        thread: Some(ThreadDescriptor {
                            tid: Some(1),
                            thread_name: Some("Main Thread".to_owned()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(2),
                        name: Some("Render Thread".to_owned()),
                        thread: Some(ThreadDescriptor {
                            tid: Some(2),
                            thread_name: Some("Render Thread".to_owned()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                TracePacket {
                    timestamp: Some(0),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(1),
                        name: Some("Frame".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 100, TrackEventType::SliceEnd, Some(1), None),
                TracePacket {
                    timestamp: Some(100),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(1),
                        name: Some("Frame".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 200, TrackEventType::SliceEnd, Some(1), None),
                TracePacket {
                    timestamp: Some(10),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(2),
                        name: Some("Frame".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 110, TrackEventType::SliceEnd, Some(2), None),
                TracePacket {
                    timestamp: Some(110),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(2),
                        name: Some("Frame".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 210, TrackEventType::SliceEnd, Some(2), None),
            ],
        };
        let dup_session = parse_bytes(&dup_trace.encode_to_vec()).unwrap();
        assert_eq!(dup_session.frames.len(), 2);

        // Fallback to vkQueuePresentKHR when no explicit Frame slice exists.
        let present_trace = Trace {
            packet: vec![
                TracePacket {
                    timestamp: Some(0),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(5),
                        name: Some("vkQueuePresentKHR".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 16_000, TrackEventType::SliceEnd, Some(5), None),
                TracePacket {
                    timestamp: Some(30_000),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(5),
                        name: Some("vkQueuePresentKHR".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(0, 32_000, TrackEventType::SliceEnd, Some(5), None),
            ],
        };
        let present_session = parse_bytes(&present_trace.encode_to_vec()).unwrap();
        assert_eq!(present_session.metadata.warmup_frames, 1);
        assert_eq!(
            present_session.metadata.frame_source.as_deref(),
            Some("present_interval")
        );
        assert_eq!(present_session.frames.len(), 2);
        assert_eq!(present_session.frames[0].start_ns, 0);
        assert_eq!(present_session.frames[0].end_ns, 16_000);
        assert_eq!(present_session.frames[1].start_ns, 16_000);
        assert_eq!(present_session.frames[1].end_ns, 32_000);
    }

    #[test]
    fn gpu_queues_respect_sequence_and_reassigned_interned_ids() {
        let mut trace = Trace::default();
        // Same queue number and name on independent producers, followed by
        // a new mapping for that number after an incremental state reset.
        for (sequence, queue, start) in [(1, "app-A", 100), (2, "app-A", 110), (2, "app-B", 320)] {
            trace.packet.push(TracePacket {
                trusted_packet_sequence_id: Some(sequence),
                sequence_flags: Some(1),
                interned_data: Some(InternedData {
                    gpu_specifications: vec![InternedGpuSpecification {
                        iid: Some(7),
                        name: Some(queue.into()),
                        ..Default::default()
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            });
            for timestamp in [start, start + 100] {
                trace.packet.push(TracePacket {
                    trusted_packet_sequence_id: Some(sequence),
                    timestamp: Some(timestamp),
                    gpu_render_stage_event: Some(GpuRenderStageEvent {
                        gpu_id: Some(0),
                        hw_queue_iid: Some(7),
                        name: Some("Frame".into()),
                        duration: Some(100),
                        ..Default::default()
                    }),
                    ..Default::default()
                });
            }
        }
        let bytes = trace.encode_to_vec();
        let all = parse_bytes(&bytes).unwrap();
        assert_eq!(all.tracks.len(), 3);
        assert!(all.metadata.ambiguous_stream);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("multi.pftrace");
        std::fs::write(&path, bytes).unwrap();
        assert!(
            read_filtered(&path, "app-A")
                .unwrap()
                .metadata
                .ambiguous_stream
        );
        let selected = read_filtered(&path, "app-B").unwrap();
        assert_eq!(selected.tracks.len(), 1);
        assert_eq!(selected.tracks[0].id, all.tracks[2].id);
        assert_eq!(selected.frames.len(), 2);
        assert_eq!(selected.frames[0].start_ns, 220);
        assert_eq!(selected.metadata.track_prefix.as_deref(), Some("app-B"));
        assert!(!selected.metadata.ambiguous_stream);
        assert!(read_filtered(&path, "missing").is_err());
    }

    #[test]
    fn upstream_fixed64_flow_and_neutral_tracks() {
        // Independent of prost's encoder. Field 47 has wire type 1.
        parse_bytes(&[
            10, 18, 64, 1, 90, 14, 72, 1, 88, 1, 249, 2, 1, 0, 0, 0, 0, 0, 0, 0,
        ])
        .unwrap();
        let io = [
            10, 9, 226, 3, 6, 8, 1, 18, 2, 73, 79, 10, 14, 64, 2, 90, 10, 72, 1, 88, 1, 186, 1, 3,
            71, 101, 116, 10, 8, 64, 20, 90, 4, 72, 2, 88, 1,
        ];
        assert_eq!(
            parse_bytes(&io).unwrap().tracks[0].domain(),
            TrackDomain::Other
        );
    }

    #[test]
    fn parses_flows_debug_annotations_and_process_parent_grouping() {
        let trace = Trace {
            packet: vec![
                TracePacket {
                    trusted_packet_sequence_id: Some(1),
                    interned_data: Some(InternedData {
                        debug_annotation_names: vec![InternedName {
                            iid: Some(7),
                            name: Some("pipeline".to_owned()),
                        }],
                        debug_annotation_string_values: vec![InternedName {
                            iid: Some(9),
                            name: Some("DeferredGBufferPSO".to_owned()),
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // Slice-less ProcessDescriptor parent
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(100),
                        name: Some("EchoEngine".to_owned()),
                        process: Some(ProcessDescriptor {
                            pid: Some(4242),
                            process_name: Some("EchoEngine".to_owned()),
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // CPU thread child of Process 100
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(101),
                        parent_uuid: Some(100),
                        name: Some("Render Thread".to_owned()),
                        thread: Some(ThreadDescriptor {
                            pid: Some(4242),
                            tid: Some(1002),
                            thread_name: Some("Render Thread".to_owned()),
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // GPU Queue track
                TracePacket {
                    track_descriptor: Some(TrackDescriptor {
                        uuid: Some(200),
                        name: Some("Graphics Queue".to_owned()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                // CPU submit slice with flow_id=55 and inline + interned debug annotations
                TracePacket {
                    timestamp: Some(1_000),
                    trusted_packet_sequence_id: Some(1),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(101),
                        name: Some("SubmitGBuffer".to_owned()),
                        flow_ids: vec![55],
                        debug_annotations: vec![
                            DebugAnnotation {
                                name_iid: Some(7),
                                string_value_iid: Some(9),
                                ..Default::default()
                            },
                            DebugAnnotation {
                                name: Some("draw_calls".to_owned()),
                                uint_value: Some(128),
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(1, 1_500, TrackEventType::SliceEnd, Some(101), None),
                // GPU execute slice terminating flow_id=55
                TracePacket {
                    timestamp: Some(2_000),
                    trusted_packet_sequence_id: Some(1),
                    track_event: Some(TrackEvent {
                        event_type: Some(TrackEventType::SliceBegin as i32),
                        track_uuid: Some(200),
                        name: Some("GBuffer".to_owned()),
                        terminating_flow_ids: vec![55],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                event(1, 2_800, TrackEventType::SliceEnd, Some(200), None),
            ],
        };

        let session = parse_bytes(&trace.encode_to_vec()).unwrap();
        let proc_track = session
            .tracks
            .iter()
            .find(|t| matches!(t.kind, TrackKind::Process { pid: 4242 }))
            .expect("process track preserved");
        let cpu_track = session
            .tracks
            .iter()
            .find(|t| matches!(t.kind, TrackKind::Thread { tid: 1002 }))
            .expect("thread track exists");
        let gpu_track = session
            .tracks
            .iter()
            .find(|t| matches!(t.kind, TrackKind::GpuQueue { .. }))
            .expect("gpu track exists");
        assert_eq!(cpu_track.parent_id, Some(proc_track.id));

        let anns = cpu_track.annotations_for(0, 0);
        assert_eq!(anns.len(), 2);
        assert_eq!(session.strings.get(anns[0].key_id), Some("pipeline"));
        match anns[0].value {
            AnnotationValue::String(sid) => {
                assert_eq!(session.strings.get(sid), Some("DeferredGBufferPSO"));
            }
            _ => panic!("expected interned string annotation"),
        }
        assert_eq!(session.strings.get(anns[1].key_id), Some("draw_calls"));
        assert_eq!(anns[1].value, AnnotationValue::Uint(128));

        assert_eq!(session.flows.len(), 1);
        let flow = session.flows[0];
        assert_eq!(flow.flow_id, 55);
        assert_eq!(flow.kind, FlowKind::CpuToGpu);
        assert_eq!(flow.src_track_id, cpu_track.id);
        assert_eq!(flow.dst_track_id, gpu_track.id);
        assert_eq!(flow.src_ts_ns, 500);
        assert_eq!(flow.dst_ts_ns, 1_000);
    }
}
