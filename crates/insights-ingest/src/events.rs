//! Assemble already-timed events while preserving track identity and sparse data.
use anyhow::{Context, Result, ensure};
use insights_model::*;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
struct Lane {
    slices: Vec<RawSlice>,
    annotations: Vec<(usize, RawAnnotation)>,
    label: Option<String>,
}

struct SampleLaneBuf {
    kind: SampleKind,
    samples: Vec<RawSample>,
    annotations: Vec<(usize, RawAnnotation)>,
    label: Option<String>,
}

pub(crate) struct Events {
    pub session: TraceSession,
    lanes: BTreeMap<(TrackDomain, String), Lane>,
    sample_lanes: BTreeMap<(TrackDomain, SampleKind, String), SampleLaneBuf>,
    first: u64,
    counters: HashMap<(String, Option<String>), usize>,
    points: Vec<(String, u64, String, u8)>,
}

pub struct ZoneRecord<'a> {
    pub domain: TrackDomain,
    pub track: &'a str,
    pub name: &'a str,
    pub category: &'a str,
    pub start: u64,
    pub end: u64,
    pub key: Option<u64>,
    pub annotations: Vec<RawAnnotation>,
}

impl Events {
    pub fn new(source_format: SourceFormat) -> Self {
        Self {
            session: TraceSession {
                source_format,
                ..TraceSession::empty()
            },
            lanes: BTreeMap::new(),
            sample_lanes: BTreeMap::new(),
            first: u64::MAX,
            points: vec![],
            counters: HashMap::new(),
        }
    }

    pub fn apply_track_labels(
        &mut self,
        labels: &HashMap<String, String>,
        explicit_cpu: &HashSet<String>,
        is_gpu: fn(&str) -> bool,
    ) {
        for (track, label) in labels {
            if is_gpu(label)
                && !explicit_cpu.contains(track)
                && let Some(cpu_lane) = self.lanes.remove(&(TrackDomain::Cpu, track.clone()))
            {
                let gpu_lane = self
                    .lanes
                    .entry((TrackDomain::Gpu, track.clone()))
                    .or_default();
                let offset = gpu_lane.slices.len();
                gpu_lane.slices.extend(cpu_lane.slices);
                gpu_lane.annotations.extend(
                    cpu_lane
                        .annotations
                        .into_iter()
                        .map(|(idx, ann)| (idx + offset, ann)),
                );
            }
        }
        for ((_, track_id), lane) in &mut self.lanes {
            if let Some(label) = labels.get(track_id) {
                lane.label = Some(label.clone());
            }
        }
    }

    pub fn record(&mut self, start: u64, end: u64) {
        self.first = self.first.min(start);
        self.session.end_ns = self.session.end_ns.max(end);
    }

    pub fn counter(&mut self, name: &str, unit: Option<&str>, timestamp_ns: u64, value: f64) {
        if !value.is_finite() {
            return;
        }
        // A point at the end of the recording belongs in its half-open bounds.
        self.record(timestamp_ns, timestamp_ns.saturating_add(1));
        let i = *self
            .counters
            .entry((name.to_owned(), unit.map(String::from)))
            .or_insert_with(|| {
                self.session.counters.push(CounterTrack::new(
                    name.to_owned(),
                    unit.map(String::from),
                    vec![],
                ));
                self.session.counters.len() - 1
            });
        self.session.counters[i].push_raw(timestamp_ns, value);
    }

    pub fn checkpoint(&mut self, ts: u64, name: String) {
        self.record(ts, ts.saturating_add(1));
        self.session.checkpoints.push(Checkpoint {
            timestamp_ns: ts,
            name,
        });
    }

    pub fn frame(&mut self, id: u64, start: u64, end: u64) {
        self.record(start, end);
        self.session.frames.push(FrameRecord {
            frame_number: id,
            start_ns: start,
            end_ns: end,
        });
    }

    pub fn zone(&mut self, zone: ZoneRecord<'_>) {
        if zone.end <= zone.start {
            return;
        }
        self.record(zone.start, zone.end);
        self.push_slice(zone);
    }

    /// Keep an observation at the end of a half-open recording visible
    /// without charging a nanosecond of work to the point itself.
    pub fn point(&mut self, point: ZoneRecord<'_>) -> Result<()> {
        ensure!(point.start == point.end, "point event has a duration");
        ensure!(point.start < u64::MAX, "point timestamp overflow");
        self.record(point.start, point.start + 1);
        self.push_slice(point);
        Ok(())
    }

    /// Record a first-class sampled point observation backed by `session.stacks`.
    #[allow(clippy::too_many_arguments)]
    pub fn sample(
        &mut self,
        domain: TrackDomain,
        kind: SampleKind,
        track: &str,
        timestamp_ns: u64,
        stack_id: StackId,
        weight: u64,
        annotations: Vec<RawAnnotation>,
    ) -> Result<()> {
        ensure!(timestamp_ns < u64::MAX, "sample timestamp overflow");
        self.record(timestamp_ns, timestamp_ns + 1);
        let buf = self
            .sample_lanes
            .entry((domain, kind, track.to_owned()))
            .or_insert_with(|| SampleLaneBuf {
                kind,
                samples: Vec::new(),
                annotations: Vec::new(),
                label: None,
            });
        let i = buf.samples.len();
        buf.samples.push(RawSample {
            timestamp_ns,
            stack_id,
            weight,
        });
        buf.annotations
            .extend(annotations.into_iter().map(|ann| (i, ann)));
        Ok(())
    }

    fn push_slice(&mut self, zone: ZoneRecord<'_>) {
        let lane = self
            .lanes
            .entry((zone.domain, zone.track.to_owned()))
            .or_default();
        let i = lane.slices.len();
        lane.slices.push(RawSlice {
            start_ns: zone.start,
            dur_ns: zone.end - zone.start,
            depth: 0,
            name_id: self.session.strings.intern(zone.name),
            category_id: self.session.strings.intern(zone.category),
            correlation_key: zone.key,
        });
        lane.annotations
            .extend(zone.annotations.into_iter().map(|ann| (i, ann)));
    }

    pub fn attach_flows(&mut self, points: Vec<(String, u64, String, u8)>) {
        self.points = points;
    }

    pub fn has_timestamps(&self) -> bool {
        self.first != u64::MAX
    }

    pub fn finish(mut self) -> Result<TraceSession> {
        ensure!(self.has_timestamps(), "no supported timestamps in input");
        let s = &mut self.session;
        s.end_ns -= self.first;
        if let Some(origin) = &mut s.metadata.clock_origin_ns {
            *origin = origin
                .checked_add(self.first)
                .context("clock origin overflow")?;
        }
        for f in &mut s.frames {
            f.start_ns -= self.first;
            f.end_ns -= self.first;
        }
        s.frames.sort_by_key(|f| f.start_ns);
        let mut ids = std::collections::HashSet::new();
        ensure!(
            s.frames.iter().all(|f| ids.insert(f.frame_number)),
            "duplicate frame number"
        );
        for c in &mut s.counters {
            c.shift_timestamps_sub(self.first);
            c.normalize();
        }
        for p in &mut s.checkpoints {
            p.timestamp_ns -= self.first;
        }
        s.checkpoints.sort_by_key(|p| p.timestamp_ns);
        for p in &mut s.resources {
            p.timestamp_ns -= self.first;
        }
        s.resources.sort_by_key(|p| p.timestamp_ns);
        let mut track_ids = HashMap::new();
        for ((domain, id), mut lane) in self.lanes {
            if lane.slices.is_empty() {
                continue;
            }
            for slice in &mut lane.slices {
                slice.start_ns -= self.first;
            }
            let label = lane.label.unwrap_or_else(|| id.clone());
            let index = s.tracks.len() as TrackId;
            track_ids
                .entry(id.clone())
                .or_insert_with(Vec::new)
                .push(index);
            let kind = match domain {
                TrackDomain::Cpu => TrackKind::Thread {
                    tid: id
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .parse()
                        .unwrap_or(index as u64),
                },
                TrackDomain::Gpu => TrackKind::GpuQueue {
                    queue_name: label.clone(),
                },
                TrackDomain::Other => TrackKind::Generic,
            };
            let (track, _) = Track::from_raw_slices_detailed(
                index,
                s.strings.intern(label),
                kind,
                None,
                lane.slices,
                lane.annotations,
            );
            s.tracks.push(track);
        }
        for ((domain, _kind, id), mut buf) in self.sample_lanes {
            if buf.samples.is_empty() {
                continue;
            }
            for sample in &mut buf.samples {
                sample.timestamp_ns -= self.first;
            }
            let label = buf.label.unwrap_or_else(|| id.clone());
            let index = s.tracks.len() as TrackId;
            let kind = match domain {
                TrackDomain::Cpu => TrackKind::Thread {
                    tid: id
                        .rsplit('/')
                        .next()
                        .unwrap_or("")
                        .parse()
                        .unwrap_or(index as u64),
                },
                TrackDomain::Gpu => TrackKind::GpuQueue {
                    queue_name: label.clone(),
                },
                TrackDomain::Other => TrackKind::Generic,
            };
            let lane = SampleLane::from_raw(buf.samples, buf.annotations);
            s.tracks.push(Track::from_samples(
                index,
                s.strings.intern(label),
                kind,
                None,
                buf.kind,
                lane,
            ));
        }
        // A sampled method named Present or Frame is not a frame boundary.
        if s.frames.is_empty() && s.source_format != SourceFormat::Jfr {
            crate::perfetto::detect_frames(s);
        } else if !s.frames.is_empty() && s.metadata.frame_source.is_none() {
            s.metadata.frame_source = Some("explicit_frame_id".into());
        }
        // Only explicit source correlations can link CPU submissions to GPU work.
        let mut submits = HashMap::new();
        for t in s.tracks.iter().filter(|t| t.domain() == TrackDomain::Cpu) {
            for c in t.correlations() {
                if let Some(slice) = t.slice(c.depth, c.slice_index as usize) {
                    submits
                        .entry(c.key)
                        .and_modify(|v| *v = None)
                        .or_insert(Some((t.id, c, slice.end_ns())));
                }
            }
        }
        for t in s.tracks.iter().filter(|t| t.domain() == TrackDomain::Gpu) {
            for c in t.correlations() {
                if let Some(Some((src, a, ts))) = submits.get(&c.key)
                    && let Some(slice) = t.slice(c.depth, c.slice_index as usize)
                {
                    s.flows.push(FlowEdge {
                        flow_id: c.key,
                        kind: FlowKind::CpuToGpu,
                        src_track_id: *src,
                        src_depth: a.depth,
                        src_slice_index: a.slice_index,
                        src_ts_ns: *ts,
                        dst_track_id: t.id,
                        dst_depth: c.depth,
                        dst_slice_index: c.slice_index,
                        dst_ts_ns: slice.start_ns,
                    });
                }
            }
        }
        self.points.sort_by_key(|p| p.1);
        let mut last = HashMap::new();
        let mut next_id = s.flows.iter().map(|f| f.flow_id).max().unwrap_or_default();
        for (id, time, flow, phase) in self.points {
            // An ID may be reused after a finish or a new start.
            let previous = last.remove(&flow);
            let Some(t) = time.checked_sub(self.first) else {
                continue;
            };
            let Some(tracks) = track_ids.get(&id) else {
                continue;
            };
            let Some(point) = tracks.iter().find_map(|&n| {
                let track = &s.tracks[n as usize];
                track
                    .lanes()
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(depth, lane)| {
                        lane.find_slice_at(t, 1)
                            .map(|i| (n, depth as u16, i as u32, t, track.domain()))
                    })
            }) else {
                continue;
            };
            if phase == b's' {
                next_id = next_id.wrapping_add(1);
                last.insert(flow, (next_id, point));
            } else if let Some((fid, (src, depth, idx, ts, domain))) = previous {
                if phase == b't' {
                    last.insert(flow, (fid, point));
                }
                let kind = if domain == TrackDomain::Cpu && point.4 == TrackDomain::Gpu {
                    FlowKind::CpuToGpu
                } else {
                    FlowKind::CrossTrack
                };
                s.flows.push(FlowEdge {
                    flow_id: fid,
                    kind,
                    src_track_id: src,
                    src_depth: depth,
                    src_slice_index: idx,
                    src_ts_ns: ts,
                    dst_track_id: point.0,
                    dst_depth: point.1,
                    dst_slice_index: point.2,
                    dst_ts_ns: t,
                });
            }
        }
        s.flows.sort_by_key(|f| f.src_ts_ns);
        Ok(self.session)
    }
}

pub(crate) fn ns(value: f64, scale: f64) -> Result<u64> {
    let n = (value * scale).round();
    ensure!(
        n.is_finite() && n >= 0.0 && n < u64::MAX as f64,
        "invalid timestamp or duration {value}"
    );
    Ok(n as u64)
}
