use insights_model::{
    AnnotationValue, CounterSample, CounterTrack, DeviceInfo, FlowEdge, FlowKind, RawAnnotation,
    RawSlice, SourceFormat, StringId, StringInterner, TraceSession, Track, TrackDomain, TrackId,
    TrackKind,
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::perfetto_proto::{
    CounterUnit, DebugAnnotation, GpuCounterDescriptor, GpuCounterEvent, GpuRenderStageEvent,
    InternedData, TracePacket, TrackDescriptor, TrackEvent, TrackEventType,
};

use super::clock::{GlobalClockState, RawClockStamp};

const PARALLEL_TRACK_EVENTS: usize = 16_384;

/// Per-sequence incremental state (interning tables, packet defaults, clock reset epoch).
#[derive(Default)]
struct SequenceState {
    event_names: FxHashMap<u64, StringId>,
    categories: FxHashMap<u64, StringId>,
    debug_annotation_names: FxHashMap<u64, StringId>,
    debug_annotation_string_values: FxHashMap<u64, StringId>,
    gpu_names: FxHashMap<u64, StringId>,
    gpu_counter_names: FxHashMap<u64, FxHashMap<u32, (String, Option<String>)>>,
    default_track_uuid: Option<u64>,
    default_timestamp_clock_id: Option<u32>,
    reset_epoch: u32,
}

enum RawPendingSliceEvent {
    Begin {
        stamp: RawClockStamp,
        name_id: StringId,
        category_id: StringId,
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
    name_id: StringId,
    category_id: StringId,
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
        name_id: StringId,
        category_id: StringId,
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
    #[inline]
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

    #[inline]
    fn timestamp_ns(&self) -> u64 {
        match self {
            Self::Begin { timestamp_ns, .. } | Self::End { timestamp_ns, .. } => *timestamp_ns,
        }
    }
}

struct OpenSlice {
    start_ns: u64,
    depth: u16,
    name_id: StringId,
    category_id: StringId,
    annotations: Vec<RawAnnotation>,
    flow_ids: Vec<u64>,
    terminating_flow_ids: Vec<u64>,
}

struct TrackAccumulator {
    uuid: u64,
    parent_uuid: Option<u64>,
    name_id: StringId,
    kind: TrackKind,
    pending_events: Vec<RawPendingSliceEvent>,
    direct_slices: Vec<RawDirectSlice>,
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

pub(super) struct StreamingParser {
    strings: StringInterner,
    fallback_category_id: StringId,
    gpu_category_id: StringId,
    unnamed_slice_id: StringId,
    tracks: Vec<TrackAccumulator>,
    track_indexes: FxHashMap<u64, usize>,
    track_descriptors: FxHashMap<u64, TrackDescriptor>,
    counter_descriptors: FxHashMap<u64, (String, Option<String>)>,
    counter_tracks: Vec<RawCounterTrack>,
    counter_indexes: FxHashMap<String, usize>,
    clocks: GlobalClockState,
    sequences: FxHashMap<u32, SequenceState>,
    next_gpu_uuid: u64,
    // Interned hardware queue IDs have packet sequence scope. Different
    // apps can publish the same GPU and queue numbers in one system trace.
    // Include the resolved name so an incremental reset can reassign an IID
    // without splitting a queue that is re-declared with the same name.
    gpu_track_uuids: FxHashMap<(u32, i32, u64, StringId), u64>,
    event_order: u64,
}

impl StreamingParser {
    pub(super) fn new() -> Self {
        let mut strings = StringInterner::default();
        let fallback_category_id = strings.intern("track_event");
        let gpu_category_id = strings.intern("gpu.render_stage");
        let unnamed_slice_id = strings.intern("Unnamed slice");
        Self {
            strings,
            fallback_category_id,
            gpu_category_id,
            unnamed_slice_id,
            tracks: Vec::new(),
            track_indexes: FxHashMap::default(),
            track_descriptors: FxHashMap::default(),
            counter_descriptors: FxHashMap::default(),
            counter_tracks: Vec::new(),
            counter_indexes: FxHashMap::default(),
            clocks: GlobalClockState::default(),
            sequences: FxHashMap::default(),
            next_gpu_uuid: u64::MAX,
            gpu_track_uuids: FxHashMap::default(),
            event_order: 0,
        }
    }

    pub(super) fn ingest_packet(&mut self, packet: TracePacket) {
        if let Some(descriptor) = packet.track_descriptor {
            self.register_descriptor(descriptor);
        }

        let sequence_id = packet.trusted_packet_sequence_id.unwrap_or(0);
        let strings = &mut self.strings;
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
            update_interned_data(sequence, strings, interned_data);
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

    fn ensure_gpu_track(&mut self, uuid: u64, name_id: StringId) -> usize {
        if let Some(&index) = self.track_indexes.get(&uuid) {
            return index;
        }
        let queue_name = self.strings.get(name_id).unwrap_or("GPU Queue").to_owned();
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
                let sequence = self.sequences.get(&sequence_id);
                let name_id = if let Some(name) = event.name.as_deref() {
                    self.strings.intern(name)
                } else {
                    event
                        .name_iid
                        .and_then(|iid| sequence?.event_names.get(&iid).copied())
                        .unwrap_or(self.unnamed_slice_id)
                };
                let category_id = if let Some(cat) = event.categories.first().map(String::as_str) {
                    if cat == "track_event" {
                        self.fallback_category_id
                    } else {
                        self.strings.intern(cat)
                    }
                } else {
                    event
                        .category_iids
                        .first()
                        .and_then(|iid| sequence?.categories.get(iid).copied())
                        .unwrap_or(self.fallback_category_id)
                };
                let annotations = if event.debug_annotations.is_empty() {
                    Vec::new()
                } else {
                    extract_debug_annotations(sequence, &mut self.strings, &event.debug_annotations)
                };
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
                let value = event
                    .double_counter_value
                    .or_else(|| event.counter_value.map(|value| value as f64));
                if let Some(value) = value {
                    let (name, unit) = self
                        .counter_descriptors
                        .get(&uuid)
                        .cloned()
                        .unwrap_or_else(|| (format!("Counter {uuid}"), None));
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
        event: &GpuRenderStageEvent,
        stamp: RawClockStamp,
    ) {
        let queue_iid = event
            .hw_queue_iid
            .unwrap_or_else(|| event.hw_queue_id.map_or(0, |queue_id| queue_id as u64));
        let sequence = self.sequences.get(&sequence_id);
        let queue_name_id = sequence
            .and_then(|seq| seq.gpu_names.get(&queue_iid).copied())
            .unwrap_or_else(|| self.strings.intern(format!("GPU Queue {queue_iid}")));
        let key = (
            sequence_id,
            event.gpu_id.unwrap_or_default(),
            queue_iid,
            queue_name_id,
        );
        let gpu_uuid = *self.gpu_track_uuids.entry(key).or_insert_with(|| {
            self.next_gpu_uuid = self.next_gpu_uuid.saturating_sub(1);
            self.next_gpu_uuid
        });
        let name_id = if let Some(name) = event.name.as_deref() {
            self.strings.intern(name)
        } else if let Some(id) = event
            .name_iid
            .and_then(|iid| sequence?.event_names.get(&iid).copied())
            .or_else(|| {
                event
                    .stage_iid
                    .and_then(|iid| sequence?.gpu_names.get(&iid).copied())
            })
        {
            id
        } else {
            self.strings
                .intern(format!("GPU Stage {}", event.stage_id.unwrap_or_default()))
        };
        let duration_ns = event.duration.unwrap_or_default();
        let track_index = self.ensure_gpu_track(gpu_uuid, queue_name_id);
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

    pub(super) fn finish(self) -> TraceSession {
        let referenced_parents: FxHashSet<u64> = self
            .tracks
            .iter()
            .filter(|track| !track.pending_events.is_empty() || !track.direct_slices.is_empty())
            .filter_map(|track| track.parent_uuid)
            .collect();

        let active_tracks: Vec<TrackAccumulator> = self
            .tracks
            .into_iter()
            .filter(|track| {
                !track.pending_events.is_empty()
                    || !track.direct_slices.is_empty()
                    || (matches!(track.kind, TrackKind::Process { .. })
                        && referenced_parents.contains(&track.uuid))
            })
            .collect();

        let mut uuid_to_new_id: FxHashMap<u64, TrackId> =
            FxHashMap::with_capacity_and_hasher(active_tracks.len(), Default::default());
        for (index, track) in active_tracks.iter().enumerate() {
            uuid_to_new_id.insert(track.uuid, index as TrackId);
        }

        let (min_timestamp, max_timestamp, built_tracks, track_flows, counters) =
            if !self.clocks.has_incremental() {
                finish_absolute(
                    &self.clocks,
                    active_tracks,
                    self.counter_tracks,
                    &uuid_to_new_id,
                )
            } else {
                finish_incremental(
                    &self.clocks,
                    active_tracks,
                    self.counter_tracks,
                    &uuid_to_new_id,
                )
            };

        let mut flow_endpoints: FxHashMap<u64, Vec<FlowEndpoint>> = FxHashMap::default();
        for endpoints in track_flows {
            for ep in endpoints {
                flow_endpoints.entry(ep.flow_id).or_default().push(ep);
            }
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

fn finish_absolute(
    clocks: &GlobalClockState,
    active_tracks: Vec<TrackAccumulator>,
    counter_tracks: Vec<RawCounterTrack>,
    uuid_to_new_id: &FxHashMap<u64, TrackId>,
) -> (
    u64,
    u64,
    Vec<Track>,
    Vec<Vec<FlowEndpoint>>,
    Vec<CounterTrack>,
) {
    let mut min_timestamp = u64::MAX;
    let mut max_timestamp = 0_u64;
    let mut total_items = 0usize;

    for track in &active_tracks {
        total_items += track.pending_events.len() + track.direct_slices.len();
        for ev in &track.pending_events {
            let stamp = match ev {
                RawPendingSliceEvent::Begin { stamp, .. } | RawPendingSliceEvent::End { stamp } => {
                    *stamp
                }
            };
            let ts = clocks.convert_absolute(stamp);
            min_timestamp = min_timestamp.min(ts);
            max_timestamp = max_timestamp.max(ts);
        }
        for slice in &track.direct_slices {
            let ts = clocks.convert_absolute(slice.stamp);
            min_timestamp = min_timestamp.min(ts);
            max_timestamp = max_timestamp.max(ts.saturating_add(slice.dur_ns));
        }
    }
    for counter in &counter_tracks {
        for sample in &counter.samples {
            let ts = clocks.convert_absolute(sample.stamp);
            min_timestamp = min_timestamp.min(ts);
            max_timestamp = max_timestamp.max(ts);
        }
    }
    if min_timestamp == u64::MAX {
        min_timestamp = 0;
    }

    let build_one = |(index, acc): (usize, TrackAccumulator)| {
        let track_id = index as TrackId;
        let parent_id = acc
            .parent_uuid
            .and_then(|parent_uuid| uuid_to_new_id.get(&parent_uuid).copied());
        build_track(
            track_id,
            parent_id,
            acc,
            min_timestamp,
            |_, stamp| clocks.convert_absolute(stamp),
            |_, stamp| clocks.convert_absolute(stamp),
        )
    };

    let (built_tracks, track_flows): (Vec<Track>, Vec<Vec<FlowEndpoint>>) =
        if active_tracks.len() >= 2 && total_items >= PARALLEL_TRACK_EVENTS {
            active_tracks
                .into_par_iter()
                .enumerate()
                .map(build_one)
                .unzip()
        } else {
            active_tracks.into_iter().enumerate().map(build_one).unzip()
        };

    let counters = counter_tracks
        .into_iter()
        .map(|counter| {
            let mut samples: Vec<CounterSample> = counter
                .samples
                .into_iter()
                .map(|sample| CounterSample {
                    timestamp_ns: clocks
                        .convert_absolute(sample.stamp)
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

    (
        min_timestamp,
        max_timestamp,
        built_tracks,
        track_flows,
        counters,
    )
}

fn finish_incremental(
    clocks: &GlobalClockState,
    active_tracks: Vec<TrackAccumulator>,
    counter_tracks: Vec<RawCounterTrack>,
    uuid_to_new_id: &FxHashMap<u64, TrackId>,
) -> (
    u64,
    u64,
    Vec<Track>,
    Vec<Vec<FlowEndpoint>>,
    Vec<CounterTrack>,
) {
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

    let mut ordered_stamps: Vec<(u64, RawClockStamp, StampRef)> = Vec::new();
    for (track_idx, track) in active_tracks.iter().enumerate() {
        for (event_idx, ev) in track.pending_events.iter().enumerate() {
            let stamp = match ev {
                RawPendingSliceEvent::Begin { stamp, .. } | RawPendingSliceEvent::End { stamp } => {
                    *stamp
                }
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
    for (counter_idx, counter) in counter_tracks.iter().enumerate() {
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
    let mut resolved_counter: Vec<Vec<u64>> = counter_tracks
        .iter()
        .map(|c| vec![0_u64; c.samples.len()])
        .collect();

    let mut incremental_state: FxHashMap<(u32, u32, u32), u64> = FxHashMap::default();
    let mut min_timestamp = u64::MAX;
    let mut max_timestamp = 0_u64;

    for (_, stamp, target) in ordered_stamps {
        let ts = clocks.convert(stamp, &mut incremental_state);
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

    let (built_tracks, track_flows): (Vec<Track>, Vec<Vec<FlowEndpoint>>) = active_tracks
        .into_iter()
        .enumerate()
        .map(|(index, acc)| {
            let track_id = index as TrackId;
            let parent_id = acc
                .parent_uuid
                .and_then(|parent_uuid| uuid_to_new_id.get(&parent_uuid).copied());
            let direct_ts = &resolved_direct[index];
            let pending_ts = &resolved_pending[index];
            build_track(
                track_id,
                parent_id,
                acc,
                min_timestamp,
                |slice_idx, _| direct_ts[slice_idx],
                |event_idx, _| pending_ts[event_idx],
            )
        })
        .unzip();

    let counters = counter_tracks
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

    (
        min_timestamp,
        max_timestamp,
        built_tracks,
        track_flows,
        counters,
    )
}

fn build_track(
    track_id: TrackId,
    parent_id: Option<TrackId>,
    acc: TrackAccumulator,
    min_timestamp: u64,
    resolve_direct: impl Fn(usize, RawClockStamp) -> u64,
    resolve_pending: impl Fn(usize, RawClockStamp) -> u64,
) -> (Track, Vec<FlowEndpoint>) {
    let mut raw_slices: Vec<RawSlice> =
        Vec::with_capacity(acc.direct_slices.len() + acc.pending_events.len() / 2);
    let mut raw_annotations: Vec<(usize, RawAnnotation)> = Vec::new();
    let mut raw_flow_refs: Vec<(usize, u64, bool)> = Vec::new();
    let mut track_end_ns = 0_u64;

    for (slice_idx, direct) in acc.direct_slices.into_iter().enumerate() {
        let start_ns = resolve_direct(slice_idx, direct.stamp);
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

    if !acc.pending_events.is_empty() {
        let mut pending: Vec<PendingSliceEvent> = acc
            .pending_events
            .into_iter()
            .enumerate()
            .map(|(event_idx, ev)| match ev {
                RawPendingSliceEvent::Begin {
                    stamp,
                    name_id,
                    category_id,
                    annotations,
                    flow_ids,
                    terminating_flow_ids,
                } => PendingSliceEvent::Begin {
                    timestamp_ns: resolve_pending(event_idx, stamp),
                    order: stamp.order,
                    name_id,
                    category_id,
                    annotations,
                    flow_ids,
                    terminating_flow_ids,
                },
                RawPendingSliceEvent::End { stamp } => PendingSliceEvent::End {
                    timestamp_ns: resolve_pending(event_idx, stamp),
                    order: stamp.order,
                },
            })
            .collect();

        // Sort out-of-order packets by (timestamp_ns, End-before-Begin, packet order) before pairing.
        if !pending.is_sorted_by_key(PendingSliceEvent::sort_key) {
            pending.sort_unstable_by_key(PendingSliceEvent::sort_key);
        }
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
    }

    if min_timestamp > 0 {
        for slice in &mut raw_slices {
            slice.start_ns = slice.start_ns.saturating_sub(min_timestamp);
        }
    }

    if raw_annotations.is_empty() && raw_flow_refs.is_empty() {
        let track = Track::from_raw_slices(track_id, acc.name_id, acc.kind, parent_id, raw_slices);
        return (track, Vec::new());
    }

    let (track, placements) = Track::from_raw_slices_detailed(
        track_id,
        acc.name_id,
        acc.kind,
        parent_id,
        raw_slices,
        raw_annotations,
    );
    let domain = track.domain();
    let mut endpoints = Vec::with_capacity(raw_flow_refs.len());
    for (raw_idx, flow_id, is_terminating) in raw_flow_refs {
        if let Some(&(depth, slice_index)) = placements.get(raw_idx)
            && let Some(slice) = track.slice(depth, slice_index as usize)
        {
            endpoints.push(FlowEndpoint {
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
    (track, endpoints)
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
    indexes: &mut FxHashMap<String, usize>,
    name: String,
    unit: Option<String>,
    stamp: RawClockStamp,
    value: f64,
) {
    let index = if let Some(&idx) = indexes.get(&name) {
        idx
    } else {
        let idx = counters.len();
        indexes.insert(name.clone(), idx);
        counters.push(RawCounterTrack {
            name,
            unit,
            samples: Vec::new(),
        });
        idx
    };
    counters[index]
        .samples
        .push(RawCounterSample { stamp, value });
}

fn gpu_counter_specs(
    descriptor: Option<&GpuCounterDescriptor>,
) -> FxHashMap<u32, (String, Option<String>)> {
    descriptor
        .into_iter()
        .flat_map(|descriptor| &descriptor.specs)
        .filter_map(|spec| Some((spec.counter_id?, (spec.name.clone()?, None))))
        .collect()
}

fn extract_debug_annotations(
    sequence: Option<&SequenceState>,
    strings: &mut StringInterner,
    annotations: &[DebugAnnotation],
) -> Vec<RawAnnotation> {
    let mut out = Vec::with_capacity(annotations.len());
    for ann in annotations {
        let key_id = if let Some(name) = ann.name.as_deref() {
            strings.intern(name)
        } else if let Some(id) = ann
            .name_iid
            .and_then(|iid| sequence?.debug_annotation_names.get(&iid).copied())
        {
            id
        } else {
            continue;
        };
        let value = if let Some(v) = ann.bool_value {
            AnnotationValue::Bool(v)
        } else if let Some(v) = ann.int_value {
            AnnotationValue::Int(v)
        } else if let Some(v) = ann.uint_value {
            AnnotationValue::Uint(v)
        } else if let Some(v) = ann.double_value {
            AnnotationValue::Double(v)
        } else if let Some(v) = ann.pointer_value {
            AnnotationValue::Uint(v)
        } else if let Some(v) = ann.string_value.as_deref() {
            AnnotationValue::String(strings.intern(v))
        } else if let Some(id) = ann
            .string_value_iid
            .and_then(|iid| sequence?.debug_annotation_string_values.get(&iid).copied())
        {
            AnnotationValue::String(id)
        } else {
            continue;
        };
        out.push(RawAnnotation { key_id, value });
    }
    out
}

fn update_interned_data(
    sequence: &mut SequenceState,
    strings: &mut StringInterner,
    data: &InternedData,
) {
    for entry in &data.event_names {
        if let (Some(iid), Some(name)) = (entry.iid, entry.name.as_deref()) {
            sequence.event_names.insert(iid, strings.intern(name));
        }
    }
    for entry in &data.event_categories {
        if let (Some(iid), Some(name)) = (entry.iid, entry.name.as_deref()) {
            sequence.categories.insert(iid, strings.intern(name));
        }
    }
    for entry in &data.debug_annotation_names {
        if let (Some(iid), Some(name)) = (entry.iid, entry.name.as_deref()) {
            sequence
                .debug_annotation_names
                .insert(iid, strings.intern(name));
        }
    }
    for entry in &data.debug_annotation_string_values {
        if let (Some(iid), Some(name)) = (entry.iid, entry.name.as_deref()) {
            sequence
                .debug_annotation_string_values
                .insert(iid, strings.intern(name));
        }
    }
    for entry in &data.gpu_specifications {
        if let (Some(iid), Some(name)) = (entry.iid, entry.name.as_deref()) {
            sequence.gpu_names.insert(iid, strings.intern(name));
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
