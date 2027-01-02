//! Evidence links never modify trace timing or infer a flow between different runs.
use crate::manifest::Binding;
use insights_model::{AnnotationValue, TraceSession, Track, TrackDomain};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    Manual,
    Exact,
    Clock,
    Normalized,
    Logical,
    Ambiguous,
    Unresolved,
}

#[derive(Clone, Debug, Serialize)]
pub struct Candidate {
    pub frame_id: Option<u64>,
    pub start_ns: u64,
    pub track_id: Option<u32>,
    pub depth: Option<u16>,
    pub index: Option<usize>,
    pub queue: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Resolution {
    pub kind: MatchKind,
    pub candidates: Vec<Candidate>,
    pub total: usize,
    pub reason: &'static str,
}
impl Resolution {
    pub(crate) fn binding_target(&self, binding: &Binding) -> anyhow::Result<&Candidate> {
        anyhow::ensure!(self.total == 1, "binding must be unique: {}", self.reason);
        if binding.event_id.is_some() {
            match self.kind {
                MatchKind::Logical => anyhow::bail!("cannot bind an event ID across recordings"),
                MatchKind::Normalized => anyhow::bail!("an event ID requires an exact marker path"),
                _ => {}
            }
        }
        Ok(&self.candidates[0])
    }

    fn empty(reason: &'static str) -> Self {
        Self {
            kind: MatchKind::Unresolved,
            candidates: vec![],
            total: 0,
            reason,
        }
    }
}
fn normalized(path: &[String]) -> Vec<&str> {
    path.iter()
        .map(|v| v.trim())
        .skip_while(|name| {
            let token = name.split([' ', '[', '#', '(']).next().unwrap_or("");
            [
                "vkQueueSubmit",
                "vkQueueSubmit2",
                "CommandBuffer",
                "RenderPass",
                "ExecuteCommandLists",
            ]
            .contains(&token)
        })
        .collect()
}
/// Selection in the primary trace. An external event ID belongs to one asset,
/// never to a whole trace, a marker name, or the other side of a comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DebugContext {
    pub location: Binding,
    pub interval: Option<(u64, u64)>,
    slice: Option<(u32, u16, usize)>,
    sample: bool,
}

fn attribute(s: &TraceSession, t: &Track, depth: u16, index: usize, key: &str) -> Option<u64> {
    t.annotations_for(depth, index).iter().find_map(|a| {
        if s.strings.get(a.key_id) == Some(key)
            && let AnnotationValue::Uint(v) = a.value
        {
            Some(v)
        } else {
            None
        }
    })
}

fn frame_at(s: &TraceSession, time: u64) -> Option<&insights_model::FrameRecord> {
    s.frames
        .get(s.frames.partition_point(|f| f.end_ns <= time))
        .filter(|f| f.start_ns <= time)
}

// Legacy traces need an explicit user association when neither side has a run ID.
// Once the trace has an ID, an old unscoped association cannot establish identity.
fn same_recording(binding: &Binding, run: Option<&str>) -> bool {
    binding.run_id.as_deref() == run && (binding.manual || run.is_some())
}

impl DebugContext {
    pub fn new(
        s: &TraceSession,
        hit: Option<(u32, u16, usize)>,
        range: Option<(u64, u64)>,
    ) -> Self {
        let mut location = Binding {
            run_id: s.metadata.run_id.clone(),
            ..Default::default()
        };
        if let Some((id, depth, i)) = hit
            && let Some(t) = s.tracks.iter().find(|t| t.id == id)
        {
            if let Some((_kind, sample_lane)) = t.as_samples()
                && depth == 0
                && i < sample_lane.len()
            {
                let start_ns = sample_lane.timestamp_ns(i);
                location.frame_id = attribute(s, t, depth, i, "frame_id")
                    .or_else(|| frame_at(s, start_ns).map(|f| f.frame_number));
                location.pass_id = attribute(s, t, depth, i, "pass_id");
                location.domain = Some(t.domain());
                location.queue = s.strings.get(t.name_id).map(str::to_owned);
                let mut frame_ids = Vec::new();
                s.stacks
                    .root_to_leaf(sample_lane.stack_id(i), &mut frame_ids);
                location.marker_path = frame_ids
                    .into_iter()
                    .filter_map(|sid| s.strings.get(sid).map(str::to_owned))
                    .collect();
                return Self {
                    location,
                    interval: Some((start_ns, start_ns)),
                    slice: hit,
                    sample: true,
                };
            }
            if let Some(v) = t.slice(depth, i) {
                location.frame_id = attribute(s, t, depth, i, "frame_id")
                    .or_else(|| frame_at(s, v.start_ns).map(|f| f.frame_number));
                location.pass_id = attribute(s, t, depth, i, "pass_id");
                location.domain = Some(t.domain());
                location.queue = s.strings.get(t.name_id).map(str::to_owned);
                location.marker_path = s.marker_path(t, depth as usize, i);
                return Self {
                    location,
                    interval: Some((v.start_ns, v.end_ns())),
                    slice: hit,
                    sample: false,
                };
            }
        }
        if let Some((start, end)) = range
            && let Some(f) = frame_at(s, start)
            && end > start
            && end <= f.end_ns
        {
            location.frame_id = Some(f.frame_number);
        }
        Self {
            location,
            interval: range,
            slice: None,
            sample: false,
        }
    }

    pub fn slice_uint(&self, s: &TraceSession, key: &str) -> Option<u64> {
        let (id, depth, i) = self.slice?;
        let t = s.tracks.iter().find(|t| t.id == id)?;
        attribute(s, t, depth, i, key)
    }

    pub fn relevant(&self, r: &Resolution) -> bool {
        if r.total != 1 {
            return false;
        }
        let Some(hit) = r.candidates.first() else {
            return false;
        };
        match (self.slice, hit.track_id) {
            (Some((t, d, i)), Some(id)) => t == id && hit.depth == Some(d) && hit.index == Some(i),
            _ => self.location.frame_id.is_some() && self.location.frame_id == hit.frame_id,
        }
    }

    pub fn event(&self, b: &Binding, r: &Resolution) -> Option<u32> {
        if !same_recording(b, self.location.run_id.as_deref())
            || !self.relevant(r)
            || self.slice.is_some() != r.candidates.first()?.track_id.is_some()
            || !matches!(
                r.kind,
                MatchKind::Manual | MatchKind::Exact | MatchKind::Clock
            )
            || (b.manual && !b.marker_path.is_empty() && b.marker_path != self.location.marker_path)
        {
            return None;
        }
        u32::try_from(b.event_id?).ok().filter(|id| *id != 0)
    }

    /// Cheap check for showing the binding editor, before counting occurrences.
    pub fn can_bind(&self) -> bool {
        !self.sample && (self.location.frame_id.is_some() || !self.location.marker_path.is_empty())
    }

    /// Determine an occurrence against all matches. The first 20 displayed
    /// candidates are not a complete index of a busy frame.
    pub fn manual_binding(&self, s: &TraceSession) -> Option<Binding> {
        if !self.can_bind() {
            return None;
        }
        let mut b = self.location.clone();
        b.manual = true;
        if let Some((id, d, i)) = self.slice {
            // Count preceding exact matches in the same order used by resolve().
            // No candidate vector or sort is needed when copying a selection.
            let time = self.interval?.0;
            let mut occurrence = 0;
            let mut found = false;
            visit_markers(s, &b, b.domain, time, |track, depth, index, _| {
                let start = track.lanes()[depth].start_ns(index);
                if (track.id, depth, index) == (id, d as usize, i) {
                    found = true;
                } else if (start, track.id, depth, index) < (time, id, d as usize, i)
                    && s.marker_names(track, depth, index).eq(b
                        .marker_path
                        .iter()
                        .rev()
                        .map(String::as_str))
                {
                    occurrence += 1;
                }
            });
            if !found {
                return None;
            }
            b.occurrence = Some(occurrence);
        }
        Some(b)
    }

    pub fn describe(&self, s: &TraceSession) -> String {
        let mut parts = vec![];
        let b = &self.location;
        if let Some(app) = &s.metadata.application {
            parts.push(app.clone());
        }
        if let Some(run) = &b.run_id {
            parts.push(format!("Run {run}"));
        }
        if let Some(id) = b.frame_id {
            parts.push(format!("Frame #{id}"));
        }
        if let Some(domain) = b.domain {
            parts.push(domain.label().into());
        }
        if let Some(q) = &b.queue {
            parts.push(q.clone());
        }
        if !b.marker_path.is_empty() {
            parts.push(b.marker_path.join(" / "));
        }
        if let Some(id) = b.pass_id {
            parts.push(format!("Pass ID {id}"));
        }
        if self.slice.is_some()
            && let Some(n) = self.manual_binding(s).and_then(|b| b.occurrence)
        {
            parts.push(format!("Occurrence {n}"));
        }
        if let Some((lo, hi)) = self.interval {
            if self.sample {
                parts.push(format!("Sample at {lo} ns (trace)"));
            } else {
                parts.push(format!("{lo}–{hi} ns (trace)"));
            }
        }
        parts.join(" · ")
    }
}

/// Shared identity filters for occurrence counting and resolving a saved link.
/// A GPU result may carry an explicit frame number even after that frame ended.
fn visit_markers(
    s: &TraceSession,
    b: &Binding,
    domain: Option<TrackDomain>,
    until: u64,
    mut visit: impl FnMut(&Track, usize, usize, Option<u64>),
) {
    let same = same_recording(b, s.metadata.run_id.as_deref());
    let bounds = b
        .frame_id
        .and_then(|id| s.frames.iter().find(|f| f.frame_number == id));
    for t in &s.tracks {
        let queue = s.strings.get(t.name_id).unwrap_or_default();
        if s.is_sample_track(t)
            || domain.is_some_and(|d| d != t.domain())
            || b.queue.as_deref().is_some_and(|q| q != queue)
        {
            continue;
        }
        for (depth, lane) in t.lanes().iter().enumerate() {
            let range = if let Some(f) = bounds
                && t.annotations().is_empty()
            {
                lane.interval_range(f.start_ns, f.end_ns)
            } else {
                0..lane.len()
            };
            for i in range {
                let start_ns = lane.start_ns(i);
                if start_ns > until {
                    break;
                }
                if b.marker_path
                    .last()
                    .is_some_and(|name| s.strings.get(lane.name_id(i)) != Some(name.as_str()))
                {
                    continue;
                }
                let attr = |key: &str| attribute(s, t, depth as u16, i, key);
                if same && b.pass_id.is_some_and(|id| attr("pass_id") != Some(id)) {
                    continue;
                }
                let frame_id =
                    attr("frame_id").or_else(|| frame_at(s, start_ns).map(|f| f.frame_number));
                if b.frame_id.is_some() && b.frame_id != frame_id {
                    continue;
                }
                visit(t, depth, i, frame_id);
            }
        }
    }
}

pub fn resolve(s: &TraceSession, b: &Binding) -> Resolution {
    resolve_in(s, b, Some(b.domain.unwrap_or(TrackDomain::Gpu)))
}

/// Search across domains once, then store the concrete selection so a v1
/// reader can resolve it without changing its default GPU domain.
pub fn bind_any_domain(s: &TraceSession, b: &Binding) -> anyhow::Result<Binding> {
    let result = resolve_in(s, b, None);
    let hit = result.binding_target(b)?;
    let (Some(id), Some(depth), Some(index)) = (hit.track_id, hit.depth, hit.index) else {
        return Ok(b.clone());
    };
    let mut selected = DebugContext::new(s, Some((id, depth, index)), None)
        .manual_binding(s)
        .ok_or_else(|| anyhow::anyhow!("no matching marker"))?;
    selected.event_id = b.event_id;
    Ok(selected)
}

fn resolve_in(s: &TraceSession, b: &Binding, domain: Option<TrackDomain>) -> Resolution {
    let cross = !same_recording(b, s.metadata.run_id.as_deref());
    if cross && b.frame_id.is_none() && b.checkpoint.is_none() {
        return Resolution::empty("Different or unknown runs need a logical frame or checkpoint");
    }
    let clock = if !cross
        && !b.manual
        && let Some(ts) = b.timestamp_ns
    {
        let m = &s.metadata;
        if m.clock_id.is_none() || m.clock_id != b.clock_id {
            return Resolution::empty("Missing shared clock");
        }
        let (Some(origin), Some(a), Some(c)) =
            (m.clock_origin_ns, m.clock_error_ns, b.clock_error_ns)
        else {
            return Resolution::empty("Unknown clock transform or error");
        };
        let error = a.saturating_add(c);
        if error > insights_model::MAX_CLOCK_ERROR_NS || ts < origin {
            return Resolution::empty("Clock error exceeds 1 ms or time precedes run");
        }
        Some((ts - origin, error))
    } else {
        None
    };
    let in_clock = |start: u64, end: u64| {
        clock.is_none_or(|(t, eps)| t.saturating_add(eps) >= start && t.saturating_sub(eps) < end)
    };
    let in_phase = |time| {
        b.checkpoint.as_ref().is_none_or(|name| {
            let pos = s.checkpoints.partition_point(|c| c.timestamp_ns <= time);
            pos.checked_sub(1)
                .map_or(s.metadata.phase.as_ref() == Some(name), |i| {
                    s.checkpoints[i].name == *name
                })
        })
    };
    let mut exact = vec![];
    let mut fallback = vec![];
    let requested = normalized(&b.marker_path);
    if b.marker_path.is_empty() && (b.pass_id.is_none() || cross) {
        if b.frame_id.is_none() && b.checkpoint.is_none() && clock.is_none() {
            return Resolution::empty("Missing frame, marker or calibrated time");
        }
        for f in &s.frames {
            if b.frame_id.is_none_or(|id| id == f.frame_number)
                && in_phase(f.start_ns)
                && in_clock(f.start_ns, f.end_ns)
            {
                exact.push(Candidate {
                    frame_id: Some(f.frame_number),
                    start_ns: f.start_ns,
                    track_id: None,
                    depth: None,
                    index: None,
                    queue: None,
                });
            }
        }
    } else {
        visit_markers(s, b, domain, u64::MAX, |t, depth, i, frame_id| {
            let lane = &t.lanes()[depth];
            let start_ns = lane.start_ns(i);
            let end_ns = lane.end_ns(i);
            if !in_clock(start_ns, end_ns) || !in_phase(start_ns) {
                return;
            }
            let candidate = || Candidate {
                frame_id,
                start_ns,
                track_id: Some(t.id),
                depth: Some(depth as u16),
                index: Some(i),
                queue: Some(s.strings.get(t.name_id).unwrap_or_default().into()),
            };
            if b.marker_path.is_empty()
                || s.marker_names(t, depth, i)
                    .eq(b.marker_path.iter().rev().map(String::as_str))
            {
                exact.push(candidate());
            } else if exact.is_empty()
                && !requested.is_empty()
                && normalized(&s.marker_path(t, depth, i)) == requested
            {
                fallback.push(candidate());
            }
        });
    }
    let normalized = exact.is_empty();
    let mut hits = if normalized { fallback } else { exact };
    hits.sort_by_key(|c| (c.start_ns, c.track_id, c.depth, c.index));
    if let Some(i) = b.occurrence {
        hits = hits.into_iter().nth(i).into_iter().collect();
    }
    if hits.is_empty() {
        return Resolution::empty("No matching evidence");
    }
    let (kind, reason) = if hits.len() > 1 {
        (
            MatchKind::Ambiguous,
            "Several candidates. Select an occurrence or queue",
        )
    } else if cross {
        (
            MatchKind::Logical,
            "Logical reproduction only. Timestamps are independent",
        )
    } else if normalized {
        (MatchKind::Normalized, "Wrapper-stripped marker path")
    } else if b.manual {
        (MatchKind::Manual, "Explicit user binding")
    } else if clock.is_some() {
        (MatchKind::Clock, "Shared calibrated clock and run")
    } else {
        (MatchKind::Exact, "Matching run and explicit identifiers")
    };
    let total = hits.len();
    hits.truncate(20);
    Resolution {
        kind,
        candidates: hits,
        total,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn samples_are_observations_and_cannot_resolve_as_calls() {
        let s = crate::jfr::parse_json(
            br#"{"recording":{"events":[
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00Z"}},
            {"type":"jdk.ObjectAllocationSample","values":{"startTime":"2026-01-01T00:00:00Z"}}
        ]}}"#
                .as_slice(),
        )
        .unwrap();
        for track in &s.tracks {
            let ctx = DebugContext::new(&s, Some((track.id, 0, 0)), None);
            assert_eq!(ctx.interval, Some((0, 0)));
            assert!(ctx.describe(&s).contains("Sample at 0 ns"));
            assert!(!ctx.describe(&s).contains("Occurrence"));
            assert!(!ctx.can_bind());
            assert!(ctx.manual_binding(&s).is_none());
            let mut binding = ctx.location.clone();
            binding.manual = true;
            assert_eq!(resolve(&s, &binding).kind, MatchKind::Unresolved);
        }
    }

    #[test]
    fn zero_length_actions_are_not_samples() {
        let mut s = crate::chrome::parse(
            br#"{"traceEvents":[
            {"name":"Draw","ts":1,"dur":1,"tid":1,"ph":"X","cat":"gpu"}
        ]}"#
            .as_slice(),
        )
        .unwrap();
        let start = s.tracks[0].lanes()[0].start_ns(0);
        if let Some(timed) = s.tracks[0].as_timed_mut() {
            timed.lanes[0].set_end_ns(0, start);
        }
        let ctx = DebugContext::new(&s, Some((s.tracks[0].id, 0, 0)), None);
        assert_eq!(ctx.interval, Some((0, 0)));
        assert!(!ctx.describe(&s).contains("Sample"));
        assert!(ctx.manual_binding(&s).is_some());
    }

    #[test]
    fn selected_instance_keeps_queue_and_occurrence_beyond_preview() {
        let mut events = vec![
            r#"{"name":"Frame","ts":0,"dur":200,"tid":1,"ph":"X","args":{"frame_id":70}}"#
                .to_string(),
        ];
        for (tid, count) in [(2, 25), (3, 1)] {
            for n in 0..count {
                events.push(format!(r#"{{"name":"Draw","ts":{},"dur":1,"tid":{tid},"ph":"X","cat":"gpu","args":{{"pass_id":9}}}}"#,n*3+1));
            }
        }
        let data = format!(
            r#"{{"insights":{{"run_id":"base"}},"traceEvents":[{}]}}"#,
            events.join(",")
        );
        let session = crate::chrome::parse(data.as_bytes()).unwrap();
        let t = session
            .tracks
            .iter()
            .find(|t| t.lanes()[0].len() == 25)
            .unwrap();
        let ctx = DebugContext::new(&session, Some((t.id, 0, 23)), None);
        assert_eq!(ctx.location.frame_id, Some(70));
        assert_eq!(ctx.location.pass_id, Some(9));
        let mut b = ctx.manual_binding(&session).unwrap();
        assert_eq!(b.occurrence, Some(23));
        assert!(b.queue.is_some());
        b.event_id = Some(345);
        assert_eq!(ctx.event(&b, &resolve(&session, &b)), Some(345));
        let next = DebugContext::new(&session, Some((t.id, 0, 24)), None);
        assert_eq!(next.event(&b, &resolve(&session, &b)), None);
        let frame = DebugContext::new(&session, None, Some((0, 200_000)));
        assert_eq!(frame.event(&b, &resolve(&session, &b)), None);
        assert_eq!(frame.location.frame_id, Some(70));
        b.occurrence = None;
        let candidates = resolve(&session, &b);
        assert_eq!(candidates.total, 25);
        assert_eq!(candidates.candidates.len(), 20);
        assert_eq!(ctx.event(&b, &candidates), None);
        b.queue = None;
        assert_eq!(resolve(&session, &b).total, 26);
        assert!(ctx.describe(&session).contains("Occurrence 23"));
    }

    #[test]
    fn delayed_gpu_events_keep_the_producers_frame_without_a_pass_id() {
        let s = crate::chrome::parse(
            br#"{"traceEvents":[
            {"name":"Frame","ts":0,"dur":10,"tid":1,"ph":"X","args":{"frame_id":70}},
            {"name":"Frame","ts":10,"dur":10,"tid":1,"ph":"X","args":{"frame_id":71}},
            {"name":"Draw","ts":11,"dur":1,"tid":2,"ph":"X","cat":"gpu","args":{"frame_id":70}},
            {"name":"Draw","ts":13,"dur":1,"tid":2,"ph":"X","cat":"gpu","args":{"frame_id":70}},
            {"name":"Draw","ts":15,"dur":1,"tid":2,"ph":"X","cat":"gpu","args":{"frame_id":71}}
        ]}"#
            .as_slice(),
        )
        .unwrap();
        let track = s
            .tracks
            .iter()
            .find(|t| t.domain() == TrackDomain::Gpu)
            .unwrap();
        let ctx = DebugContext::new(&s, Some((track.id, 0, 1)), None);
        let b = ctx.manual_binding(&s).unwrap();
        assert_eq!(b.frame_id, Some(70));
        assert_eq!(b.occurrence, Some(1));
        assert!(ctx.relevant(&resolve(&s, &b)));
    }

    #[test]
    fn run_and_binding_precision_limit_event_navigation() {
        let s=crate::chrome::parse(br#"{"insights":{"run_id":"a"},"traceEvents":[{"name":"Frame","ts":0,"dur":40,"tid":1,"ph":"X","args":{"frame_id":11}},{"name":"Draw","ts":2,"dur":10,"tid":2,"ph":"X","cat":"gpu"}]}"#.as_slice()).unwrap();
        let t = s
            .tracks
            .iter()
            .find(|t| t.domain() == TrackDomain::Gpu)
            .unwrap();
        let ctx = DebugContext::new(&s, Some((t.id, 0, 0)), None);
        let mut b = ctx.manual_binding(&s).unwrap();
        for id in [0, u32::MAX as u64 + 1] {
            b.event_id = Some(id);
            assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        }
        b.event_id = Some(17);
        b.run_id = None;
        assert_eq!(resolve(&s, &b).kind, MatchKind::Logical);
        assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        b.run_id = Some("other".into());
        assert_eq!(resolve(&s, &b).kind, MatchKind::Logical);
        assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        b.run_id = Some("a".into());
        b.marker_path.insert(0, "CommandBuffer".into());
        assert_eq!(resolve(&s, &b).kind, MatchKind::Normalized);
        assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        b.manual = false;
        assert_eq!(resolve(&s, &b).kind, MatchKind::Normalized);
        assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        b.marker_path.clear();
        b.occurrence = None;
        assert_eq!(ctx.event(&b, &resolve(&s, &b)), None);
        let frame = DebugContext::new(&s, None, Some((0, 40_000)));
        assert_eq!(frame.event(&b, &resolve(&s, &b)), Some(17));
    }

    #[test]
    fn manual_bindings_on_legacy_files_stay_scoped_to_untagged_traces() {
        let s = crate::chrome::parse(br#"{"traceEvents":[{"name":"Frame","ts":0,"dur":40,"tid":1,"ph":"X","args":{"frame_id":11}}]}"#.as_slice()).unwrap();
        let frame = DebugContext::new(&s, None, Some((0, 40_000)));
        let mut b = frame.manual_binding(&s).unwrap();
        b.event_id = Some(17);
        assert_eq!(frame.event(&b, &resolve(&s, &b)), Some(17));
        b.manual = false;
        assert_eq!(frame.event(&b, &resolve(&s, &b)), None);
    }

    #[test]
    fn association_is_bounded_and_run_aware() {
        let mut s=crate::chrome::parse(br#"{"insights":{"run_id":"a","clock_id":"q","clock_error_ns":10},"traceEvents":[{"name":"Frame","ts":0,"dur":40,"tid":1,"ph":"X","args":{"frame_id":11}},{"name":"Draw","ts":2,"dur":10,"tid":2,"ph":"X","cat":"gpu","args":{"pass_id":3}},{"name":"Draw","ts":14,"dur":10,"tid":2,"ph":"X","cat":"gpu"}]}"#.as_slice()).unwrap();
        let mut b = Binding {
            run_id: Some("a".into()),
            frame_id: Some(11),
            marker_path: vec!["CommandBuffer".into(), "Draw".into()],
            ..Default::default()
        };
        assert_eq!(resolve(&s, &b).kind, MatchKind::Ambiguous);
        b.pass_id = Some(3);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Normalized);
        b.marker_path.remove(0);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Exact);
        b.clock_id = Some("q".into());
        b.timestamp_ns = Some(3000);
        b.clock_error_ns = Some(5);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Unresolved);
        s.metadata.clock_origin_ns = Some(0);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Clock);
        b.clock_error_ns = Some(2_000_000);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Unresolved);
        b.run_id = Some("other".into());
        b.occurrence = Some(0);
        assert_eq!(resolve(&s, &b).kind, MatchKind::Logical);
        b.frame_id = None;
        assert_eq!(resolve(&s, &b).kind, MatchKind::Unresolved);
    }
}
