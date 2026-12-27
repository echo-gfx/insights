//! Inline Ctrl+F search across slice names and JFR call stacks.

use insights_model::{AnnotationValue, SourceFormat, TraceSession, TrackId};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::{Arc, Weak};

use gpui_kit::{App, Context, Window, component::WindowExt};
use insights_query::comparison::Instance;

use super::{AppPage, SelectedSlice, TimelineTarget, Workspace};

type LocalRange = Option<(u64, u64)>;

#[derive(Default)]
pub(crate) struct SearchMatches {
    session: Weak<TraceSession>,
    range: LocalRange,
    // Painting needs the exact lane indices. Equal names and timestamps do
    // not imply equal stacks, even within a single pixel.
    by_lane: FxHashMap<(TrackId, u16), Vec<usize>>,
    hits: Vec<Instance>,
}

impl SearchMatches {
    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.hits.is_empty()
    }

    pub(crate) fn highlights(
        &self,
        track: TrackId,
        depth: u16,
        first: usize,
        count: usize,
    ) -> bool {
        let Some(indices) = self.by_lane.get(&(track, depth)) else {
            return false;
        };
        let next = indices.partition_point(|&index| index < first);
        indices
            .get(next)
            .is_some_and(|&index| index - first < count)
    }

    fn matches_input(&self, session: &Arc<TraceSession>, range: LocalRange) -> bool {
        self.session.as_ptr() == Arc::as_ptr(session) && self.range == range
    }

    fn find(session: Arc<TraceSession>, range: LocalRange, query: &str) -> Self {
        let ids: FxHashSet<_> = session.strings.matching_ids(query).into_iter().collect();
        let mut by_lane = FxHashMap::default();
        let mut hits = Vec::new();
        if !ids.is_empty() {
            for track in &session.tracks {
                for (d, lane) in track.lanes.iter().enumerate() {
                    let Ok(depth) = u16::try_from(d) else { break };
                    let indices = range.map_or_else(
                        || 0..lane.slices.len(),
                        |(lo, hi)| lane.interval_range(lo, hi),
                    );
                    // Walk annotations and slices in lane order. A match in
                    // both the leaf name and its stack is still one event.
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
                            (ids.contains(&value)
                                && session.strings.get(ann.key_id) == Some("stack"))
                            .then_some(ann.slice_index as usize)
                        })
                        .peekable();
                    let matches = indices
                        .filter(|&i| {
                            let stack_match = stacks.next_if_eq(&i).is_some();
                            stack_match || ids.contains(&lane.slices[i].name_id)
                        })
                        .collect::<Vec<_>>();
                    if matches.is_empty() {
                        continue;
                    }
                    hits.extend(matches.iter().map(|&slice_index| Instance {
                        start_ns: lane.slices[slice_index].start_ns,
                        track_id: track.id,
                        depth,
                        slice_index,
                    }));
                    by_lane.insert((track.id, depth), matches);
                }
            }
            hits.sort_unstable();
        }
        Self {
            session: Arc::downgrade(&session),
            range,
            by_lane,
            hits,
        }
    }
}

impl Workspace {
    pub(crate) fn search_stack_method(
        &mut self,
        method: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_input.update(cx, |input, cx| {
            input.set_value(method.to_owned(), window, cx);
        });
        self.recompute_search_matches(cx);
        self.focus_search(window, cx);
    }

    pub(super) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            if !self.commands_open {
                self.open_commands(window, cx);
            }
            return;
        }
        if self.commands_open {
            self.close_commands(window, cx);
        }
        // On small windows the Inspector is a sheet covering the timeline.
        // Return keyboard focus to the search field above the results.
        if window.has_active_sheet(cx) {
            window.close_sheet(cx);
        }
        self.search_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn search_filter(&self) -> Option<bool> {
        match self.page {
            AppPage::Workspace => self.sources.scope.map(|_| self.sources.filter_search),
            AppPage::Compare => self.pair.scope.map(|_| self.pair.filter_search),
            AppPage::Settings => None,
        }
    }

    pub(super) fn toggle_search_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(filtered) = self.search_filter() else {
            return;
        };
        match self.page {
            AppPage::Workspace => self.sources.filter_search = !filtered,
            AppPage::Compare => self.pair.filter_search = !filtered,
            AppPage::Settings => return,
        }
        self.recompute_search_matches(cx);
        self.focus_search(window, cx);
    }

    // The primary can also be Base, with a different local search window.
    // Omit recordings with no coverage, so they never fall back to a full scan.
    fn search_inputs(
        &self,
    ) -> impl Iterator<Item = (TimelineTarget, &Arc<TraceSession>, LocalRange)> {
        let sources = self.source_views().filter_map(|s| {
            let range = if self.sources.filter_search {
                Some(s.local_range(self.sources.scope?)?)
            } else {
                None
            };
            Some((TimelineTarget::Source(s.id), &s.slot.session, range))
        });
        let pair = self
            .comparison
            .iter()
            .flat_map(|head| [&self.base, head])
            .enumerate()
            .map(|(i, slot)| {
                let range = self
                    .pair
                    .scope
                    .filter(|_| self.pair.filter_search)
                    .map(|r| r[i]);
                (TimelineTarget::Compare(i), &slot.session, range)
            });
        sources.chain(pair)
    }

    fn matches_for(
        &self,
        session: &Arc<TraceSession>,
        range: LocalRange,
    ) -> Option<&Arc<SearchMatches>> {
        self.search_matches
            .iter()
            .find(|r| r.matches_input(session, range))
    }

    pub(crate) fn timeline_search(&self, target: TimelineTarget) -> Option<Arc<SearchMatches>> {
        if self.search_query.is_empty() {
            return None;
        }
        static EMPTY: std::sync::LazyLock<Arc<SearchMatches>> =
            std::sync::LazyLock::new(Arc::default);
        Some(
            self.search_inputs()
                .find(|(key, _, _)| *key == target)
                .and_then(|(_, session, range)| self.matches_for(session, range))
                .unwrap_or(&EMPTY)
                .clone(),
        )
    }

    fn page_search_inputs(
        &self,
    ) -> impl Iterator<Item = (TimelineTarget, &Arc<TraceSession>, LocalRange)> {
        let compare = self.page == AppPage::Compare && self.comparison.is_some();
        self.search_inputs()
            .filter(move |(target, _, _)| matches!(target, TimelineTarget::Compare(_)) == compare)
    }

    // Iterate in display order. The same trace can participate in both pages,
    // but the other page's sources must not leak into the search cursor.
    fn search_groups(&self) -> impl Iterator<Item = (TimelineTarget, &[Instance])> {
        self.page_search_inputs()
            .filter_map(|(target, session, range)| {
                Some((target, self.matches_for(session, range)?.hits.as_slice()))
            })
    }

    pub(super) fn search_count(&self) -> usize {
        self.search_groups().map(|(_, hits)| hits.len()).sum()
    }

    pub(super) fn search_hit(&self, mut index: usize) -> Option<(TimelineTarget, Instance)> {
        for (target, hits) in self.search_groups() {
            if let Some(hit) = hits.get(index) {
                return Some((target, *hit));
            }
            index -= hits.len();
        }
        None
    }

    fn invalidate_search_views(&self, cx: &mut App) {
        // The selected stack colors matching callers, even when a new
        // query hasn't navigated away from the current event.
        match self.page {
            AppPage::Workspace if self.selected_slice.is_some() => {
                App::notify(cx, self.panels.inspector.entity_id());
            }
            AppPage::Compare if self.pair.instances[self.pair.active].is_some() => {
                App::notify(cx, self.compare_inspector.entity_id());
            }
            _ => {}
        }
        for source in self.source_views() {
            App::notify(cx, source.timeline.entity_id());
        }
        for panel in &self.pair.timelines {
            App::notify(cx, panel.entity_id())
        }
    }

    pub(crate) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.page {
            AppPage::Workspace => self.sources.filter_search = false,
            AppPage::Compare => self.pair.filter_search = false,
            AppPage::Settings => {}
        }
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.recompute_search_matches(cx);
        self.focus.focus(window, cx);
    }

    pub(crate) fn recompute_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_generation += 1;
        self.search_task.take();
        self.pending_search_step = None;
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        self.search_cursor = None;
        // Keep existing results only while the query, source and local window
        // are identical. A filtered search must never scan a hidden full trace.
        if self.search_query != query {
            self.search_matches.clear();
            self.search_query = query;
        } else if !self.search_matches.is_empty() {
            let mut cached = std::mem::take(&mut self.search_matches);
            cached.retain(|result| {
                self.search_inputs()
                    .any(|(_, s, r)| result.matches_input(s, r))
            });
            self.search_matches = cached;
        }
        self.invalidate_search_views(cx);
        cx.notify();
        if self.search_query.is_empty() || !self.analysis_visible() {
            return;
        }
        let mut sessions = Vec::new();
        for (_, session, range) in self.page_search_inputs() {
            if self.matches_for(session, range).is_none()
                && !sessions
                    .iter()
                    .any(|(s, r)| Arc::ptr_eq(s, session) && *r == range)
            {
                sessions.push((session.clone(), range));
            }
        }
        if sessions.is_empty() {
            return;
        }
        let query = self.search_query.clone();
        let generation = self.search_generation;
        self.search_task = Some(cx.spawn(async move |this, cx| {
            // Coalesce keystrokes before walking large lanes. A new query drops this task.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(45))
                .await;
            let results = cx
                .background_executor()
                .spawn(async move {
                    sessions
                        .into_iter()
                        .map(|(session, range)| {
                            Arc::new(SearchMatches::find(session, range, &query))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if generation != ws.search_generation {
                    return;
                }
                ws.search_matches.extend(results);
                ws.search_task.take();
                if let Some(step) = ws.pending_search_step.take() {
                    ws.step_search(step, cx);
                }
                ws.invalidate_search_views(cx);
                cx.notify();
            });
        }));
    }

    pub(crate) fn step_search(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.analysis_visible() {
            return;
        }
        if self.search_task.is_some() {
            self.pending_search_step = Some(delta);
            return;
        }
        let n = self.search_count();
        if n == 0 {
            return;
        }
        let current = self
            .search_cursor
            .map_or(if delta > 0 { -1 } else { 0 }, |v| v as isize);
        let i = (current + delta).rem_euclid(n as isize) as usize;
        self.search_cursor = Some(i);
        let Some((target, hit)) = self.search_hit(i) else {
            return;
        };
        match target {
            TimelineTarget::Compare(side) => {
                let session = &self.slot(Some(side)).session;
                if let Some(slice) = SelectedSlice::from_hit(session, hit) {
                    self.pair.timelines[side].update(cx, |panel, cx| {
                        panel.reveal(session, &slice);
                        if let Some(ranges) = self.pair.scope.filter(|_| self.pair.filter_search) {
                            let (lo, hi) = ranges[side];
                            panel.focus_range(lo, hi, cx);
                        } else {
                            panel.focus_slice(&slice, cx);
                        }
                    });
                    self.pick_pair(side, Some(slice), cx);
                }
            }
            TimelineTarget::Source(id) if self.sources.filter_search => {
                self.reveal_evidence(id, hit, cx);
            }
            TimelineTarget::Source(id) => {
                self.show_source(id, cx);
                self.focus_slice(hit.track_id, hit.depth, hit.slice_index, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_highlights_match_the_actual_samples_in_a_pixel() {
        let s = Arc::new(insights_ingest::jfr::parse_json(br#"{"recording":{"events":[
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00Z"}},
            {"type":"jdk.NativeMethodSample","values":{"startTime":"2026-01-01T00:00:00.000000001Z"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.000000002Z"}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.000000003Z"}}
        ]}}"#.as_slice()).unwrap());
        let track = &s.tracks[0];
        let results = SearchMatches::find(s.clone(), Some((2, 3)), "execution");
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].start_ns, 2);
        assert!(!results.highlights(track.id, 0, 0, 2));
        assert!(results.highlights(track.id, 0, 2, 1));
        assert!(!results.highlights(track.id, 0, 3, 1));
        assert!(results.highlights(track.id, 0, 0, 3));
        assert!(!results.highlights(track.id, 1, 0, 4));
    }

    #[test]
    fn caller_search_only_highlights_matching_instances_and_keeps_overlapping_waits() {
        let session = Arc::new(insights_ingest::jfr::parse_json(br#"{"recording":{"events":[
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00Z","duration":"PT0.010S","stackTrace":{"frames":[
                {"method":{"type":{"name":"demo/Job"},"name":"work"}},
                {"method":{"type":{"name":"demo/Scene"},"name":"draw"}}
            ]}}},
            {"type":"jdk.ThreadPark","values":{"startTime":"2026-01-01T00:00:00.010Z","duration":"PT0.010S","parkedClass":{"name":"demo/Scene.draw"}}},
            {"type":"jdk.ExecutionSample","values":{"startTime":"2026-01-01T00:00:00.012Z","stackTrace":{"frames":[
                {"method":{"type":{"name":"demo/Job"},"name":"work"}},
                {"method":{"type":{"name":"demo/Scene"},"name":"draw"}}
            ]}}}
        ]}}"#.as_slice()).unwrap());
        let results =
            SearchMatches::find(session.clone(), Some((9_000_000, 12_000_000)), "scene.draw");
        assert_eq!(results.hits.len(), 1);
        let park = results.hits[0];
        assert_eq!(park.start_ns, 0);
        assert!(results.highlights(park.track_id, park.depth, 0, 1));
        assert!(!results.highlights(park.track_id, park.depth, 1, 1));
        assert_eq!(
            SearchMatches::find(session.clone(), None, "scene.draw")
                .hits
                .len(),
            2
        );
        let leaf = SearchMatches::find(session, None, "job.work");
        assert_eq!(leaf.hits.len(), 2, "the sample must only appear once");
        assert_eq!(leaf.hits[1].start_ns, 12_000_000);
    }
}
