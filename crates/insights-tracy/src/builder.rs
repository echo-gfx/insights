//! Accumulates Tracy callback events into an `insights_model::TraceSession`.
use std::collections::HashMap;

use insights_model::{
    AnnotationValue, CallStackTable, CounterTrack, DeviceInfo, FlowEdge, FlowKind, FrameRecord,
    RawAnnotation, RawSlice, SourceFormat, StringPool, TimedTrack, TraceSession, Track, TrackId,
    TrackKind, TrackPayload,
};

pub(crate) struct PendingCpuTrack {
    pub(crate) tid: u64,
    pub(crate) name: String,
    pub(crate) slices: Vec<RawSlice>,
    pub(crate) annotations: Vec<(usize, RawAnnotation)>,
}

pub(crate) struct PendingGpuFlow {
    pub(crate) gpu_slice_orig_idx: usize,
    pub(crate) cpu_tid: u64,
    pub(crate) cpu_start_ns: u64,
    pub(crate) gpu_start_ns: u64,
}

pub(crate) struct PendingGpuTrack {
    pub(crate) name: String,
    pub(crate) backend: String,
    pub(crate) slices: Vec<RawSlice>,
    pub(crate) annotations: Vec<(usize, RawAnnotation)>,
    pub(crate) pending_flows: Vec<PendingGpuFlow>,
}

pub(crate) struct Collector {
    pub(crate) strings: StringPool,
    source_locations: HashMap<i16, RawAnnotation>,
    pub(crate) capture_name: String,
    pub(crate) capture_program: String,
    pub(crate) host_info: String,
    pub(crate) pid: u64,
    pub(crate) capture_time: u64,
    pub(crate) gpu_backend: Option<String>,
    pub(crate) frames: Vec<FrameRecord>,
    pub(crate) cpu_tracks: Vec<PendingCpuTrack>,
    pub(crate) current_cpu: Option<PendingCpuTrack>,
    pub(crate) gpu_tracks: Vec<PendingGpuTrack>,
    pub(crate) current_gpu: Option<PendingGpuTrack>,
    pub(crate) counters: Vec<CounterTrack>,
    pub(crate) current_counter: Option<CounterTrack>,
    pub(crate) min_ts: u64,
    pub(crate) max_ts: u64,
    pub(crate) has_ts: bool,
}

impl Collector {
    pub(crate) fn new() -> Self {
        Self {
            strings: StringPool::default(),
            source_locations: HashMap::new(),
            capture_name: String::new(),
            capture_program: String::new(),
            host_info: String::new(),
            pid: 0,
            capture_time: 0,
            gpu_backend: None,
            frames: Vec::new(),
            cpu_tracks: Vec::new(),
            current_cpu: None,
            gpu_tracks: Vec::new(),
            current_gpu: None,
            counters: Vec::new(),
            current_counter: None,
            min_ts: u64::MAX,
            max_ts: 0,
            has_ts: false,
        }
    }

    pub(crate) fn open_annotation(&mut self) -> RawAnnotation {
        RawAnnotation {
            key_id: self.strings.intern("tracy.open"),
            value: AnnotationValue::Bool(true),
        }
    }

    // Source IDs belong to a single Worker snapshot. File and line repeat
    // across many zones, while text and overridden zone names may differ.
    pub(crate) fn source_annotation(
        &mut self,
        id: i16,
        file: &str,
        line: u32,
    ) -> Option<RawAnnotation> {
        if file.is_empty() {
            return None;
        }
        let entry = self.source_locations.entry(id).or_insert_with(|| {
            let key_id = self.strings.intern("source");
            let value = if line == 0 {
                self.strings.intern(file)
            } else {
                self.strings.intern(format!("{file}:{line}"))
            };
            RawAnnotation {
                key_id,
                value: AnnotationValue::String(value),
            }
        });
        Some(entry.clone())
    }

    pub(crate) fn note_range(&mut self, start_ns: u64, end_ns: u64) {
        self.has_ts = true;
        self.min_ts = self.min_ts.min(start_ns);
        self.max_ts = self.max_ts.max(end_ns);
    }

    pub(crate) fn into_session(mut self) -> TraceSession {
        let base_ts = if self.has_ts { self.min_ts } else { 0 };
        let mut tracks = Vec::new();
        let mut next_track_id: TrackId = 0;

        let process_parent_id = if self.pid != 0 {
            let label = if !self.capture_program.is_empty() {
                format!("{} (PID {})", self.capture_program, self.pid)
            } else {
                format!("Process {}", self.pid)
            };
            let name_id = self.strings.intern(label);
            let id = next_track_id;
            next_track_id += 1;
            tracks.push(Track {
                id,
                name_id,
                kind: TrackKind::Process {
                    pid: self.pid as u32,
                },
                parent_id: None,
                payload: TrackPayload::Timed(TimedTrack::default()),
            });
            Some(id)
        } else {
            None
        };

        let mut cpu_tid_to_track_idx: HashMap<u64, usize> = HashMap::new();
        for mut cpu in self.cpu_tracks {
            if cpu.slices.is_empty() {
                continue;
            }
            for slice in &mut cpu.slices {
                slice.start_ns = slice.start_ns.saturating_sub(base_ts);
            }
            let label = if cpu.name.trim().is_empty() || cpu.name.trim() == "???" {
                format!("Thread {}", cpu.tid)
            } else {
                cpu.name
            };
            let name_id = self.strings.intern(label);
            let id = next_track_id;
            next_track_id += 1;
            let (track, _) = Track::from_raw_slices_detailed(
                id,
                name_id,
                TrackKind::Thread { tid: cpu.tid },
                process_parent_id,
                cpu.slices,
                cpu.annotations,
            );
            cpu_tid_to_track_idx.insert(cpu.tid, tracks.len());
            tracks.push(track);
        }

        let mut flows = Vec::new();
        let mut next_flow_id = 1_u64;

        for mut gpu in self.gpu_tracks {
            if gpu.slices.is_empty() {
                continue;
            }
            for slice in &mut gpu.slices {
                slice.start_ns = slice.start_ns.saturating_sub(base_ts);
            }
            let queue_name = if !gpu.name.trim().is_empty() {
                gpu.name
            } else if !gpu.backend.is_empty() {
                format!("GPU ({})", gpu.backend)
            } else {
                "GPU Queue".to_owned()
            };
            let name_id = self.strings.intern(&queue_name);
            let gpu_track_id = next_track_id;
            next_track_id += 1;
            let (track, placements) = Track::from_raw_slices_detailed(
                gpu_track_id,
                name_id,
                TrackKind::GpuQueue { queue_name },
                process_parent_id,
                gpu.slices,
                gpu.annotations,
            );

            for pending in gpu.pending_flows {
                let Some(&Some((dst_depth, dst_slice_index))) =
                    placements.get(pending.gpu_slice_orig_idx)
                else {
                    continue;
                };
                let Some(&cpu_track_vec_idx) = cpu_tid_to_track_idx.get(&pending.cpu_tid) else {
                    continue;
                };
                let cpu_track = &tracks[cpu_track_vec_idx];
                let shifted_cpu_ts = pending.cpu_start_ns.saturating_sub(base_ts);
                let shifted_gpu_ts = pending.gpu_start_ns.saturating_sub(base_ts);
                if let Some((src_depth, src_slice_index)) =
                    find_deepest_enclosing_slice(cpu_track, shifted_cpu_ts)
                {
                    flows.push(FlowEdge {
                        flow_id: next_flow_id,
                        kind: FlowKind::CpuToGpu,
                        src_track_id: cpu_track.id,
                        src_depth,
                        src_slice_index,
                        src_ts_ns: shifted_cpu_ts,
                        dst_track_id: gpu_track_id,
                        dst_depth,
                        dst_slice_index,
                        dst_ts_ns: shifted_gpu_ts,
                    });
                    next_flow_id += 1;
                }
            }

            tracks.push(track);
        }

        for frame in &mut self.frames {
            frame.start_ns = frame.start_ns.saturating_sub(base_ts);
            frame.end_ns = frame.end_ns.saturating_sub(base_ts);
        }
        self.frames
            .sort_unstable_by_key(|frame| (frame.start_ns, frame.frame_number));

        for counter in &mut self.counters {
            counter.shift_timestamps_sub(base_ts);
            counter.normalize();
        }

        let device_name = if !self.capture_program.trim().is_empty() {
            Some(self.capture_program.trim().to_owned())
        } else if !self.capture_name.trim().is_empty() {
            Some(self.capture_name.trim().to_owned())
        } else {
            None
        };
        let vendor = self
            .host_info
            .lines()
            .next()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned);

        TraceSession {
            source_format: SourceFormat::Tracy,
            metadata: insights_model::CaptureMetadata {
                clock_id: (self.capture_time > 0).then(|| "unix_realtime".into()),
                clock_origin_ns: (self.capture_time > 0)
                    .then(|| self.capture_time.checked_mul(1_000_000_000))
                    .flatten()
                    .and_then(|origin| origin.checked_add(base_ts)),
                ..Default::default()
            },
            checkpoints: Vec::new(),
            resources: Vec::new(),
            warnings: Vec::new(),
            device: DeviceInfo {
                name: device_name,
                vendor,
                backend: self.gpu_backend,
            },
            start_ns: 0,
            end_ns: self.max_ts.saturating_sub(base_ts),
            strings: self.strings,
            stacks: CallStackTable::default(),
            frames: self.frames,
            tracks,
            counters: self.counters,
            flows,
        }
    }
}

fn find_deepest_enclosing_slice(track: &Track, timestamp_ns: u64) -> Option<(u16, u32)> {
    for (depth_idx, lane) in track.lanes().iter().enumerate().rev() {
        if let Some(slice_idx) = lane.find_slice_at(timestamp_ns, 0)
            && let (Ok(depth), Ok(index)) = (u16::try_from(depth_idx), u32::try_from(slice_idx))
        {
            return Some((depth, index));
        }
    }
    None
}
