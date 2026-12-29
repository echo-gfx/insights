//! Workbench panels hosted inside the resizable 3-zone layout and shared analysis scope.

use insights_i18n::{t, tf, tr};
mod bottom_up;
pub(crate) mod inspector;
mod profile_tree;
mod sessions;
mod summary;
mod timeline;

pub(crate) use bottom_up::BottomUpPanel;
pub(crate) use inspector::InspectorPanel;
pub(crate) use sessions::SessionsPanel;
pub(crate) use summary::SummaryPanel;
pub(crate) use timeline::{TimelinePanel, ViewportChanged};

use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    AnyElement, App, ClickEvent, Entity, IntoElement, WeakEntity, Window, div, prelude::*, px,
};

use insights_model::TraceSession;

use crate::workspace::{SourceStack, Workspace};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum AnalysisMode {
    #[default]
    Automatic,
    Timed,
    Samples,
}

impl AnalysisMode {
    fn selects_samples(
        self,
        has_samples: bool,
        domain_filter: Option<insights_model::TrackDomain>,
    ) -> bool {
        has_samples
            && domain_filter.is_none_or(|domain| domain == insights_model::TrackDomain::Cpu)
            && self != Self::Timed
    }
}

pub(crate) struct AnalysisSourceSwitch {
    pub(crate) samples_selected: bool,
    pub(crate) element: Option<AnyElement>,
}

pub(crate) fn analysis_source_switch(
    mode: AnalysisMode,
    has_samples: bool,
    domain_filter: Option<insights_model::TrackDomain>,
    on_timed: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_samples: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnalysisSourceSwitch {
    use gpui_kit::component::button::{Button, ButtonVariants};
    use gpui_kit::component::{Disableable, Selectable, Sizable};

    let samples_supported =
        domain_filter.is_none_or(|domain| domain == insights_model::TrackDomain::Cpu);
    let samples_selected = mode.selects_samples(has_samples, domain_filter);
    if !has_samples {
        return AnalysisSourceSwitch {
            samples_selected: false,
            element: None,
        };
    }

    let timed = Button::new("analysis-source-timed")
        .ghost()
        .xsmall()
        .selected(!samples_selected)
        .aria_selected(!samples_selected)
        .label(t!("ui.analysis.timed_events"))
        .on_click(on_timed);
    let samples = Button::new("analysis-source-samples")
        .ghost()
        .xsmall()
        .selected(samples_selected)
        .aria_selected(samples_selected)
        .disabled(!samples_supported)
        .label(t!("ui.analysis.samples"))
        .on_click(on_samples);

    AnalysisSourceSwitch {
        samples_selected,
        element: Some(
            div()
                .debug_selector(|| "analysis-source-switch".to_owned())
                .h(px(28.))
                .w_full()
                .flex_shrink_0()
                .px_3()
                .flex()
                .items_center()
                .justify_end()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(timed)
                        .child(samples),
                )
                .into_any_element(),
        ),
    }
}

pub(crate) fn analysis_pending(
    workspace: &WeakEntity<Workspace>,
    source_switch: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(cx.theme().table)
        .children(analysis_scope(workspace, cx))
        .when_some(source_switch, |this, switch| this.child(switch))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .p_4()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("ui.common.computing_statistics")),
        )
        .into_any_element()
}

/// Handles to the workbench panel entities so the workspace can forward
/// actions (zoom, pan, focus-on-slice) and repaints without rebuilding layout.
pub(crate) struct WorkbenchPanels {
    pub timeline: Entity<TimelinePanel>,
    pub stack: Entity<SourceStack>,
    pub summary: Entity<SummaryPanel>,
    pub call_tree: Entity<SessionsPanel>,
    pub bottom_up: Entity<BottomUpPanel>,
    pub inspector: Entity<InspectorPanel>,
}

impl WorkbenchPanels {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        session: &TraceSession,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self {
            stack: cx.new(|_| SourceStack(workspace.clone())),
            timeline: cx.new(|cx| TimelinePanel::new(workspace.clone(), session, cx)),
            summary: cx.new(|cx| SummaryPanel::new(workspace.clone(), window, cx)),
            call_tree: cx.new(|cx| SessionsPanel::new(workspace.clone(), cx)),
            bottom_up: cx.new(|cx| BottomUpPanel::new(workspace.clone(), cx)),
            inspector: cx.new(|cx| InspectorPanel::new(workspace, cx)),
        }
    }

    /// Repaints every panel after shared workspace state changed.
    pub(crate) fn notify_all(&self, cx: &mut App) {
        App::notify(cx, self.call_tree.entity_id());
        App::notify(cx, self.bottom_up.entity_id());
        App::notify(cx, self.timeline.entity_id());
        App::notify(cx, self.stack.entity_id());
        App::notify(cx, self.summary.entity_id());
        App::notify(cx, self.inspector.entity_id());
    }
}

/// Selects a marker and zooms the timeline viewport onto its slowest instance.
pub(crate) fn focus_marker(
    workspace: &WeakEntity<Workspace>,
    domain: insights_model::TrackDomain,
    path: Vec<String>,
    cx: &mut App,
) {
    let _ = workspace.update(cx, |ws, cx| ws.focus_marker(domain, path, cx));
}

pub(crate) fn focus_sample_timestamp(
    workspace: &WeakEntity<Workspace>,
    timestamp_ns: u64,
    cx: &mut App,
) {
    let _ = workspace.update(cx, |ws, cx| ws.focus_sample_timestamp(timestamp_ns, cx));
}

/// Keep the shared scope visible even when Summary is in a different tab group.
fn analysis_scope(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<AnyElement> {
    use gpui_kit::component::{
        Sizable,
        button::{Button, ButtonVariants},
        theme::ActiveTheme,
    };
    let (range, uncovered, filter, unit, loading) = workspace
        .read_with(cx, |ws, _| {
            (
                ws.active_time_range,
                ws.scope_uncovered(),
                ws.domain_filter,
                ws.prefs.time_unit,
                ws.active_time_range.is_some() && ws.scoped_analysis.is_none(),
            )
        })
        .ok()?;
    if range.is_none() && !uncovered && filter.is_none() {
        return None;
    }
    let range_label = if uncovered {
        Some(t!("ui.sources.no_coverage").to_owned())
    } else {
        range.map(|(start, end)| {
            let duration = crate::session::format_duration((end - start) as f64, unit);
            tf!("ui.mod.range_x", duration = duration)
        })
    };
    let clear_range = workspace.clone();
    let clear_domain = workspace.clone();
    Some(
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(28.))
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when_some(range_label, move |el, label| {
                el.child(Button::new("clear-range").xsmall().label(label).on_click(
                    move |_, _, cx| {
                        let _ = clear_range.update(cx, |ws, cx| ws.clear_time_range(cx));
                    },
                ))
            })
            .when_some(filter, move |el, domain| {
                el.child(
                    Button::new("clear-domain")
                        .xsmall()
                        .ghost()
                        .label(format!("{} ×", tr(domain.label())))
                        .on_click(move |_, _, cx| {
                            let _ =
                                clear_domain.update(cx, |ws, cx| ws.set_domain_filter(None, cx));
                        }),
                )
            })
            .when(loading, |el| el.child(t!("ui.common.computing_statistics")))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::AnalysisMode;
    use insights_model::TrackDomain;

    #[test]
    fn sample_mode_defaults_to_samples_and_respects_timed_domain_filters() {
        assert!(AnalysisMode::Automatic.selects_samples(true, None));
        assert!(!AnalysisMode::Timed.selects_samples(true, None));
        assert!(AnalysisMode::Samples.selects_samples(true, Some(TrackDomain::Cpu)));
        assert!(!AnalysisMode::Samples.selects_samples(true, Some(TrackDomain::Gpu)));
        assert!(!AnalysisMode::Automatic.selects_samples(false, None));
    }
}
