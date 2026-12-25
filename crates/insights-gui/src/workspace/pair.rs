//! Two independent captures, coordinated through an explicitly chosen relative time axis.
use super::*;
use crate::panels::ViewportChanged;
use insights_i18n::{t, tf};
use insights_query::{
    MarkerDiff,
    comparison::{Metric, Status},
    diff_summaries,
};

use insights_query::comparison::{context_warnings, measured_range};
type Bounds = [(u64, u64); 2];

pub(crate) struct PairState {
    pub timelines: [Entity<TimelinePanel>; 2],
    pub active: usize,
    pub instances: [Option<SelectedSlice>; 2],
    pub selected: Option<MarkerKey>,
    pub metric: Metric,
    pub threshold: f64,
    pub linked: bool,
    pub locked: bool,
    pub anchors: Option<[u64; 2]>,
    pub pending: [Option<u64>; 2],
    pub rows: Arc<Vec<MarkerDiff>>,
    pub warnings: Vec<String>,
    pub scope: Option<Bounds>,
    pub loading: bool,
    pub locating: bool,
    generation: u64,
    focus_generation: u64,
}

impl PairState {
    pub(super) fn new(
        base: &SessionSlot,
        head: Option<&SessionSlot>,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let ws = cx.weak_entity();
        let timelines = std::array::from_fn(|side| {
            let session = if side == 0 {
                &base.session
            } else {
                &head.unwrap_or(base).session
            };
            cx.new(|cx| {
                let mut panel = TimelinePanel::new(ws.clone(), session, cx);
                panel.side = Some(side);
                panel.counters_collapsed = true;
                panel
            })
        });
        Self {
            timelines,
            active: 0,
            instances: [None, None],
            selected: None,
            metric: Metric::Mean,
            threshold: 1.,
            linked: false,
            locked: false,
            anchors: None,
            pending: [None; 2],
            rows: Arc::default(),
            warnings: Vec::new(),
            scope: None,
            loading: false,
            locating: false,
            generation: 0,
            focus_generation: 0,
        }
    }
    pub fn row(&self) -> Option<&MarkerDiff> {
        let key = self.selected.as_ref()?;
        self.rows
            .iter()
            .find(|r| r.domain == key.domain && r.path == key.path)
    }
    fn invalidate_focus(&mut self) {
        self.focus_generation += 1;
        self.locating = false;
    }
}

fn common_window(
    bounds: Bounds,
    anchors: [u64; 2],
    source: usize,
    range: (u64, u64),
) -> Option<Bounds> {
    let mut lo = range.0 as i128 - anchors[source] as i128;
    let mut hi = range.1 as i128 - anchors[source] as i128;
    for (i, (start, end)) in bounds.into_iter().enumerate() {
        lo = lo.max(start as i128 - anchors[i] as i128);
        hi = hi.min(end as i128 - anchors[i] as i128);
    }
    (hi > lo).then(|| anchors.map(|t| ((t as i128 + lo) as u64, (t as i128 + hi) as u64)))
}

fn best_match(rows: &[MarkerDiff], metric: Metric, threshold: f64) -> Option<MarkerKey> {
    let score = |r: &MarkerDiff| {
        let c = r.change(metric, threshold);
        (
            c.status == Status::Regression,
            c.delta_ns.unwrap_or(f64::NEG_INFINITY),
        )
    };
    let row = rows
        .iter()
        .filter(|r| r.base.is_some() && r.head.is_some())
        .max_by(|a, b| {
            let (ar, av) = score(a);
            let (br, bv) = score(b);
            ar.cmp(&br)
                .then_with(|| av.total_cmp(&bv))
                .then_with(|| b.path.cmp(&a.path))
                .then_with(|| b.domain.cmp(&a.domain))
        })?;
    Some(MarkerKey {
        domain: row.domain,
        path: row.path.clone(),
    })
}

impl Workspace {
    pub(super) fn init_pair(&mut self, cx: &mut Context<Self>) {
        for timeline in &self.pair.timelines {
            self._subscriptions.push(cx.subscribe(
                timeline,
                |ws, source, event: &ViewportChanged, cx| {
                    if ws.comparison.is_none() {
                        return;
                    }
                    let side = usize::from(source == ws.pair.timelines[1]);
                    let width = source.read(cx).gutter;
                    if width != ws.pair.timelines[1 - side].read(cx).gutter {
                        ws.pair.timelines[1 - side].update(cx, |other, cx| {
                            other.gutter = width;
                            cx.notify();
                        });
                    }
                    if event.activate && ws.pair.active != side {
                        ws.pair.active = side;
                        ws.notify_compare(cx);
                    }
                    ws.mirror_view(side, cx);
                },
            ));
        }
        if self.comparison.is_some() {
            self.reset_comparison(cx)
        }
    }
    fn mirror_view(&self, side: usize, cx: &mut App) {
        if self.pair.linked
            && let Some(anchors) = self.pair.anchors
        {
            let source = self.pair.timelines[side].read(cx).viewport;
            self.pair.timelines[1 - side].update(cx, |other, cx| {
                other
                    .viewport
                    .mirror(source, anchors[1 - side] as i128 - anchors[side] as i128);
                cx.notify();
            });
        }
    }
    fn configure_axes(&self, cx: &mut App) {
        let anchors = self.pair.anchors.filter(|_| self.pair.linked);
        let limits = anchors.map(|times| {
            let mut lo = 0;
            let mut hi = 1;
            for (side, t) in times.into_iter().enumerate() {
                let session = &self.slot(Some(side)).session;
                lo = lo.min(session.start_ns as i128 - t as i128);
                hi = hi.max(session.end_ns as i128 - t as i128);
            }
            (lo, hi)
        });
        for (i, timeline) in self.pair.timelines.iter().enumerate() {
            timeline.update(cx, |panel, cx| {
                panel.viewport.set_limits(limits.map(|(lo, hi)| {
                    let start = anchors.unwrap()[i] as i128;
                    (start + lo, start + hi)
                }));
                cx.notify();
            });
        }
        self.mirror_view(self.pair.active, cx);
    }
    pub(crate) fn notify_compare(&self, cx: &mut App) {
        for timeline in &self.pair.timelines {
            App::notify(cx, timeline.entity_id())
        }
        App::notify(cx, self.compare.entity_id());
        App::notify(cx, self.compare_inspector.entity_id());
        App::notify(cx, self.regressions.entity_id());
    }
    pub(super) fn reset_comparison(&mut self, cx: &mut Context<Self>) {
        self.pair.anchors = None;
        self.pair.pending = [None; 2];
        self.pair.locked = false;
        self.pair.linked = false;
        self.pair.active = 0;
        self.pair.selected = None;
        self.pair.instances = [None, None];
        for (i, timeline) in self.pair.timelines.iter().enumerate() {
            timeline.update(cx, |panel, cx| {
                panel.sync_session(&self.slot(Some(i)).session, cx)
            });
        }
        self.compute_diff(None, true, cx);
    }
    pub(super) fn swap_pair(&mut self, cx: &mut Context<Self>) {
        self.pair.timelines.swap(0, 1);
        for (i, timeline) in self.pair.timelines.iter().enumerate() {
            timeline.update(cx, |panel, _| panel.side = Some(i));
        }
        self.pair.instances.swap(0, 1);
        self.pair.pending.swap(0, 1);
        self.pair.active = 1 - self.pair.active;
        if let Some(t) = &mut self.pair.anchors {
            t.swap(0, 1);
        }
        if let Some(scope) = &mut self.pair.scope {
            scope.swap(0, 1);
        }
        self.compute_diff(self.pair.scope, false, cx);
    }
    fn compute_diff(&mut self, scope: Option<Bounds>, auto_focus: bool, cx: &mut Context<Self>) {
        let refresh_instances = self.pair.scope != scope || self.pair.locating;
        if refresh_instances {
            self.pair.instances = [None, None];
        }
        self.pair.generation += 1;
        self.pair.invalidate_focus();
        let focus_generation = self.pair.focus_generation;
        self.pair.scope = scope;
        self.pair.rows = Arc::default();
        self.pair.warnings.clear();
        self.pair.loading = self.has_loaded_session && self.comparison.is_some();
        self.notify_compare(cx);
        cx.notify();
        if !self.pair.loading {
            return;
        }
        let head = self.comparison.as_ref().unwrap();
        let summaries = [self.base.markers.clone(), head.markers.clone()];
        let sessions = [self.base.session.clone(), head.session.clone()];
        let generation = self.pair.generation;
        self.pair.warnings = context_warnings(&sessions[0], &sessions[1]);
        let auto_focus = auto_focus && self.pair.warnings.is_empty();
        let task = cx.background_executor().spawn(async move {
            let [base, head] = std::array::from_fn(|i| {
                let range = scope
                    .map(|ranges| ranges[i])
                    .or_else(|| measured_range(&sessions[i], 0));
                if range.is_some() {
                    Arc::new(summarize_markers_in_range(&sessions[i], range, None))
                } else {
                    summaries[i].clone()
                }
            });
            diff_summaries(&base, &head)
        });
        cx.spawn(async move |this, cx| {
            let rows = task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.pair.generation != generation {
                    return;
                }
                ws.pair.rows = Arc::new(rows);
                ws.pair.loading = false;
                // An explicit pick while the background query ran takes precedence.
                if ws.pair.focus_generation == focus_generation {
                    if auto_focus && let Some(key) = ws.automatic_marker() {
                        return ws.focus_pair(key, cx);
                    }
                    if ws.pair.row().is_none() {
                        ws.pair.selected = None;
                        ws.pair.instances = [None, None];
                    } else if refresh_instances && let Some(key) = ws.pair.selected.clone() {
                        // A scoped statistic has a new population, but the reference
                        // points and visible range must stay where the user put them.
                        let reveal = scope.is_none() && !ws.pair.locked;
                        return ws.locate_pair(key, reveal, cx);
                    }
                }
                ws.notify_compare(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn automatic_marker(&self) -> Option<MarkerKey> {
        if self
            .pair
            .row()
            .is_some_and(|row| row.base.is_some() && row.head.is_some())
        {
            self.pair.selected.clone()
        } else {
            best_match(&self.pair.rows, self.pair.metric, self.pair.threshold)
        }
    }
    pub(crate) fn focus_pair(&mut self, key: MarkerKey, cx: &mut Context<Self>) {
        self.locate_pair(key, true, cx)
    }
    fn locate_pair(&mut self, key: MarkerKey, reveal: bool, cx: &mut Context<Self>) {
        let Some(head) = &self.comparison else { return };
        self.pair.invalidate_focus();
        self.status_message = None;
        self.pair.selected = Some(key.clone());
        self.pair.instances = [None, None];
        let Some(row) = self.pair.row() else {
            self.notify_compare(cx);
            return;
        };
        let targets = [row.base, row.head].map(|v| v.map(|s| self.pair.metric.value(s)));
        let sessions = [self.base.session.clone(), head.session.clone()];
        let scope = self.pair.scope;
        let generation = self.pair.focus_generation;
        self.pair.locating = true;
        self.notify_compare(cx);
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            std::array::from_fn(|i| {
                let target = targets[i]?;
                let hit = representative(
                    &sessions[i],
                    key.domain,
                    &key.path,
                    Some(target),
                    scope
                        .map(|s| s[i])
                        .or_else(|| measured_range(&sessions[i], 0)),
                )?;
                SelectedSlice::from_hit(&sessions[i], hit)
            })
        });
        cx.spawn(async move |this, cx| {
            let instances = task.await;
            let _ = this.update(cx, |ws, cx| {
                if ws.pair.focus_generation != generation {
                    return;
                }
                ws.pair.locating = false;
                ws.pair.instances = instances;
                if !ws.pair.locked && ws.pair.scope.is_none() {
                    if let [Some(a), Some(b)] = &ws.pair.instances {
                        if ws.pair.anchors.is_none() {
                            ws.pair.linked = true
                        }
                        ws.pair.anchors = Some([a.start_ns, b.start_ns]);
                    } else {
                        ws.pair.anchors = None;
                        ws.pair.linked = false;
                    }
                }
                if reveal {
                    ws.configure_axes(cx);
                    ws.reveal_pair(cx);
                }
                ws.notify_compare(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn reveal_pair(&self, cx: &mut App) {
        let mut offsets = None::<(i128, i128)>;
        for (i, slice) in self.pair.instances.iter().enumerate() {
            let Some(slice) = slice else { continue };
            self.pair.timelines[i].update(cx, |panel, cx| {
                panel.reveal(&self.slot(Some(i)).session, slice);
                if let Some(anchors) = self.pair.anchors.filter(|_| self.pair.linked) {
                    let lo = slice.start_ns as i128 - anchors[i] as i128;
                    let hi = lo + slice.dur_ns.max(1) as i128;
                    offsets = Some(offsets.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
                } else {
                    panel
                        .viewport
                        .focus_range(slice.start_ns, slice.end_ns(), 0.35);
                }
                cx.notify();
            });
        }
        if let Some((lo, hi)) = offsets
            && let Some(anchors) = self.pair.anchors
        {
            let pad = ((hi - lo) / 3).max(1);
            for (i, t) in anchors.into_iter().enumerate() {
                self.pair.timelines[i].update(cx, |panel, cx| {
                    panel
                        .viewport
                        .set_axis(t as i128 + lo - pad, t as i128 + hi + pad);
                    cx.notify();
                });
            }
        }
    }
    pub(crate) fn pick_pair(
        &mut self,
        side: usize,
        slice: Option<SelectedSlice>,
        cx: &mut Context<Self>,
    ) {
        self.pair.invalidate_focus();
        self.pair.active = side;
        let key = slice.as_ref().map(|s| s.key());
        if key != self.pair.selected {
            self.pair.instances[1 - side] = None
        }
        self.pair.selected = key;
        self.pair.instances[side] = slice;
        self.notify_compare(cx);
        cx.notify();
    }
    pub(crate) fn set_pair_metric(&mut self, metric: Metric, cx: &mut Context<Self>) {
        self.pair.metric = metric;
        if let Some(key) = self.pair.selected.clone() {
            self.focus_pair(key, cx)
        } else {
            self.notify_compare(cx)
        }
    }
    pub(crate) fn set_anchor(&mut self, side: usize, cx: &mut Context<Self>) {
        let Some(slice) = self.pair.instances[side].as_ref() else {
            self.status_message = Some(tf!(
                "ui.pair.select_a_slice_on_to_set_its",
                v = [t!("ui.common.base"), t!("ui.common.head")][side]
            ));
            cx.notify();
            return;
        };
        self.pair.pending[side] = Some(slice.start_ns);
        self.status_message = None;
        if let [Some(a), Some(b)] = self.pair.pending {
            self.pair.pending = [None; 2];
            self.pair.locked = true;
            self.pair.linked = true;
            self.pair.anchors = Some([a, b]);
            self.configure_axes(cx);
            if self.pair.scope.is_some() {
                self.compute_diff(None, false, cx)
            }
        }
        self.notify_compare(cx);
        cx.notify();
    }
    pub(crate) fn toggle_link(&mut self, cx: &mut Context<Self>) {
        if self.pair.anchors.is_none() {
            return;
        }
        self.pair.linked = !self.pair.linked;
        self.configure_axes(cx);
        self.notify_compare(cx);
        cx.notify();
    }
    pub(crate) fn reset_alignment(&mut self, cx: &mut Context<Self>) {
        self.status_message = None;
        self.pair.pending = [None; 2];
        self.pair.locked = false;
        self.pair.anchors = None;
        self.pair.linked = false;
        self.configure_axes(cx);
        if self.pair.scope.is_some() || self.pair.loading {
            self.compute_diff(None, true, cx)
        } else if let Some(key) = self.automatic_marker() {
            self.focus_pair(key, cx)
        } else {
            self.notify_compare(cx)
        }
    }
    pub(crate) fn compare_selection(&mut self, cx: &mut Context<Self>) {
        if self.pair.scope.is_some() {
            self.compute_diff(None, false, cx);
            return;
        }
        let source = self.pair.active;
        let bounds = std::array::from_fn(|i| {
            let session = &self.slot(Some(i)).session;
            (session.start_ns, session.end_ns)
        });
        let range = self.pair.timelines[source]
            .read(cx)
            .viewport
            .measure_range();
        let scope = range
            .zip(self.pair.anchors)
            .and_then(|(r, t)| common_window(bounds, t, source, r));
        if scope.is_none() {
            self.status_message = Some(t!("ui.pair.align_two_slices_and_shift_drag_a").into());
            cx.notify();
            return;
        }
        self.status_message = None;
        self.compute_diff(scope, false, cx);
    }
    pub(super) fn escape_pair(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pair.pending != [None; 2] {
            self.pair.pending = [None; 2]
        } else if self.pair.timelines.iter().any(|t| t.read(cx).has_measure()) {
            for t in &self.pair.timelines {
                t.update(cx, |p, cx| p.clear_measure(cx));
            }
        } else if self.pair.scope.is_some() {
            self.compute_diff(None, false, cx)
        } else if self.pair.selected.is_some() {
            self.pick_pair(self.pair.active, None, cx)
        } else {
            return false;
        }
        self.notify_compare(cx);
        true
    }
}

impl Workspace {
    pub(crate) fn align_slowest_frame(&mut self, cx: &mut Context<Self>) {
        let Some(head) = self.comparison.as_ref() else {
            return;
        };
        // Independent recordings can have different warm-ups and unrelated frame numbers.
        let slowest = |s: &TraceSession| {
            s.frames
                .iter()
                .skip(s.metadata.warmup_frames)
                .max_by_key(|f| f.duration_ns())
                .copied()
        };
        let (Some(base), Some(worst)) = (slowest(&self.base.session), slowest(&head.session))
        else {
            self.status_message = Some(t!("ui.pair.both_captures_need_a_frame_after").into());
            cx.notify();
            return;
        };
        self.pair.invalidate_focus();
        self.pair.anchors = Some([base.start_ns, worst.start_ns]);
        self.pair.locked = true;
        self.pair.linked = true;
        self.pair.pending = [None; 2];
        self.pair.instances = [None, None];
        self.pair.selected = None;
        self.configure_axes(cx);
        let duration = base.duration_ns().max(worst.duration_ns()) as i128;
        for (i, frame) in [base, worst].iter().enumerate() {
            self.pair.timelines[i].update(cx, |panel, cx| {
                let t = frame.start_ns as i128;
                panel
                    .viewport
                    .set_axis(t - duration / 4, t + duration + duration / 4);
                cx.notify();
            });
        }
        self.status_message = Some(tf!(
            "ui.pair.aligned_independent_slowest_frames",
            p0 = base.frame_number,
            p1 = worst.frame_number
        ));
        if self.pair.scope.is_some() {
            self.compute_diff(None, false, cx);
        }
        self.notify_compare(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_is_clipped_to_equal_valid_time_on_both_sides() {
        let bounds = [(100, 200), (990, 1120)];
        let anchors = [140, 1000];
        assert_eq!(
            common_window(bounds, anchors, 0, (100, 190)),
            Some([(130, 190), (990, 1050)])
        );
        assert_eq!(
            common_window(bounds, anchors, 1, (1020, 1120)),
            Some([(160, 200), (1020, 1060)])
        );
        assert_eq!(common_window(bounds, anchors, 0, (100, 130)), None);
    }
}
