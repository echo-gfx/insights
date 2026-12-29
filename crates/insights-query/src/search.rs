//! Centralized SoA + bitset session search across timed lanes and sampled call stacks.

use insights_model::{AnnotationValue, SourceFormat, TraceSession, TrackId};
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct SearchMatch {
    pub start_ns: u64,
    pub track_id: TrackId,
    pub depth: u16,
    pub slice_index: usize,
    pub is_sample: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResult {
    pub by_lane: FxHashMap<(TrackId, u16), Vec<usize>>,
    pub hits: Vec<SearchMatch>,
}

impl SearchResult {
    #[inline]
    pub fn highlights(&self, track_id: TrackId, depth: u16, first: usize, count: usize) -> bool {
        let Some(indices) = self.by_lane.get(&(track_id, depth)) else {
            return false;
        };
        let next = indices.partition_point(|&index| index < first);
        indices
            .get(next)
            .is_some_and(|&index| index - first < count)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }
}

/// Searches timed slice names (via SoA `name_ids()` + `StringMatchSet`) and sampled
/// call stacks (via `CallStackTable::matching_stacks`) in a single pass.
pub fn search_session(
    session: &TraceSession,
    query: &str,
    time_range: Option<(u64, u64)>,
    limit: Option<usize>,
) -> SearchResult {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return SearchResult::default();
    }
    let matched = session.strings.matching_set(trimmed);
    if matched.is_empty() {
        return SearchResult::default();
    }

    let matched_stacks = if session.has_sample_tracks() {
        session.stacks.matching_stacks(&matched)
    } else {
        Vec::new()
    };

    let mut by_lane = FxHashMap::default();
    let mut hits = Vec::new();
    let max_hits = limit.unwrap_or(usize::MAX);

    for track in &session.tracks {
        if let Some((_, sample_lane)) = track.as_samples() {
            let indices = time_range.map_or_else(
                || 0..sample_lane.len(),
                |(lo, hi)| sample_lane.interval_range(lo, hi),
            );
            let stack_ids = sample_lane.stack_ids();
            let timestamps = sample_lane.timestamps();
            let mut lane_matches = Vec::new();
            for i in indices {
                if matched_stacks
                    .get(stack_ids[i] as usize)
                    .copied()
                    .unwrap_or(false)
                {
                    lane_matches.push(i);
                    hits.push(SearchMatch {
                        start_ns: timestamps[i],
                        track_id: track.id,
                        depth: 0,
                        slice_index: i,
                        is_sample: true,
                    });
                }
            }
            if !lane_matches.is_empty() {
                by_lane.insert((track.id, 0), lane_matches);
            }
            continue;
        }

        for (d, lane) in track.lanes().iter().enumerate() {
            let Ok(depth) = u16::try_from(d) else {
                break;
            };
            let indices =
                time_range.map_or_else(|| 0..lane.len(), |(lo, hi)| lane.interval_range(lo, hi));
            let annotations = if session.source_format == SourceFormat::Jfr {
                track.annotations_in(depth, indices.clone())
            } else {
                &[]
            };
            let mut stacks = annotations
                .iter()
                .filter_map(|ann| {
                    let AnnotationValue::String(value) = ann.value else {
                        return None;
                    };
                    (matched.contains(value) && session.strings.get(ann.key_id) == Some("stack"))
                        .then_some(ann.slice_index as usize)
                })
                .peekable();
            let name_ids = lane.name_ids();
            let starts = lane.starts();
            let mut lane_matches = Vec::new();
            for i in indices {
                let stack_match = stacks.next_if_eq(&i).is_some();
                if stack_match || matched.contains(name_ids[i]) {
                    lane_matches.push(i);
                    hits.push(SearchMatch {
                        start_ns: starts[i],
                        track_id: track.id,
                        depth,
                        slice_index: i,
                        is_sample: false,
                    });
                }
            }
            if !lane_matches.is_empty() {
                by_lane.insert((track.id, depth), lane_matches);
            }
        }
    }

    hits.sort_unstable();
    if hits.len() > max_hits {
        hits.truncate(max_hits);
    }
    SearchResult { by_lane, hits }
}

#[cfg(test)]
mod tests {
    use super::*;
    use insights_model::{
        CallStackTable, RawSample, RawSlice, SampleKind, SampleLane, StringPool, Track, TrackKind,
    };

    #[test]
    fn finds_timed_slices_and_deduplicated_sample_stacks() {
        let mut strings = StringPool::default();
        let mut stacks = CallStackTable::default();
        let t_cpu = strings.intern("Main Thread");
        let t_smp = strings.intern("Main · CPU samples/1");
        let cat = strings.intern("cpu");
        let draw = strings.intern("RenderDraw");
        let root = strings.intern("App::run");
        let shadow = strings.intern("ShadowPass");
        let stack_id = stacks.intern_stack([root, shadow]).unwrap();

        let timed = Track::from_raw_slices(
            0,
            t_cpu,
            TrackKind::Thread { tid: 1 },
            None,
            vec![RawSlice {
                start_ns: 100,
                dur_ns: 50,
                depth: 0,
                name_id: draw,
                category_id: cat,
                correlation_key: None,
            }],
        );
        let sampled = Track::from_samples(
            1,
            t_smp,
            TrackKind::Thread { tid: 1 },
            None,
            SampleKind::Cpu,
            SampleLane::from_raw(
                vec![RawSample {
                    timestamp_ns: 200,
                    stack_id,
                    weight: 1,
                }],
                Vec::new(),
            ),
        );
        let session = TraceSession {
            strings,
            stacks,
            tracks: vec![timed, sampled],
            end_ns: 250,
            ..TraceSession::empty()
        };

        let draw_hits = search_session(&session, "renderdraw", None, None);
        assert_eq!(draw_hits.hits.len(), 1);
        assert!(!draw_hits.hits[0].is_sample);
        assert!(draw_hits.highlights(0, 0, 0, 1));

        let app_hits = search_session(&session, "app::run", None, None);
        assert_eq!(app_hits.hits.len(), 1);
        assert!(app_hits.hits[0].is_sample);
        assert!(app_hits.highlights(1, 0, 0, 1));
    }
}
