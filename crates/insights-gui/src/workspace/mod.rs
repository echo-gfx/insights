//! Window shell, shared actions, session selection and docked workspaces.
use insights_i18n::{t, tf};
mod axis;
mod chrome;
mod commands;
mod docking;
mod evidence;
mod load;
mod pair;
mod search;
mod session_menu;
mod source_evidence;
mod source_stack;
mod sources;
mod toolbar;
mod tools;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::actions::*;
use crate::panels::WorkbenchPanels;
use crate::session::{LoadedSession, format_file_size};
use crate::theme::{ThemePreference, UserPreferences, save_preferences};
use crate::views::{ComparePage, SettingsPage, SettingsSection};
use gpui_kit::base::{Transition, transition};
use gpui_kit::component::command::CommandState;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::theme::{ActiveTheme, Theme};
use gpui_kit::{
    App, Context, Entity, ExternalPaths, FocusHandle, Focusable, IntoElement, Render, Subscription,
    Window, div, prelude::*, px,
};
use insights_model::{TimeAlignment, TimeMapping, TraceSession, TrackDomain, TrackId};
use insights_query::{
    MarkerSummary,
    comparison::{Instance, representative},
    summarize_markers_in_range,
};
use insights_tools::{ToolInstallation, ToolKind, discover_all};

use crate::panels::{SummaryPanel, TimelinePanel};
use crate::views::CompareInspector;
use docking::Layouts;
pub(crate) use load::{ActiveLoad, GpuGaps, SessionSlot};
use pair::PairState;
pub(crate) use search::SearchMatches;
pub(crate) use session_menu::{session_name, slot_path};
pub(crate) use source_stack::SourceStack;
pub(crate) use sources::{SourceId, TimelineTarget};
pub(crate) use tools::{PathSource, ToolAction, ToolComponent, ToolRow};

/// Loads the initial sessions (or empty Welcome state when `source` is `None`)
/// and creates the workspace entity with its panels and views.
pub(crate) fn build_workspace(
    window: &mut Window,
    cx: &mut App,
    source: Option<&Path>,
    compare: Option<&Path>,
    additional: Vec<crate::AdditionalSource>,
    prefs: UserPreferences,
) -> Entity<Workspace> {
    let workspace = cx.new(|cx| {
        Workspace::new(
            WorkspaceInit {
                loaded: LoadedSession::from_session(TraceSession::empty()),
                has_loaded_session: false,
                comparison: None,
                session_path: None,
                prefs,
            },
            window,
            cx,
        )
    });
    workspace.update(cx, |ws, cx| {
        ws.initialize(window, cx);
        if let Some(path) = source {
            ws.load_primary(path.to_owned(), additional, cx);
        }
        if let Some(path) = compare {
            ws.page = AppPage::Compare;
            ws.load_path(path.to_owned(), true, cx);
        }
    });
    workspace
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AppPage {
    Workspace,
    Compare,
    Settings,
}

pub(crate) const GPU_BUBBLE_THRESHOLD_NS: u64 = 100_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MarkerKey {
    pub domain: TrackDomain,
    pub path: Vec<String>,
}

/// Specific slice instance clicked on the timeline or focused from a table.
#[derive(Clone, Debug)]
pub(crate) struct SelectedSlice {
    pub(crate) domain: TrackDomain,
    pub(crate) track_id: TrackId,
    pub(crate) track_name: String,
    pub(crate) depth: u16,
    pub(crate) slice_index: usize,
    pub(crate) name: String,
    pub(crate) start_ns: u64,
    pub(crate) dur_ns: u64,
    pub(crate) sample: bool,
    pub(crate) marker_path: Vec<String>,
}

impl SelectedSlice {
    pub(crate) fn from_hit(session: &TraceSession, hit: Instance) -> Option<Self> {
        let track = session.tracks.iter().find(|t| t.id == hit.track_id)?;
        let slice = track.slice(hit.depth, hit.slice_index)?;
        let name = session.strings.get(slice.name_id)?.to_owned();
        Some(Self {
            domain: track.domain(),
            track_id: hit.track_id,
            track_name: session
                .strings
                .get(track.name_id)
                .unwrap_or(t!("ui.common.track"))
                .to_owned(),
            depth: hit.depth,
            slice_index: hit.slice_index,
            marker_path: session.marker_path(track, hit.depth as usize, hit.slice_index),
            name,
            start_ns: slice.start_ns,
            dur_ns: slice.dur_ns,
            sample: session.is_sample_track(track),
        })
    }
    pub(crate) fn key(&self) -> MarkerKey {
        MarkerKey {
            domain: self.domain,
            path: self.marker_path.clone(),
        }
    }

    pub(crate) fn end_ns(&self) -> u64 {
        self.start_ns.saturating_add(self.dur_ns)
    }

    /// A second duration is useful only when a window cuts a timed event.
    pub(crate) fn clipped_duration(&self, (lo, hi): (u64, u64)) -> Option<u64> {
        let overlap = self.end_ns().min(hi).saturating_sub(self.start_ns.max(lo));
        (!self.sample && overlap < self.dur_ns).then_some(overlap)
    }
}

pub(crate) struct Workspace {
    pub(crate) panels: WorkbenchPanels,
    pub(crate) prefs: UserPreferences,
    pub(crate) base: SessionSlot,
    pub(crate) comparison: Option<SessionSlot>,
    pub(crate) pair: PairState,
    sources: sources::Sources,
    pub(crate) regressions: Entity<SummaryPanel>,
    pub(crate) compare_inspector: Entity<CompareInspector>,
    layouts: Option<Layouts>,
    title_inset: gpui_kit::Pixels,
    command: Entity<CommandState>,
    commands_open: bool,
    load_generation: [u64; load::LOAD_COUNT],
    active_loads: [Option<ActiveLoad>; load::LOAD_COUNT],
    load_failures: [Option<load::LoadFailure>; 2],
    focus_generation: u64,
    search_generation: u64,
    #[cfg(feature = "ui-perf")]
    show_performance: bool,
    /// Discovered vendor tools cached once at startup (updated via Rescan).
    evidence: evidence::EvidenceState,
    pub(crate) bridge_tools: std::rc::Rc<Vec<ToolInstallation>>,
    /// False when started without a trace argument (displays the Welcome screen).
    pub(crate) has_loaded_session: bool,
    /// Optional time range `(start_ns, end_ns)` scoping Summary and Call Tree aggregations.
    pub(crate) active_time_range: Option<(u64, u64)>,
    /// Cached summaries scoped to `active_time_range` (computed on demand).
    pub(crate) scoped_markers: Option<Arc<Vec<MarkerSummary>>>,
    /// Active domain filter (`None` = All, `Some(Gpu)` / `Some(Cpu)`).
    pub(crate) domain_filter: Option<TrackDomain>,
    pub(crate) page: AppPage,
    /// Single-capture selection. The pair owns a separate selection and two instances.
    pub(crate) selection: Option<MarkerKey>,
    /// Specific slice instance metadata when selected from Timeline or focused.
    pub(crate) selected_slice: Option<SelectedSlice>,
    /// Show titles alongside the always-visible sidebar icons.
    sidebar_expanded: bool,
    /// Inline Ctrl+F slice search input state.
    pub(crate) search_input: Entity<InputState>,
    /// Lowercased active slice search query (empty when inactive).
    pub(crate) search_query: String,
    // Interner IDs and timestamps are local to one capture.
    search_matches: Vec<Arc<SearchMatches>>,
    search_task: Option<gpui_kit::Task<()>>,
    pending_search_step: Option<isize>,
    /// Current jump index inside `search_matches`.
    pub(crate) search_cursor: Option<usize>,
    _subscriptions: Vec<Subscription>,
    pub(crate) status_message: Option<String>,
    pending_tp_retries: Vec<load::LoadRequest>,
    pub(crate) downloads: Vec<ToolRow>,
    pub(crate) update_checks: Option<tools::UpdateChecks>,
    pub(crate) cache_stats: insights_tools::cache::CacheStats,
    compare: Entity<ComparePage>,
    settings: Entity<SettingsPage>,
    focus: FocusHandle,
}

pub(super) struct WorkspaceInit {
    pub(super) loaded: LoadedSession,
    pub(super) has_loaded_session: bool,
    pub(super) comparison: Option<SessionSlot>,
    pub(super) session_path: Option<PathBuf>,
    pub(super) prefs: UserPreferences,
}

impl Workspace {
    fn new(init: WorkspaceInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let WorkspaceInit {
            loaded,
            has_loaded_session,
            comparison,
            session_path,
            prefs,
        } = init;
        if prefs.theme == ThemePreference::System {
            Theme::sync_system_appearance(Some(window), cx);
        }
        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.prefs.theme == ThemePreference::System {
                Theme::sync_system_appearance(Some(window), cx);
            }
        });
        let workspace = cx.weak_entity();
        let base = SessionSlot::new(loaded, session_path);
        let panels = WorkbenchPanels::new(workspace.clone(), &base.session, window, cx);
        let pair = PairState::new(&base, comparison.as_ref(), cx);
        let page = if comparison.is_some() {
            AppPage::Compare
        } else {
            AppPage::Workspace
        };
        let bridge_tools = std::rc::Rc::new(discover_all());
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("ui.workspace.search_slices")));
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                // Enter can emit Change again without editing the text. Preserve
                // the pending jump and current results for the same query.
                InputEvent::Change
                    if this.search_input.read(cx).value().trim().to_lowercase()
                        != this.search_query =>
                {
                    this.recompute_search_matches(cx)
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                InputEvent::PressEnter { shift, .. } => {
                    this.step_search(if *shift { -1 } else { 1 }, cx);
                }
                _ => {}
            },
        );
        Self {
            panels,
            prefs,
            base,
            comparison,
            pair,
            sources: Default::default(),
            downloads: ToolRow::scan(&bridge_tools),
            bridge_tools,
            evidence: Default::default(),
            compare_inspector: cx.new(|cx| CompareInspector::new(workspace.clone(), cx)),
            regressions: cx.new(|cx| SummaryPanel::regressions(workspace.clone(), window, cx)),
            layouts: None,
            title_inset: px(0.),
            commands_open: false,
            command: cx.new(|cx| CommandState::new(window, cx)),
            load_generation: [0; load::LOAD_COUNT],
            active_loads: Default::default(),
            load_failures: Default::default(),
            focus_generation: 0,
            search_generation: 0,
            #[cfg(feature = "ui-perf")]
            show_performance: false,
            has_loaded_session,
            active_time_range: None,
            scoped_markers: None,
            domain_filter: None,
            page,
            selection: None,
            selected_slice: None,
            sidebar_expanded: false,
            search_input,
            search_query: String::new(),
            search_task: None,
            pending_search_step: None,
            search_matches: Default::default(),
            search_cursor: None,
            _subscriptions: vec![search_sub, appearance_sub],
            status_message: None,
            pending_tp_retries: Vec::new(),
            update_checks: None,
            cache_stats: insights_tools::cache::decode_cache_stats(),
            compare: cx.new(|cx| ComparePage::new(workspace.clone(), window, cx)),
            settings: cx.new(|cx| SettingsPage::new(workspace, cx)),
            focus: cx.focus_handle(),
        }
    }

    fn initialize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.init_layouts(window, cx);
        self.init_pair(cx);
        self._subscriptions
            .push(Self::subscribe_source(&self.panels.timeline, cx));
        // A dock can disappear via a shortcut, a preset, or a window resize.
        // Restore the closest surviving ancestor only for focus lost inside this workspace.
        self._subscriptions
            .push(cx.on_focus_lost(window, |ws, window, cx| {
                if let Some(target) = window.focus_lost_restore_target(cx)
                    && ws.focus.contains(&target, window)
                {
                    target.focus(window, cx);
                    window.defer(cx, |window, _| window.refresh());
                }
            }));
        self.focus.focus(window, cx);
    }
    pub(crate) fn timeline(&self) -> Entity<TimelinePanel> {
        if self.page == AppPage::Compare && self.comparison.is_some() {
            self.pair.timelines[self.pair.active].clone()
        } else {
            self.source_timeline()
        }
    }

    /// Returns marker summaries for the active scope (time-range clipped if set, otherwise full session).
    pub(crate) fn active_markers(&self) -> Arc<Vec<MarkerSummary>> {
        if self.sources.scope.is_some() {
            self.scoped_markers.clone().unwrap_or_default()
        } else {
            self.active_slot().markers.clone()
        }
    }

    pub(crate) fn clear_time_range(&mut self, cx: &mut Context<Self>) {
        for source in self.source_views() {
            source
                .timeline
                .update(cx, |panel, cx| panel.clear_measure(cx));
        }
        self.set_active_time_range(None, cx);
    }

    /// Scopes Summary and Call Tree aggregations to `range` (or clears the scope when `None`).
    fn set_active_time_range(&mut self, range: Option<(i128, i128)>, cx: &mut Context<Self>) {
        let normalized = range.and_then(|(a, b)| {
            let lo = a.min(b);
            let hi = a.max(b);
            (hi > lo).then_some((lo, hi))
        });
        let mapping = self.active_source().mapping;
        let axis = normalized.map(|(a, b)| (mapping.to_axis(a), mapping.to_axis(b)));
        let owner = axis.map(|_| self.sources.active);
        if self.sources.scope == axis && self.sources.scope_owner == owner {
            return;
        }
        self.sources.scope = axis;
        self.sources.scope_owner = owner;
        if self.sources.filter_search {
            self.sources.filter_search = axis.is_some();
            self.recompute_search_matches(cx);
        }
        self.refresh_source_scope(cx);
    }

    fn refresh_active_scope(&mut self, cx: &mut Context<Self>) {
        let range = self
            .sources
            .scope
            .and_then(|axis| self.active_source().local_range(axis));
        self.active_time_range = range;
        self.scoped_markers = None;
        self.focus_generation += 1;
        if let Some(range) = range {
            let session = self.active_slot().session.clone();
            let task = cx.background_executor().spawn(async move {
                let rows = summarize_markers_in_range(&session, Some(range), None);
                (session, rows)
            });
            cx.spawn(async move |this, cx| {
                let (session, rows) = task.await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.active_time_range == Some(range)
                        && Arc::ptr_eq(&session, &ws.active_slot().session)
                    {
                        ws.scoped_markers = Some(Arc::new(rows));
                        ws.panels.notify_all(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        App::notify(cx, self.panels.inspector.entity_id());
        App::notify(cx, self.panels.stack.entity_id());
        App::notify(cx, self.panels.summary.entity_id());
        App::notify(cx, self.panels.call_tree.entity_id());
        App::notify(cx, self.panels.bottom_up.entity_id());
        cx.notify();
    }

    /// Filters Summary and Call Tree rows by `TrackDomain` (`None` = All).
    pub(crate) fn set_domain_filter(
        &mut self,
        filter: Option<TrackDomain>,
        cx: &mut Context<Self>,
    ) {
        if self.domain_filter == filter {
            return;
        }
        self.domain_filter = filter;
        App::notify(cx, self.panels.summary.entity_id());
        App::notify(cx, self.panels.call_tree.entity_id());
        App::notify(cx, self.panels.bottom_up.entity_id());
        cx.notify();
    }

    /// Switches the visible page and redraws.
    pub(crate) fn navigate(&mut self, page: AppPage, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands_open {
            self.close_commands(window, cx);
        }
        if self.page == AppPage::Settings && page != self.page {
            self.focus.focus(window, cx);
        }
        self.show_page(page, cx);
        cx.notify();
    }

    fn show_page(&mut self, page: AppPage, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            self.focus_generation += 1;
            self.search_cursor = None;
            self.pending_search_step = None;
            if !self.search_query.is_empty() && self.analysis_visible() {
                self.recompute_search_matches(cx);
            }
        }
    }

    fn open_settings(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(AppPage::Settings, window, cx);
        self.settings.update(cx, |page, cx| {
            page.jump_to(section, window, cx);
            cx.notify();
        });
    }

    pub(crate) fn select_marker(&mut self, key: MarkerKey, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = Some(key);
        self.selected_slice = None;
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn select_slice_instance(&mut self, slice: SelectedSlice, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = (!slice.sample).then(|| slice.key());
        self.selected_slice = Some(slice);
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.focus_generation += 1;
        self.selection = None;
        self.selected_slice = None;
        self.panels.notify_all(cx);
        cx.notify();
    }
    pub(crate) fn focus_marker(
        &mut self,
        domain: TrackDomain,
        path: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let key = MarkerKey { domain, path };
        self.select_marker(key.clone(), cx);
        let generation = self.focus_generation;
        let session = self.active_slot().session.clone();
        let range = self.active_time_range;
        let job = cx.background_executor().spawn(async move {
            let hit = representative(&session, domain, &key.path, None, range)?;
            SelectedSlice::from_hit(&session, hit)
        });
        cx.spawn(async move |this, cx| {
            if let Some(slice) = job.await {
                let _ = this.update(cx, |ws, cx| {
                    if ws.focus_generation == generation && ws.active_time_range == range {
                        ws.focus_instance(slice, cx);
                    }
                });
            }
        })
        .detach();
    }
    fn focus_instance(&mut self, slice: SelectedSlice, cx: &mut Context<Self>) {
        self.show_page(AppPage::Workspace, cx);
        self.source_timeline().update(cx, |panel, cx| {
            panel.reveal(&self.active_slot().session, &slice);
            panel.focus_slice(&slice, cx);
        });
        self.select_slice_instance(slice, cx);
    }
    pub(crate) fn focus_slice(
        &mut self,
        track_id: TrackId,
        depth: u16,
        slice_index: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(slice) = SelectedSlice::from_hit(
            &self.active_slot().session,
            Instance {
                track_id,
                depth,
                slice_index,
                start_ns: 0,
            },
        ) {
            self.focus_instance(slice, cx)
        }
    }
    fn analysis_visible(&self) -> bool {
        self.has_loaded_session
            && match self.page {
                AppPage::Workspace => true,
                AppPage::Compare => self.comparison.is_some(),
                AppPage::Settings => false,
            }
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if cx.theme().is_dark() {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        self.update_preferences(|prefs| prefs.theme = next, window, cx);
    }

    fn refresh_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::apply_language(self.prefs.language);
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(t!("ui.workspace.search_slices"), window, cx)
        });
        for table in [&self.panels.summary, &self.regressions] {
            table.update(cx, |panel, cx| panel.refresh_language(window, cx));
        }
        self.evidence.refresh_language(window, cx);
        self.status_message = None;
        cx.refresh_windows();
    }

    fn persist_preferences(&self) {
        if !cfg!(test)
            && let Err(error) = save_preferences(&self.prefs)
        {
            eprintln!("failed to save preferences: {error:#}");
        }
    }

    /// Updates persisted preferences, applies theme changes immediately, and repaints panels.
    pub(crate) fn update_preferences(
        &mut self,
        mutate: impl FnOnce(&mut UserPreferences),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_theme = self.prefs.theme;
        let old_language = self.prefs.language;
        let defaults = (
            self.prefs.default_inspector_open,
            self.prefs.default_bottom_open,
        );
        mutate(&mut self.prefs);
        self.update_panel_defaults(defaults, cx);
        self.prefs.normalize();
        self.persist_preferences();
        if self.prefs.theme != old_theme {
            Theme::change(
                self.prefs.theme.resolve(window.appearance()),
                Some(window),
                cx,
            );
        }
        if self.prefs.language != old_language {
            self.refresh_language(window, cx);
        }
        self.panels.notify_all(cx);
        self.notify_compare(cx);
        App::notify(cx, self.settings.entity_id());
        cx.notify();
    }

    /// Layered Escape dismissal: search → measurement / scoped range → selection.
    pub(crate) fn escape_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands_open {
            self.close_commands(window, cx);
            return;
        }
        if !self.analysis_visible() {
            return;
        }
        if self.page == AppPage::Workspace && self.sources.editor.is_some() {
            self.close_offset(window, cx);
            return;
        }
        if !self.search_query.is_empty() || self.search_filter() == Some(true) {
            self.clear_search(window, cx);
            return;
        }
        if self.page == AppPage::Compare {
            if !self.escape_pair(cx) {
                self.focus.focus(window, cx);
            }
            return;
        }
        let has_measure = self
            .source_views()
            .any(|s| s.timeline.read(cx).has_measure());
        if has_measure || self.sources.scope.is_some() {
            self.clear_time_range(cx);
            return;
        }
        if self.selection.is_some() || self.selected_slice.is_some() {
            self.clear_selection(cx);
            return;
        }
        self.focus.focus(window, cx);
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_expanded = !self.sidebar_expanded;
        cx.notify();
    }

    pub(crate) fn choose_tool_path(&self, kind: ToolKind, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(tf!("ui.workspace.choose", v = kind.display_name()))
                .pick_file()
                .await
            {
                let _ = this.update(cx, |ws, cx| ws.set_tool_path(kind, Some(file.path()), cx));
            }
        })
        .detach();
    }

    pub(crate) fn set_tool_path(
        &mut self,
        kind: ToolKind,
        path: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        match insights_tools::set_path(kind, path) {
            Ok(()) => self.rescan_bridge_tools(cx),
            Err(error) => {
                self.status_message = Some(error.to_string());
                cx.notify();
            }
        }
    }

    pub(crate) fn clear_decode_cache(&mut self, cx: &mut Context<Self>) {
        match insights_tools::cache::clear_decode_caches() {
            Ok(cleared) => {
                self.cache_stats = insights_tools::cache::decode_cache_stats();
                self.status_message = Some(tf!(
                    "ui.settings.cleared_decode_cache",
                    size = format_file_size(cleared.bytes)
                ));
            }
            Err(err) => {
                self.status_message = Some(tf!("ui.settings.failed_clear_decode_cache", err = err));
            }
        }
        App::notify(cx, self.settings.entity_id());
        cx.notify();
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dismiss_stale_inspector(window, cx);
        let window_width = f32::from(window.viewport_size().width);
        let motion = &cx.theme().motion;
        let expansion = transition(
            "activity-rail-expansion",
            if self.sidebar_expanded { 1_f32 } else { 0. },
            Transition::new(motion.duration_normal).easing(motion.easing_move.clone()),
            window,
            cx,
        );
        // Data views keep a stable origin and full contrast during navigation.
        let content = match self.page {
            AppPage::Workspace if !self.has_loaded_session => {
                self.render_welcome(cx).into_any_element()
            }
            AppPage::Compare if !self.has_loaded_session || self.comparison.is_none() => {
                self.compare.clone().into_any_element()
            }
            AppPage::Workspace | AppPage::Compare => self.dock_content(window, cx),
            AppPage::Settings => self.settings.clone().into_any_element(),
        };
        div()
            .id("app-shell")
            .key_context(WORKSPACE_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if let Some(first) = paths.paths().first() {
                    this.load_path(first.clone(), false, cx);
                    if let Some(second) = paths.paths().get(1) {
                        this.load_path(second.clone(), true, cx);
                    }
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenTrace, window, cx| this.open_trace(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenComparison, window, cx| {
                    this.open_trace(true, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &AddSource, _, cx| this.open_sources(cx)))
            .on_action(cx.listener(|this, _: &OpenCompareBase, window, cx| {
                this.open_compare_base(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SwapComparison, _, cx| this.swap_comparison(cx)))
            .on_action(cx.listener(|this, _: &RescanTools, _, cx| this.rescan_bridge_tools(cx)))
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SearchNext, _, cx| this.step_search(1, cx)))
            .on_action(cx.listener(|this, _: &SearchPrev, _, cx| this.step_search(-1, cx)))
            .on_action(
                cx.listener(|this, _: &EscapeDismiss, window, cx| this.escape_dismiss(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleTheme, window, cx| this.toggle_theme(window, cx)),
            )
            .on_action(cx.listener(|this, _: &GoWorkspace, window, cx| {
                this.navigate(AppPage::Workspace, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoCompare, window, cx| {
                this.navigate(AppPage::Compare, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GoSettings, window, cx| {
                this.open_settings(SettingsSection::Preferences, window, cx)
            }))
            .when(self.analysis_visible(), |shell| {
                shell
                    .on_action(cx.listener(|this, _: &ToggleInspector, window, cx| {
                        this.toggle_inspector(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &ToggleBottomDrawer, window, cx| {
                        this.toggle_bottom_drawer(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &TimelineZoomIn, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.zoom(0.7, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelineZoomOut, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.zoom(1.4, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelinePanLeft, _, cx| {
                        this.timeline()
                            .update(cx, |panel, cx| panel.pan_fraction(-0.2, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelinePanRight, _, cx| {
                        this.timeline()
                            .update(cx, |panel, cx| panel.pan_fraction(0.2, cx));
                    }))
                    .on_action(cx.listener(|this, _: &TimelineReset, _, cx| {
                        this.timeline().update(cx, |panel, cx| panel.reset(cx));
                    }))
            })
            .on_action(
                cx.listener(|this, _: &ShowCommands, window, cx| this.open_commands(window, cx)),
            )
            .on_action(cx.listener(|this, action: &WorkbenchCommand, window, cx| {
                this.run_command(*action, window, cx)
            }))
            .child(self.render_toolbar(window, cx))
            .children(
                self.load_failures
                    .iter()
                    .enumerate()
                    .filter_map(|(side, failure)| {
                        failure
                            .as_ref()
                            .map(|failure| self.load_error_bar(side, failure, cx))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .child(self.render_activity_rail(expansion, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .overflow_hidden()
                            .child(content),
                    ),
            )
            .child(self.render_status_bar(window_width, cx))
            .when(self.commands_open, |el| el.child(self.render_commands(cx)))
            .map(|el| {
                #[cfg(feature = "ui-perf")]
                if self.show_performance {
                    return el.child(gpui_fps::fps_monitor(window, cx));
                }
                el
            })
    }
}
