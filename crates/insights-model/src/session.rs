//! Core format-independent trace session container and incremental live segment merging.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::{
    AnnotationValue, CallStackTable, CaptureMetadata, Checkpoint, CounterTrack, DepthLane,
    DeviceInfo, FlowEdge, FrameRecord, RawAnnotation, RawSample, RawSlice, ResourceEvent,
    SampleKind, SampleLane, SliceAnnotation, SliceCorrelation, SourceFormat, StackId, StringId,
    StringPool, Track, TrackId, TrackKind, TrackPayload,
};

/// Core format-independent trace session storing only factual trace data.
///
/// Derived aggregations such as call graphs, marker summaries, and regression diffs
/// are computed uniformly by `insights-query`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TraceSession {
    pub source_format: SourceFormat,
    #[serde(default)]
    pub metadata: CaptureMetadata,
    #[serde(default)]
    pub checkpoints: Vec<Checkpoint>,
    #[serde(default)]
    pub resources: Vec<ResourceEvent>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub device: DeviceInfo,
    pub start_ns: u64,
    pub end_ns: u64,
    pub strings: StringPool,
    #[serde(default)]
    pub stacks: CallStackTable,
    pub frames: Vec<FrameRecord>,
    pub tracks: Vec<Track>,
    pub counters: Vec<CounterTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flows: Vec<FlowEdge>,
}

/// A late event shifts slice indices. Only rebuild the affected tracks and
/// only once, before exposing the session or attaching a new flow to it.
#[derive(Default)]
struct AppendBatch {
    unordered: HashSet<TrackId>,
    next_flow_id: u64,
}

impl TraceSession {
    pub fn empty() -> Self {
        Self {
            source_format: SourceFormat::Synthetic,
            metadata: Default::default(),
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo::default(),
            start_ns: 0,
            end_ns: 0,
            strings: StringPool::default(),
            stacks: CallStackTable::default(),
            frames: Vec::new(),
            tracks: Vec::new(),
            counters: Vec::new(),
            flows: Vec::new(),
        }
    }

    pub fn rebuild_indexes(&mut self) {
        for track in &mut self.tracks {
            track.rebuild_indexes();
        }
        for counter in &mut self.counters {
            counter.normalize();
        }
    }

    /// Append one independently normalized live-capture segment at `offset_ns`.
    ///
    /// Segment-local string, stack, track, and flow identifiers are remapped once.
    /// Chronological timed lanes extend their LoD pyramids incrementally in O(delta)
    /// without double rebuilding.
    pub fn append_segment(&mut self, segment: &TraceSession, offset_ns: u64) {
        self.append_segments([(segment, offset_ns)]);
    }

    /// Merge a batch before restoring cross-depth order. Each lane already
    /// appends in slice-index order, but metadata from different depths can
    /// interleave at every segment boundary.
    pub fn append_segments<'a>(
        &mut self,
        segments: impl IntoIterator<Item = (&'a TraceSession, u64)>,
    ) {
        let mut batch = AppendBatch::default();
        for (segment, offset_ns) in segments {
            self.append_segment_data(segment, offset_ns, &mut batch);
        }
        for counter in &mut self.counters {
            counter.finish_batch();
        }
        if !self.frames.is_sorted_by_key(|f| (f.start_ns, f.end_ns)) {
            self.frames.sort_by_key(|f| (f.start_ns, f.end_ns));
        }
        for track in &mut self.tracks {
            if batch.unordered.contains(&track.id) {
                restore_track_order(track);
            } else if let TrackPayload::Timed(timed) = &mut track.payload
                && timed.lanes.len() > 1
            {
                timed.annotations.sort_by_key(|a| (a.depth, a.slice_index));
                if !timed
                    .correlations
                    .is_sorted_by_key(|c| (c.depth, c.slice_index))
                {
                    timed
                        .correlations
                        .sort_unstable_by_key(|c| (c.depth, c.slice_index));
                }
            }
        }
    }

    fn append_segment_data(
        &mut self,
        segment: &TraceSession,
        offset_ns: u64,
        batch: &mut AppendBatch,
    ) {
        let string_ids: Vec<StringId> = (0..segment.strings.len())
            .map(|id| {
                let text = segment.strings.get(id as StringId).unwrap_or_default();
                self.strings.intern(text)
            })
            .collect();
        let stack_ids: Vec<StackId> = self.stacks.remap_from(&segment.stacks, &string_ids);
        self.frames
            .extend(segment.frames.iter().map(|frame| FrameRecord {
                frame_number: frame.frame_number,
                start_ns: offset_ns.saturating_add(frame.start_ns),
                end_ns: offset_ns.saturating_add(frame.end_ns),
            }));

        let mut track_map = HashMap::<TrackId, TrackId>::with_capacity(segment.tracks.len());
        let mut slice_offsets = HashMap::<TrackId, Vec<usize>>::new();

        for source_track in &segment.tracks {
            let parent_id = source_track
                .parent_id
                .and_then(|parent| track_map.get(&parent).copied());
            let name_id = string_ids[source_track.name_id as usize];
            let source_sample_kind = source_track.sample_kind();

            let merged = self.tracks.iter_mut().find_map(|target| {
                if target.name_id != name_id
                    || target.parent_id != parent_id
                    || target.sample_kind() != source_sample_kind
                    || !same_track_kind(&target.kind, &source_track.kind)
                {
                    return None;
                }
                let has_new_flows = || {
                    segment.flows.iter().any(|f| {
                        f.src_track_id == source_track.id || f.dst_track_id == source_track.id
                    })
                };
                if !batch.unordered.is_empty()
                    && has_new_flows()
                    && batch.unordered.remove(&target.id)
                {
                    restore_track_order(target);
                }
                // Flow endpoints refer to slice indices. Never reorder a
                // track already referenced by an existing or incoming flow.
                let mut mark_unordered = || {
                    if has_new_flows()
                        || self
                            .flows
                            .iter()
                            .any(|f| f.src_track_id == target.id || f.dst_track_id == target.id)
                    {
                        return None;
                    }
                    batch.unordered.insert(target.id);
                    Some(())
                };
                match (&mut target.payload, &source_track.payload) {
                    (TrackPayload::Timed(dst), TrackPayload::Timed(src)) => {
                        if !can_append_lanes(dst, src, offset_ns) {
                            mark_unordered()?;
                        }
                        let offsets = append_timed_track(dst, src, &string_ids, offset_ns);
                        Some((target.id, offsets))
                    }
                    (
                        TrackPayload::Samples { lane: dst, .. },
                        TrackPayload::Samples { lane: src, .. },
                    ) => {
                        let offset = dst.len();
                        let out_of_order = dst
                            .last_timestamp_ns()
                            .zip(src.timestamps().first().copied())
                            .is_some_and(|(last, first)| offset_ns.saturating_add(first) < last);
                        if out_of_order {
                            mark_unordered()?;
                        }
                        dst.extend_shifted(src, &string_ids, &stack_ids, offset_ns);
                        Some((target.id, vec![offset]))
                    }
                    _ => None,
                }
            });

            let (target_id, offsets) = if let Some(merged) = merged {
                merged
            } else {
                let target_id = self.tracks.len() as TrackId;
                let mut track = source_track.clone();
                track.id = target_id;
                track.name_id = name_id;
                track.parent_id = parent_id;
                let lane_count = match &mut track.payload {
                    TrackPayload::Timed(timed) => {
                        for lane in &mut timed.lanes {
                            lane.remap_shifted(&string_ids, offset_ns);
                        }
                        for annotation in &mut timed.annotations {
                            annotation.key_id = string_ids[annotation.key_id as usize];
                            if let AnnotationValue::String(value) = &mut annotation.value {
                                *value = string_ids[*value as usize];
                            }
                        }
                        timed.lanes.len()
                    }
                    TrackPayload::Samples { lane, .. } => {
                        lane.remap_shifted(&string_ids, &stack_ids, offset_ns);
                        usize::from(!lane.is_empty())
                    }
                };
                self.tracks.push(track);
                (target_id, vec![0; lane_count])
            };
            track_map.insert(source_track.id, target_id);
            if !segment.flows.is_empty() {
                slice_offsets.insert(source_track.id, offsets);
            }
        }

        for source in &segment.counters {
            let index = self
                .counters
                .iter()
                .position(|counter| counter.name == source.name && counter.unit == source.unit)
                .unwrap_or_else(|| {
                    self.counters.push(CounterTrack::new(
                        source.name.clone(),
                        source.unit.clone(),
                        Vec::new(),
                    ));
                    self.counters.len() - 1
                });
            self.counters[index].append_batch(source, offset_ns);
        }

        self.checkpoints
            .extend(segment.checkpoints.iter().map(|checkpoint| Checkpoint {
                timestamp_ns: offset_ns.saturating_add(checkpoint.timestamp_ns),
                name: checkpoint.name.clone(),
            }));
        self.resources
            .extend(segment.resources.iter().map(|event| ResourceEvent {
                timestamp_ns: offset_ns.saturating_add(event.timestamp_ns),
                resource_id: event.resource_id,
                bytes: event.bytes,
                created: event.created,
            }));
        if !segment.flows.is_empty() && batch.next_flow_id == 0 {
            batch.next_flow_id = self
                .flows
                .iter()
                .map(|f| f.flow_id)
                .max()
                .map_or(0, |id| id.saturating_add(1));
        }
        let flow_offset = batch.next_flow_id;
        self.flows.extend(segment.flows.iter().map(|flow| {
            let flow_id = flow_offset.saturating_add(flow.flow_id);
            batch.next_flow_id = batch.next_flow_id.max(flow_id.saturating_add(1));
            FlowEdge {
                flow_id,
                kind: flow.kind,
                src_track_id: track_map
                    .get(&flow.src_track_id)
                    .copied()
                    .unwrap_or_default(),
                src_depth: flow.src_depth,
                src_slice_index: flow.src_slice_index.saturating_add(
                    slice_offsets
                        .get(&flow.src_track_id)
                        .and_then(|offsets| offsets.get(flow.src_depth as usize))
                        .copied()
                        .unwrap_or_default() as u32,
                ),
                src_ts_ns: offset_ns.saturating_add(flow.src_ts_ns),
                dst_track_id: track_map
                    .get(&flow.dst_track_id)
                    .copied()
                    .unwrap_or_default(),
                dst_depth: flow.dst_depth,
                dst_slice_index: flow.dst_slice_index.saturating_add(
                    slice_offsets
                        .get(&flow.dst_track_id)
                        .and_then(|offsets| offsets.get(flow.dst_depth as usize))
                        .copied()
                        .unwrap_or_default() as u32,
                ),
                dst_ts_ns: offset_ns.saturating_add(flow.dst_ts_ns),
            }
        }));
        for warning in &segment.warnings {
            if !self.warnings.contains(warning) {
                self.warnings.push(warning.clone());
            }
        }
        self.end_ns = self.end_ns.max(offset_ns.saturating_add(segment.end_ns));
    }

    /// O(tracks + counters) retained-data estimate for enforcing the live window budget.
    pub fn estimated_memory_bytes(&self) -> usize {
        let tracks = self
            .tracks
            .iter()
            .map(Track::estimated_bytes)
            .sum::<usize>();
        let counters = self
            .counters
            .iter()
            .map(CounterTrack::estimated_bytes)
            .sum::<usize>();
        self.strings
            .estimated_bytes()
            .saturating_add(self.stacks.estimated_bytes())
            .saturating_add(tracks)
            .saturating_add(counters)
            .saturating_add(
                self.frames
                    .len()
                    .saturating_mul(std::mem::size_of::<FrameRecord>()),
            )
            .saturating_add(
                self.flows
                    .len()
                    .saturating_mul(std::mem::size_of::<FlowEdge>()),
            )
    }

    pub fn total_slice_count(&self) -> usize {
        self.tracks.iter().map(Track::slice_count).sum()
    }

    /// Walk a marker path leaf first, without allocating for each candidate.
    pub fn marker_names<'a>(
        &'a self,
        track: &'a Track,
        depth: usize,
        index: usize,
    ) -> impl Iterator<Item = &'a str> {
        let sample = track.is_sample();
        std::iter::successors(Some((depth, index)), move |&(d, i)| {
            if sample {
                return None;
            }
            Some((d.checked_sub(1)?, track.parent_index(d, i)?))
        })
        .map_while(|(d, i)| {
            let timed = track.as_timed()?;
            let lane = timed.lanes.get(d)?;
            if i >= lane.len() {
                return None;
            }
            self.strings.get(lane.name_id(i))
        })
    }

    pub fn marker_path(&self, track: &Track, depth: usize, index: usize) -> Vec<String> {
        let mut path: Vec<_> = self
            .marker_names(track, depth, index)
            .map(str::to_owned)
            .collect();
        path.reverse();
        path
    }

    #[inline]
    pub fn is_sample_track(&self, track: &Track) -> bool {
        track.is_sample()
    }

    #[inline]
    pub fn sample_kind(&self, track: &Track) -> Option<SampleKind> {
        track.sample_kind()
    }

    #[inline]
    pub fn has_sample_tracks(&self) -> bool {
        self.tracks.iter().any(Track::is_sample)
    }

    /// Convenience helper returning `(SampleKind, &SampleLane)` for sample tracks.
    pub fn sample_lane<'a>(&self, track: &'a Track) -> Option<(SampleKind, &'a SampleLane)> {
        track.as_samples()
    }
}

fn same_track_kind(first: &TrackKind, second: &TrackKind) -> bool {
    match (first, second) {
        (TrackKind::Process { pid: a }, TrackKind::Process { pid: b }) => a == b,
        (TrackKind::Thread { tid: a }, TrackKind::Thread { tid: b }) => a == b,
        (TrackKind::GpuQueue { queue_name: a }, TrackKind::GpuQueue { queue_name: b }) => a == b,
        (TrackKind::Generic, TrackKind::Generic) => true,
        _ => false,
    }
}

fn can_append_lanes(
    target: &crate::TimedTrack,
    source: &crate::TimedTrack,
    offset_ns: u64,
) -> bool {
    target.lanes.iter().zip(&source.lanes).all(|(dst, src)| {
        dst.parent_indices.is_empty() == src.parent_indices.is_empty()
            && (src.parent_indices.is_empty() || src.parent_indices.len() == src.len())
            && dst
                .last_end_ns()
                .zip(src.starts().first())
                .is_none_or(|(last, &first)| last <= offset_ns.saturating_add(first))
    })
}

/// Append columns and remap metadata. For late batches, the caller restores
/// chronological order before any time-based lookup can observe these lanes.
fn append_timed_track(
    target: &mut crate::TimedTrack,
    source: &crate::TimedTrack,
    string_ids: &[StringId],
    offset_ns: u64,
) -> Vec<usize> {
    let offsets: Vec<_> = source
        .lanes
        .iter()
        .enumerate()
        .map(|(depth, _)| target.lanes.get(depth).map_or(0, DepthLane::len))
        .collect();

    if source.lanes.len() > target.lanes.len() {
        target
            .lanes
            .resize_with(source.lanes.len(), DepthLane::default);
    }
    for (depth, source_lane) in source.lanes.iter().enumerate() {
        let parent_offset = depth
            .checked_sub(1)
            .and_then(|parent| offsets.get(parent).copied())
            .unwrap_or_default();
        target.lanes[depth].extend_shifted(source_lane, string_ids, offset_ns, parent_offset);
    }

    for annotation in &source.annotations {
        let mut value = annotation.value.clone();
        if let AnnotationValue::String(id) = &mut value {
            *id = string_ids[*id as usize];
        }
        target.annotations.push(SliceAnnotation {
            depth: annotation.depth,
            slice_index: annotation.slice_index.saturating_add(
                offsets
                    .get(annotation.depth as usize)
                    .copied()
                    .unwrap_or_default() as u32,
            ),
            key_id: string_ids[annotation.key_id as usize],
            value,
        });
    }
    for correlation in &source.correlations {
        target.correlations.push(SliceCorrelation {
            depth: correlation.depth,
            slice_index: correlation.slice_index.saturating_add(
                offsets
                    .get(correlation.depth as usize)
                    .copied()
                    .unwrap_or_default() as u32,
            ),
            key: correlation.key,
        });
    }
    offsets
}

fn restore_track_order(track: &mut Track) {
    match &mut track.payload {
        TrackPayload::Samples { lane, .. } => {
            let samples = (0..lane.len())
                .map(|i| RawSample {
                    timestamp_ns: lane.timestamp_ns(i),
                    stack_id: lane.stack_id(i),
                    weight: lane.weight(i),
                })
                .collect();
            let annotations = lane
                .annotations
                .drain(..)
                .map(|a| {
                    (
                        a.slice_index as usize,
                        RawAnnotation {
                            key_id: a.key_id,
                            value: a.value,
                        },
                    )
                })
                .collect();
            *lane = SampleLane::from_raw(samples, annotations);
        }
        TrackPayload::Timed(timed) => {
            let mut slices = Vec::with_capacity(timed.lanes.iter().map(DepthLane::len).sum());
            let mut bases = Vec::with_capacity(timed.lanes.len());
            for (depth, lane) in timed.lanes.drain(..).enumerate() {
                bases.push(slices.len());
                slices.extend(lane.iter().map(|slice| RawSlice {
                    start_ns: slice.start_ns,
                    dur_ns: slice.dur_ns,
                    depth: depth as u16,
                    name_id: slice.name_id,
                    category_id: slice.category_id,
                    correlation_key: None,
                }));
            }
            for c in timed.correlations.drain(..) {
                if let Some(&base) = bases.get(c.depth as usize)
                    && let Some(slice) = slices.get_mut(base + c.slice_index as usize)
                {
                    slice.correlation_key = Some(c.key);
                }
            }
            let annotations = timed
                .annotations
                .drain(..)
                .filter_map(|a| {
                    let base = bases.get(a.depth as usize)?;
                    Some((
                        base + a.slice_index as usize,
                        RawAnnotation {
                            key_id: a.key_id,
                            value: a.value,
                        },
                    ))
                })
                .collect();
            *track = Track::from_raw_slices_detailed(
                track.id,
                track.name_id,
                track.kind.clone(),
                track.parent_id,
                slices,
                annotations,
            )
            .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CounterSample, FlowKind};

    fn segment(tag: u64) -> TraceSession {
        let mut session = TraceSession::empty();
        let name = session.strings.intern(format!("frame-{tag}"));
        let thread = session.strings.intern("Main");
        let key = session.strings.intern("tag");
        let annotation = RawAnnotation {
            key_id: key,
            value: AnnotationValue::String(name),
        };
        let slices = (0..2)
            .map(|depth| RawSlice {
                name_id: name,
                category_id: key,
                depth,
                start_ns: u64::from(depth),
                dur_ns: 8 - 2 * u64::from(depth),
                correlation_key: Some(10 * tag + u64::from(depth)),
            })
            .collect();
        session.tracks.push(
            Track::from_raw_slices_detailed(
                3,
                thread,
                TrackKind::Thread { tid: 1 },
                None,
                slices,
                vec![(0, annotation.clone()), (1, annotation.clone())],
            )
            .0,
        );
        let stack_id = session.stacks.intern_stack([thread, name]).unwrap();
        let lane = SampleLane::from_raw(
            vec![RawSample {
                timestamp_ns: 1,
                stack_id,
                weight: tag,
            }],
            vec![(0, annotation)],
        );
        session.tracks.push(Track::from_samples(
            5,
            thread,
            TrackKind::Thread { tid: 1 },
            None,
            SampleKind::Cpu,
            lane,
        ));
        session.frames.push(FrameRecord {
            frame_number: tag,
            start_ns: 0,
            end_ns: 8,
        });
        session.counters.push(CounterTrack::new(
            "load".into(),
            None,
            vec![CounterSample {
                timestamp_ns: 1,
                value: tag as f64,
            }],
        ));
        session.end_ns = 8;
        session
    }

    #[test]
    fn batch_remaps_nested_annotations_correlations_and_stacks_after_late_arrival() {
        let segments = [segment(1), segment(2), segment(3), segment(4)];
        for order in [[0, 1, 2, 3], [1, 2, 0, 3]] {
            let mut combined = TraceSession::empty();
            combined.append_segments(order.map(|i| (&segments[i], i as u64 * 10)));
            assert_eq!(combined.end_ns, 38);
            assert_eq!(combined.tracks.len(), 2);
            let timed = &combined.tracks[0];
            let (_, samples) = combined.tracks[1].as_samples().unwrap();
            assert_eq!(samples.timestamps(), &[1, 11, 21, 31]);
            assert_eq!(samples.weights(), &[1, 2, 3, 4]);
            assert_eq!(combined.counters[0].values(), &[1., 2., 3., 4.]);
            assert_eq!(combined.counters[0].value_range(), Some((1., 4.)));
            for (i, frame) in combined.frames.iter().enumerate() {
                let tag = i as u64 + 1;
                assert_eq!(frame.frame_number, tag);
                let leaf = combined.stacks.frame_name(samples.stack_id(i)).unwrap();
                assert_eq!(combined.strings.get(leaf).unwrap(), format!("frame-{tag}"));
                for depth in [0, 1] {
                    assert_eq!(
                        timed.correlation_key(depth, i),
                        Some(tag * 10 + u64::from(depth))
                    );
                    assert_eq!(timed.slice(depth, i).unwrap().name_id, leaf);
                    let annotations = timed.annotations_for(depth, i);
                    assert_eq!(annotations.len(), 1);
                    assert_eq!(annotations[0].value, AnnotationValue::String(leaf));
                    assert_eq!(samples.annotations_for(i)[0].value, annotations[0].value);
                    assert_eq!(combined.strings.get(annotations[0].key_id), Some("tag"));
                }
            }
            for lane in timed.lanes() {
                let mut rebuilt = lane.clone();
                rebuilt.rebuild_lod();
                assert_eq!(lane.lod_block(2, 0), rebuilt.lod_block(2, 0));
            }
        }
    }

    #[test]
    fn equal_time_samples_and_counters_preserve_input_order() {
        let mut combined = TraceSession::empty();
        combined.append_segments([(&segment(1), 10), (&segment(2), 10), (&segment(3), 0)]);
        let (_, samples) = combined.tracks[1].as_samples().unwrap();
        assert_eq!(samples.weights(), &[3, 1, 2]);
        assert_eq!(combined.counters[0].values(), &[3., 1., 2.]);
        for i in 0..3 {
            let leaf = combined.stacks.frame_name(samples.stack_id(i)).unwrap();
            assert_eq!(
                samples.annotations_for(i)[0].value,
                AnnotationValue::String(leaf)
            );
        }
    }

    #[test]
    fn flows_attach_to_the_correct_indices_after_late_segments() {
        let mut linked = segment(3);
        linked.flows.push(FlowEdge {
            flow_id: 0,
            kind: FlowKind::CrossTrack,
            src_track_id: 3,
            src_depth: 0,
            src_slice_index: 0,
            src_ts_ns: 0,
            dst_track_id: 3,
            dst_depth: 1,
            dst_slice_index: 0,
            dst_ts_ns: 1,
        });
        let mut combined = TraceSession::empty();
        combined.append_segments([
            (&segment(2), 10),
            (&segment(1), 0),
            (&linked, 20),
            (&linked, 30),
            (&segment(4), 5),
        ]);
        assert_eq!(combined.flows.len(), 2);
        for (i, flow) in combined.flows.iter().enumerate() {
            assert_eq!(flow.flow_id, i as u64);
            let track = &combined.tracks[flow.dst_track_id as usize];
            assert_eq!(
                track
                    .slice(flow.dst_depth, flow.dst_slice_index as usize)
                    .unwrap()
                    .start_ns,
                flow.dst_ts_ns
            );
            assert_eq!(
                track
                    .slice(flow.src_depth, flow.src_slice_index as usize)
                    .unwrap()
                    .start_ns,
                flow.src_ts_ns
            );
        }
    }
}
