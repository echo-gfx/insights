//! Inline Ctrl+F slice search across loaded captures.

use std::collections::HashSet;
use std::sync::Arc;

use gpui_kit::{App, Context, Window};
use insights_query::comparison::Instance;

use super::{AppPage, SelectedSlice, Workspace};

impl Workspace {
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
        self.search_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(super) fn search_count(&self) -> usize {
        self.search_matches[0].len()
            + if self.page == AppPage::Compare {
                self.search_matches[1].len()
            } else {
                0
            }
    }

    fn invalidate_search_views(&self, cx: &mut App) {
        App::notify(cx, self.panels.timeline.entity_id());
        for panel in &self.pair.timelines {
            App::notify(cx, panel.entity_id())
        }
    }

    pub(crate) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.recompute_search_matches(cx);
        self.focus.focus(window, cx);
    }

    pub(crate) fn recompute_search_matches(&mut self, cx: &mut Context<Self>) {
        self.search_generation += 1;
        self.search_task.take();
        self.pending_search_step = None;
        self.search_query = self.search_input.read(cx).value().trim().to_lowercase();
        self.search_cursor = None;
        self.search_matches = Default::default();
        self.search_matching_ids = Default::default();
        self.invalidate_search_views(cx);
        cx.notify();
        if self.search_query.is_empty() {
            return;
        }
        let sessions = [
            Some(self.base.session.clone()),
            self.comparison.as_ref().map(|s| s.session.clone()),
        ];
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
                    sessions.map(|slot| {
                        let Some(session) = slot else {
                            return Default::default();
                        };
                        let ids: HashSet<_> =
                            session.strings.matching_ids(&query).into_iter().collect();
                        let mut hits = Vec::new();
                        if !ids.is_empty() {
                            for track in &session.tracks {
                                for (d, lane) in track.lanes.iter().enumerate() {
                                    let Ok(depth) = u16::try_from(d) else { break };
                                    for (slice_index, slice) in lane.slices.iter().enumerate() {
                                        if ids.contains(&slice.name_id) {
                                            hits.push(Instance {
                                                start_ns: slice.start_ns,
                                                track_id: track.id,
                                                depth,
                                                slice_index,
                                            });
                                        }
                                    }
                                }
                            }
                            hits.sort_unstable();
                        }
                        (Arc::new(ids), hits)
                    })
                })
                .await;
            let _ = this.update(cx, |ws, cx| {
                if generation != ws.search_generation {
                    return;
                }
                for (side, (ids, hits)) in results.into_iter().enumerate() {
                    ws.search_matches[side] = hits;
                    ws.search_matching_ids[side] = ids;
                }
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
        let base_count = self.search_matches[0].len();
        let side = usize::from(i >= base_count);
        let hit = self.search_matches[side][i - side * base_count];
        if self.page == AppPage::Compare && self.comparison.is_some() {
            let session = &self.slot(Some(side)).session;
            if let Some(slice) = SelectedSlice::from_hit(session, hit) {
                self.pair.timelines[side].update(cx, |panel, cx| {
                    panel.reveal(session, &slice);
                    panel.focus_range(slice.start_ns, slice.end_ns(), cx);
                });
                self.pick_pair(side, Some(slice), cx);
            }
        } else {
            self.focus_slice(hit.track_id, hit.depth, hit.slice_index, cx)
        }
    }
}
