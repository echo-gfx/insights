//! Same-run investigation. Source identity is stable across insertion and
//! removal. Local track/string IDs, bindings and timestamps never leave a slot.
use super::load::{LoadRequest, PreparedLiveSession, SOURCE_LOAD};
use super::*;
use crate::panels::ViewportChanged;
use crate::viewport::DEFAULT_LIVE_WINDOW_NS;
use gpui_kit::ScrollHandle;
use insights_query::window::{
    BoundaryEvent, ClockSensitivity, WindowEvidence, boundary_event, clock_sensitivity,
    inspect_window,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct SourceId(usize);

impl SourceId {
    pub(crate) const PRIMARY: Self = Self(0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TimelineTarget {
    Source(SourceId),
    Compare(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Alignment {
    Primary,
    Relative,
    Calibrated(u64),
    Manual,
}

/// Do not round a nonzero calibration bound to zero in millisecond mode.
pub(super) fn clock_error_label(ns: u64) -> String {
    if ns < 1_000 {
        format!("{ns} ns")
    } else if ns.is_multiple_of(1_000_000) {
        format!("{} ms", ns / 1_000_000)
    } else {
        format!("{} µs", ns as f64 / 1_000.)
    }
}

struct AddedSource {
    id: SourceId,
    slot: SessionSlot,
    timeline: Entity<TimelinePanel>,
    mapping: TimeMapping,
    alignment: Alignment,
    // Dropping a source unsubscribes just that view.
    _subscription: Subscription,
}

pub(super) struct SourceEvidence {
    pub id: SourceId,
    pub window: Option<WindowEvidence>,
    pub sensitivity: Option<ClockSensitivity>,
}

#[derive(Default)]
pub(super) struct Sources {
    added: Vec<AddedSource>,
    // The workspace normally shares Base. Keep a cheap handle to the original
    // recording if the user swaps or replaces Base during an investigation.
    pub(super) retained_primary: Option<SessionSlot>,
    pub(super) active: SourceId,
    pub(super) reference: Option<u64>,
    pub(super) collapsed: HashSet<SourceId>,
    pub(super) editor: Option<super::source_stack::OffsetEditor>,
    pub(super) scroll: ScrollHandle,
    pub(super) scope: Option<(i128, i128)>,
    pub(super) filter_search: bool,
    // Mirroring a selection must never count as a second, independent anchor.
    pub(super) scope_owner: Option<SourceId>,
    pub(super) evidence: Vec<SourceEvidence>,
    pub(super) live_primary_anchor_ns: Option<u64>,
    pub(super) scope_task: Option<gpui_kit::Task<()>>,
    evidence_task: Option<gpui_kit::Task<()>>,
    next_id: usize,
    pub(super) pending: VecDeque<LoadRequest>,
}

#[derive(Clone)]
pub(super) struct SourceView<'a> {
    pub id: SourceId,
    pub slot: &'a SessionSlot,
    pub timeline: &'a Entity<TimelinePanel>,
    pub mapping: TimeMapping,
    pub alignment: Alignment,
}

impl SourceView<'_> {
    pub fn local_range(&self, range: (i128, i128)) -> Option<(u64, u64)> {
        let s = &self.slot.session;
        self.mapping.clip_to_source(range, (s.start_ns, s.end_ns))
    }

    pub fn start_offset(&self) -> i128 {
        self.mapping.to_axis(self.slot.session.start_ns.into())
    }

    /// The frame owner's clock is exact relative to itself. Two calibrated
    /// sources share the primary's origin, so its error cancels out.
    fn clock_error_from(&self, owner: &Self) -> Option<u64> {
        if self.id == owner.id {
            return None;
        }
        match (owner.alignment, self.alignment) {
            (Alignment::Primary, Alignment::Calibrated(error))
            | (Alignment::Calibrated(error), Alignment::Primary) => Some(error),
            (Alignment::Calibrated(_), Alignment::Calibrated(_)) => owner
                .slot
                .session
                .metadata
                .clock_error_ns?
                .checked_add(self.slot.session.metadata.clock_error_ns?),
            _ => None,
        }
    }

    pub fn alignment_label(&self) -> String {
        match self.alignment {
            Alignment::Primary => t!("ui.sources.primary").into(),
            Alignment::Calibrated(error) => {
                tf!("ui.sources.calibrated", error = clock_error_label(error))
            }
            Alignment::Relative => t!("ui.sources.relative").into(),
            Alignment::Manual => t!("ui.sources.manual").into(),
        }
    }
}

fn initial_mapping(primary: &TraceSession, source: &TraceSession) -> (TimeMapping, Alignment) {
    if let Some((map, error)) = TimeMapping::calibrated(primary, source) {
        (map, Alignment::Calibrated(error))
    } else {
        (TimeMapping::new(source.start_ns, 0), Alignment::Relative)
    }
}

fn clock_origin_shift(prev: &TraceSession, next: &TraceSession) -> u64 {
    match (
        prev.metadata.clock_id.as_deref(),
        next.metadata.clock_id.as_deref(),
        prev.metadata.clock_origin_ns,
        next.metadata.clock_origin_ns,
    ) {
        (Some(a), Some(b), Some(old), Some(new)) if a == b && new < old => old - new,
        _ => 0,
    }
}

impl Workspace {
    #[cfg(test)]
    pub(super) fn update_live_primary(&mut self, session: TraceSession, cx: &mut Context<Self>) {
        self.update_live_primary_prepared(PreparedLiveSession::new(session), cx);
    }

    pub(super) fn update_live_primary_prepared(
        &mut self,
        prepared: PreparedLiveSession,
        cx: &mut Context<Self>,
    ) {
        // Freeze the Compare Base snapshot so rolling live updates never mutate or crash Compare.
        if self.comparison.is_some() {
            self.sources
                .retained_primary
                .get_or_insert_with(|| self.base.clone());
        }
        let primary_slot = self
            .sources
            .retained_primary
            .as_mut()
            .unwrap_or(&mut self.base);
        let shift = clock_origin_shift(&primary_slot.session, &prepared.session);
        if let Some(reference) = &mut self.sources.reference {
            *reference = reference.saturating_add(shift);
        }
        let previous_anchor = self
            .sources
            .live_primary_anchor_ns
            .unwrap_or(primary_slot.session.start_ns);
        // Keep the shared axis origin fixed as the rolling window advances or rebases earlier.
        let anchor = self
            .sources
            .live_primary_anchor_ns
            .map_or(prepared.session.start_ns, |a| a.saturating_add(shift));
        self.sources.live_primary_anchor_ns = Some(anchor);
        primary_slot.install_prepared_live_session(prepared);
        let session = primary_slot.session.clone();
        self.panels
            .timeline
            .update(cx, |panel, cx| panel.sync_live_session(&session, cx));
        self.has_loaded_session = true;
        self.relocate_live_selection(SourceId::PRIMARY, &session, shift);
        self.sync_live_axes(i128::from(anchor) - i128::from(previous_anchor), cx);
        self.live_session_changed(SourceId::PRIMARY, cx);
    }

    #[cfg(test)]
    pub(super) fn add_live_source(
        &mut self,
        session: TraceSession,
        cx: &mut Context<Self>,
    ) -> SourceId {
        self.add_live_prepared_source(PreparedLiveSession::new(session), cx)
    }

    pub(super) fn add_live_prepared_source(
        &mut self,
        prepared: PreparedLiveSession,
        cx: &mut Context<Self>,
    ) -> SourceId {
        let id = self.push_source(prepared.into_slot(), None, cx);
        self.sync_live_axes(0, cx);
        self.live_session_changed(id, cx);
        App::notify(cx, self.settings.entity_id());
        App::notify(cx, self.panels.stack.entity_id());
        id
    }

    #[cfg(test)]
    pub(super) fn update_live_source(
        &mut self,
        id: SourceId,
        session: TraceSession,
        cx: &mut Context<Self>,
    ) {
        self.update_live_source_prepared(id, PreparedLiveSession::new(session), cx);
    }

    pub(super) fn update_live_source_prepared(
        &mut self,
        id: SourceId,
        prepared: PreparedLiveSession,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.sources.added.iter_mut().find(|source| source.id == id) else {
            return;
        };
        let shift = clock_origin_shift(&source.slot.session, &prepared.session);
        if shift > 0 {
            source.mapping = source.mapping.shift_source(shift);
        }
        // Rolling windows advance their local start. Keep the source's original axis mapping.
        source.slot.install_prepared_live_session(prepared);
        let slot_session = source.slot.session.clone();
        source
            .timeline
            .update(cx, |panel, cx| panel.sync_live_session(&slot_session, cx));
        self.relocate_live_selection(id, &slot_session, shift);
        self.sync_live_axes(0, cx);
        self.live_session_changed(id, cx);
    }

    fn sync_live_axes(&self, shift: i128, cx: &mut App) {
        let now = Instant::now();
        let recent = self.source_views().filter_map(|source| {
            let last = source.slot.last_live_progress?;
            if now.duration_since(last) > Duration::from_nanos(DEFAULT_LIVE_WINDOW_NS)
                || self.sources.collapsed.contains(&source.id)
            {
                return None;
            }
            Some(source.mapping.to_axis(source.slot.session.end_ns.into()))
        });
        axis::sync_live(self.source_axes(), shift, recent, cx);
    }

    fn relocate_live_selection(&mut self, id: SourceId, session: &TraceSession, shift: u64) {
        if self.sources.active != id {
            return;
        }
        let Some(prev) = self.selected_slice.take() else {
            return;
        };
        let relocated = SelectedSlice::relocate(session, &prev, shift);
        if relocated.is_none() && self.selection.as_ref() == Some(&prev.key()) {
            self.selection = None;
        }
        self.selected_slice = relocated;
    }

    fn live_session_changed(&mut self, id: SourceId, cx: &mut Context<Self>) {
        if self.sources.scope.is_some() {
            self.refresh_source_evidence(Some(id), cx);
        }
        if self.sources.active == id {
            if self.sources.scope.is_some() {
                self.update_scope_analysis(true, cx);
                return;
            }
            self.notify_analysis(cx);
        }
        cx.notify();
    }

    pub(crate) fn primary_slot(&self) -> &SessionSlot {
        self.sources.retained_primary.as_ref().unwrap_or(&self.base)
    }

    pub(crate) fn has_sources(&self) -> bool {
        !self.sources.added.is_empty()
    }

    pub(super) fn primary_mapping(&self) -> TimeMapping {
        TimeMapping::new(
            self.sources
                .live_primary_anchor_ns
                .unwrap_or(self.primary_slot().session.start_ns),
            0,
        )
    }

    pub(super) fn source_views(&self) -> impl Iterator<Item = SourceView<'_>> + Clone {
        let slot = self.primary_slot();
        std::iter::once(SourceView {
            id: SourceId::PRIMARY,
            slot,
            timeline: &self.panels.timeline,
            mapping: self.primary_mapping(),
            alignment: Alignment::Primary,
        })
        .chain(self.sources.added.iter().map(|source| SourceView {
            id: source.id,
            slot: &source.slot,
            timeline: &source.timeline,
            mapping: source.mapping,
            alignment: source.alignment,
        }))
    }

    pub(crate) fn workspace_slots(&self) -> impl Iterator<Item = &SessionSlot> {
        self.source_views().map(|s| s.slot)
    }

    pub(super) fn active_source(&self) -> SourceView<'_> {
        self.source_views()
            .find(|s| s.id == self.sources.active)
            .expect("active source is loaded")
    }

    pub(crate) fn active_slot(&self) -> &SessionSlot {
        self.active_source().slot
    }

    pub(super) fn all_slots_mut(&mut self) -> impl Iterator<Item = &mut SessionSlot> {
        std::iter::once(&mut self.base)
            .chain(self.comparison.iter_mut())
            .chain(self.sources.retained_primary.iter_mut())
            .chain(self.sources.added.iter_mut().map(|s| &mut s.slot))
    }

    #[cfg(test)]
    pub(super) fn active_slot_mut(&mut self) -> &mut SessionSlot {
        if self.sources.active == SourceId::PRIMARY {
            self.sources
                .retained_primary
                .as_mut()
                .unwrap_or(&mut self.base)
        } else {
            &mut self
                .sources
                .added
                .iter_mut()
                .find(|s| s.id == self.sources.active)
                .expect("active source is loaded")
                .slot
        }
    }

    pub(crate) fn shared_origin(&self) -> Option<i128> {
        self.has_sources()
            .then(|| self.active_source().mapping.from_axis(0))
    }

    pub(crate) fn source_timeline(&self) -> Entity<TimelinePanel> {
        self.active_source().timeline.clone()
    }

    pub(crate) fn timeline_slot(&self, target: TimelineTarget) -> Option<&SessionSlot> {
        match target {
            TimelineTarget::Source(id) => self.source_views().find(|s| s.id == id).map(|s| s.slot),
            TimelineTarget::Compare(0) => Some(&self.base),
            TimelineTarget::Compare(1) => self.comparison.as_ref(),
            TimelineTarget::Compare(_) => None,
        }
    }

    pub(crate) fn timeline_origin(&self, target: TimelineTarget) -> Option<i128> {
        match target {
            TimelineTarget::Source(id) => self
                .source_views()
                .find(|s| s.id == id)
                .map(|s| s.mapping.from_axis(0)),
            TimelineTarget::Compare(i) => self.pair.anchors.map(|a| i128::from(a[i])),
        }
    }

    /// Position of an explicitly chosen reference in this panel's local
    /// coordinates. The guide may cross an empty margin on another source.
    pub(crate) fn timeline_reference(&self, target: TimelineTarget) -> Option<i128> {
        match target {
            TimelineTarget::Source(id) => {
                let reference = self.sources.reference?;
                let target = self.source_views().find(|s| s.id == id)?;
                Some(
                    self.primary_mapping()
                        .map_to(target.mapping, reference.into()),
                )
            }
            TimelineTarget::Compare(side) => {
                if self.pair.pending.iter().any(Option::is_some) {
                    self.pair.pending[side].map(i128::from)
                } else {
                    self.pair
                        .anchors
                        .filter(|_| self.pair.locked)
                        .map(|anchors| i128::from(anchors[side]))
                }
            }
        }
    }

    pub(crate) fn source_active(&self, id: SourceId) -> bool {
        self.sources.active == id
    }

    pub(super) fn retained_primary(&self) -> bool {
        self.sources.retained_primary.is_some()
    }

    pub(super) fn retain_primary(&mut self) -> bool {
        if self.has_sources()
            || self.active_loads[SOURCE_LOAD].is_some()
            || self.sources.retained_primary.is_some()
            || self.live.is_some()
        {
            self.sources
                .retained_primary
                .get_or_insert_with(|| self.base.clone());
            true
        } else {
            false
        }
    }

    pub(super) fn reset_sources(&mut self) {
        self.clear_source_loads();
        self.sources = Sources {
            next_id: self.sources.next_id,
            ..Default::default()
        };
    }

    pub(super) fn subscribe_source(
        timeline: &Entity<TimelinePanel>,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe(timeline, |ws, panel, event: &ViewportChanged, cx| {
            if !ws.has_sources() {
                return;
            }
            let TimelineTarget::Source(id) = panel.read(cx).target else {
                return;
            };
            let Some(index) = ws.source_views().position(|s| s.id == id) else {
                return;
            };
            if event.activate {
                ws.activate_source(id, cx);
            }
            axis::mirror(ws.source_axes(), index, true, cx);
        })
    }

    fn source_axes(&self) -> impl Iterator<Item = axis::Entry<'_>> + Clone {
        self.source_views().map(|s| (s.timeline, s.mapping))
    }

    pub(super) fn install_source(
        &mut self,
        slot: SessionSlot,
        offset_ns: Option<i64>,
        replace: Option<SourceId>,
        cx: &mut Context<Self>,
    ) {
        if replace == Some(SourceId::PRIMARY) {
            self.clear_live();
            self.sources.live_primary_anchor_ns = None;
            let previous = self.primary_slot().session.clone();
            self.sources.reference = None;
            self.sources.editor = None;
            for source in &mut self.sources.added {
                if source.alignment != Alignment::Manual {
                    (source.mapping, source.alignment) =
                        initial_mapping(&slot.session, &source.slot.session);
                }
            }
            self.panels
                .timeline
                .update(cx, |p, cx| p.sync_session(&slot.session, cx));
            if Arc::ptr_eq(&self.base.session, &previous) {
                self.base = slot.clone();
                self.reset_comparison(cx);
            }
            if self.sources.retained_primary.is_some() {
                self.sources.retained_primary = Some(slot);
            }
            self.clear_time_range(cx);
            self.clear_selection(cx);
            self.evidence.reset();
        } else if let Some(id) = replace {
            let primary = self.primary_slot().session.clone();
            let Some(source) = self.sources.added.iter_mut().find(|s| s.id == id) else {
                return;
            };
            source
                .timeline
                .update(cx, |p, cx| p.sync_session(&slot.session, cx));
            if source.alignment == Alignment::Manual {
                let offset = source.mapping.to_axis(source.slot.session.start_ns.into());
                source.mapping = TimeMapping::new(slot.session.start_ns, offset);
            } else {
                (source.mapping, source.alignment) = initial_mapping(&primary, &slot.session);
            }
            source.slot = slot;
            if self.source_active(id) {
                self.clear_selection(cx);
                self.evidence.reset();
            }
        } else {
            self.push_source(slot, offset_ns, cx);
        }
        self.sources_changed(cx);
    }

    fn push_source(
        &mut self,
        slot: SessionSlot,
        offset_ns: Option<i64>,
        cx: &mut Context<Self>,
    ) -> SourceId {
        self.sources.next_id += 1;
        let id = SourceId(self.sources.next_id);
        let (mapping, alignment) = match offset_ns {
            Some(offset) => (
                TimeMapping::new(slot.session.start_ns, i128::from(offset)),
                Alignment::Manual,
            ),
            None => initial_mapping(&self.primary_slot().session, &slot.session),
        };
        let workspace = cx.weak_entity();
        // Off-screen rows may not be painted until scrolled into the stack.
        // Give them the current lane width for accurate navigation meanwhile.
        let width = self.panels.timeline.read(cx).viewport.width_px();
        let timeline = cx.new(|cx| {
            let mut panel = TimelinePanel::new(workspace, &slot.session, cx);
            panel.target = TimelineTarget::Source(id);
            panel.viewport.set_width(width);
            panel.counters_collapsed = !slot.session.tracks.is_empty();
            panel
        });
        let subscription = Self::subscribe_source(&timeline, cx);
        self.sources.added.push(AddedSource {
            id,
            slot,
            timeline,
            mapping,
            alignment,
            _subscription: subscription,
        });
        id
    }

    pub(super) fn remove_source(&mut self, id: SourceId, cx: &mut Context<Self>) {
        let Some(index) = self.sources.added.iter().position(|s| s.id == id) else {
            return;
        };
        if self.source_active(id) {
            self.activate_source(SourceId::PRIMARY, cx);
        }
        self.forget_source_reload(id, cx);
        self.sources.added.remove(index);
        if self
            .sources
            .editor
            .as_ref()
            .is_some_and(|edit| edit.source == id)
        {
            self.sources.editor = None;
        }
        self.sources.collapsed.remove(&id);
        if self.sources.scope_owner == Some(id) {
            self.sources.scope_owner = None;
        }
        if !self.has_sources() {
            if self.scope_uncovered() {
                self.clear_time_range(cx);
            }
            self.sources.reference = None;
            self.sources.collapsed.clear();
        }
        self.sources_changed(cx);
    }

    fn sources_changed(&mut self, cx: &mut Context<Self>) {
        self.reconfigure_sources(cx);
        self.recompute_search_matches(cx);
        App::notify(cx, self.settings.entity_id());
    }

    fn reconfigure_sources(&mut self, cx: &mut Context<Self>) {
        // Keep the primary's current window fixed when adding or shifting a
        // recording. Reapply the committed scope even after a panel reload.
        axis::configure(self.source_axes(), 0, self.has_sources(), cx);
        self.refresh_source_scope(cx);
        self.panels.notify_all(cx);
        cx.notify();
    }

    pub(crate) fn activate_source(&mut self, id: SourceId, cx: &mut Context<Self>) -> bool {
        if self.source_active(id) {
            return true;
        }
        if !self.source_views().any(|s| s.id == id) {
            return false;
        }
        self.sources.active = id;
        self.evidence.reset();
        self.clear_selection(cx);
        self.refresh_active_scope(cx);
        true
    }

    pub(super) fn show_source(&mut self, id: SourceId, cx: &mut Context<Self>) {
        if self.activate_source(id, cx) {
            self.sources.collapsed.remove(&id);
            if let Some(index) = self.source_views().position(|s| s.id == id) {
                self.sources.scroll.scroll_to_item(index);
            }
            App::notify(cx, self.panels.stack.entity_id());
        }
    }

    /// Use a selected instant, or the start of an explicitly scoped frame or
    /// measurement. Never infer an anchor from matching marker names.
    pub(super) fn source_anchor(&self, id: SourceId) -> Option<u64> {
        if !self.source_active(id) {
            return None;
        }
        self.selected_slice
            .as_ref()
            .map(|s| s.start_ns)
            .or_else(|| {
                self.active_time_range
                    .filter(|(lo, _)| {
                        self.sources.scope_owner == Some(id)
                            && self.sources.scope.is_some_and(|axis| {
                                self.active_source().mapping.to_axis((*lo).into()) == axis.0
                            })
                    })
                    .map(|r| r.0)
            })
    }

    pub(super) fn anchor_source(&mut self, id: SourceId, cx: &mut Context<Self>) {
        let Some(local) = self.source_anchor(id) else {
            return;
        };
        if id == SourceId::PRIMARY {
            self.pin_reference(Some(local), cx);
            return;
        }
        let Some(reference) = self.sources.reference else {
            return;
        };
        let axis = self.primary_mapping().to_axis(reference.into());
        self.set_source_mapping(id, TimeMapping::new(local, axis), Alignment::Manual, cx);
        axis::reveal(self.source_axes(), axis, cx);
    }

    fn pin_reference(&mut self, reference: Option<u64>, cx: &mut Context<Self>) {
        self.sources.reference = reference;
        for source in self.source_views() {
            App::notify(cx, source.timeline.entity_id());
        }
        App::notify(cx, self.panels.stack.entity_id());
        cx.notify();
    }

    pub(super) fn show_reference(&self, cx: &mut App) {
        if let Some(reference) = self.sources.reference {
            let axis = self.primary_mapping().to_axis(reference.into());
            axis::center_on(self.source_axes(), axis, cx);
        }
    }

    pub(super) fn reset_source_alignment(&mut self, id: SourceId, cx: &mut Context<Self>) {
        if id == SourceId::PRIMARY {
            self.pin_reference(None, cx);
        } else if let Some(slot) = self.timeline_slot(TimelineTarget::Source(id)) {
            let (map, kind) = initial_mapping(&self.primary_slot().session, &slot.session);
            self.set_source_mapping(id, map, kind, cx);
        }
    }

    pub(super) fn set_source_mapping(
        &mut self,
        id: SourceId,
        mapping: TimeMapping,
        kind: Alignment,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.sources.added.iter_mut().find(|s| s.id == id) else {
            return;
        };
        if source.mapping != mapping && self.sources.scope_owner == Some(id) {
            self.sources.scope_owner = None;
        }
        source.mapping = mapping;
        source.alignment = kind;
        if self.sources.filter_search {
            self.recompute_search_matches(cx);
        }
        self.reconfigure_sources(cx);
    }

    pub(crate) fn commit_measure(
        &mut self,
        id: SourceId,
        range: Option<(i128, i128)>,
        cx: &mut Context<Self>,
    ) {
        if self.activate_source(id, cx) {
            if range.is_some() && self.show_window_evidence() {
                self.clear_selection(cx);
            }
            self.set_active_time_range(range, cx);
        }
    }

    pub(crate) fn focus_timeline_frame(
        &mut self,
        target: TimelineTarget,
        range: (u64, u64),
        cx: &mut Context<Self>,
    ) {
        match target {
            TimelineTarget::Compare(i) => self.focus_debug_frame(Some(i), range, cx),
            TimelineTarget::Source(id) if self.activate_source(id, cx) => {
                self.focus_debug_frame(None, range, cx)
            }
            _ => {}
        }
    }

    pub(crate) fn scope_uncovered(&self) -> bool {
        self.sources.scope.is_some() && self.active_time_range.is_none()
    }

    pub(crate) fn clipped_duration(&self) -> Option<u64> {
        self.sources.scope?;
        self.selected_slice
            .as_ref()?
            .clipped_duration(self.active_time_range.unwrap_or_default())
    }

    /// A frame belongs to the recording where it was selected. An aligned
    /// interval on another source does not acquire the original frame ID.
    pub(super) fn scope_frame(&self) -> Option<(SourceId, u64)> {
        let owner = self.sources.scope_owner?;
        let source = self.source_views().find(|s| s.id == owner)?;
        let scope = self.sources.scope?;
        let (lo, hi) = source.local_range(scope)?;
        if (
            source.mapping.to_axis(lo.into()),
            source.mapping.to_axis(hi.into()),
        ) != scope
        {
            return None;
        }
        let frames = &source.slot.session.frames;
        let frame = frames.get(frames.partition_point(|f| f.start_ns < lo))?;
        (frame.start_ns == lo && frame.end_ns == hi).then_some((owner, frame.frame_number))
    }

    pub(crate) fn show_window_evidence(&self) -> bool {
        self.has_sources()
            || self.primary_slot().session.source_format == insights_model::SourceFormat::Jfr
    }

    pub(super) fn evidence_scope(&self) -> Option<(i128, i128)> {
        self.sources.scope.filter(|_| self.show_window_evidence())
    }

    pub(super) fn selected_boundary_event(&self) -> Option<BoundaryEvent> {
        let scope = self.sources.scope?;
        let slice = self.selected_slice.as_ref()?;
        let owner = self
            .source_views()
            .find(|s| Some(s.id) == self.sources.scope_owner)?;
        let source = self.active_source();
        let error = source.clock_error_from(&owner)?;
        let start = source.mapping.to_axis(slice.start_ns.into());
        boundary_event(scope, start, slice.dur_ns, error)
    }

    pub(super) fn refresh_source_scope(&mut self, cx: &mut Context<Self>) {
        self.refresh_active_scope(cx);
        self.refresh_source_evidence(None, cx);
    }

    fn refresh_source_evidence(&mut self, changed: Option<SourceId>, cx: &mut Context<Self>) {
        // An unchanged source still has valid local slice indices. Drop
        // only the replaced source while its new evidence is computed.
        self.sources
            .evidence
            .retain(|row| changed.is_some_and(|id| row.id != id));
        self.sources.evidence_task.take();
        let Some(axis) = self.evidence_scope() else {
            return;
        };
        let owner = self
            .source_views()
            .find(|s| Some(s.id) == self.sources.scope_owner);
        let requests = self
            .source_views()
            .filter(|s| !self.sources.evidence.iter().any(|row| row.id == s.id))
            .map(|s| {
                let error = owner.as_ref().and_then(|o| s.clock_error_from(o));
                (s.id, s.slot.session.clone(), s.mapping, error)
            })
            .collect::<Vec<_>>();
        let job = cx.background_executor().spawn(async move {
            requests
                .into_iter()
                .map(|(id, session, mapping, error)| {
                    let range = mapping.clip_to_source(axis, (session.start_ns, session.end_ns));
                    let sensitivity = error.and_then(|error| {
                        let local = (mapping.from_axis(axis.0), mapping.from_axis(axis.1));
                        clock_sensitivity(&session, local, error)
                    });
                    SourceEvidence {
                        id,
                        window: range.map(|range| inspect_window(&session, range)),
                        sensitivity,
                    }
                })
                .collect::<Vec<_>>()
        });
        self.sources.evidence_task = Some(cx.spawn(async move |this, cx| {
            let evidence = job.await;
            let _ = this.update(cx, |ws, cx| {
                ws.sources.evidence.extend(evidence);
                ws.sources.evidence.sort_by_key(|row| row.id.0);
                App::notify(cx, ws.panels.inspector.entity_id());
                App::notify(cx, ws.panels.stack.entity_id());
                cx.notify();
            });
        }));
    }

    pub(super) fn reveal_evidence(&mut self, id: SourceId, hit: Instance, cx: &mut Context<Self>) {
        let Some(slot) = self.timeline_slot(TimelineTarget::Source(id)) else {
            return;
        };
        let Some(slice) = SelectedSlice::from_hit(&slot.session, hit) else {
            return;
        };
        self.show_source(id, cx);
        let source = self.active_source();
        source.timeline.update(cx, |p, cx| {
            p.reveal(&source.slot.session, &slice);
            // The recording may only cover a fraction of the selected frame.
            // Keep the original shared window in view, including blank margins.
            p.focus_measure(cx);
        });
        self.select_slice_instance(slice, cx);
    }
}
