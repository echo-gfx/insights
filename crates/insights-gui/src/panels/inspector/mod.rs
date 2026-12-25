//! Right resizable Inspector pane: shows selected slice instance + marker
//! aggregates when a slice/marker is active, or Session Overview (frame budget
//! KPI, trace info, device details, and linked captures) when empty.

mod overview;
mod selection;

use gpui_kit::assets::IconName;
use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    App, Context, FocusHandle, Focusable, IntoElement, Render, WeakEntity, Window, div, prelude::*,
};
use insights_i18n::t;
use insights_model::TraceSession;

use crate::style::{self, panel_label};
use crate::workspace::Workspace;

pub(crate) struct InspectorPanel {
    pub(super) workspace: WeakEntity<Workspace>,
    pub(super) analysis: Option<(
        std::sync::Weak<TraceSession>,
        u64,
        insights_query::analysis::Analysis,
    )>,
    pub(super) analyzing: bool,
    focus: FocusHandle,
}

impl InspectorPanel {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            analysis: None,
            analyzing: false,
            focus: cx.focus_handle(),
        }
    }
}

impl Focusable for InspectorPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for InspectorPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = style::ChromeStyle::panel_theme(cx.theme());
        let Ok((
            session,
            frame_stats,
            gpu_bubbles,
            selection,
            selected_slice,
            markers,
            linked_section,
            time_unit,
            target_fps,
            budget_ns,
        )) = self.workspace.read_with(cx, |ws, _| {
            (
                ws.base.session.clone(),
                ws.base.frame_stats.clone(),
                ws.base.gpu_bubbles.clone(),
                ws.selection.clone(),
                ws.selected_slice.clone(),
                ws.active_markers(),
                ws.evidence_panel(&self.workspace, None, &theme, cx),
                ws.prefs.time_unit,
                ws.prefs.target_fps,
                ws.prefs.frame_budget_ns(),
            )
        })
        else {
            return div().into_any_element();
        };

        let selected_marker = selection.as_ref().and_then(|path| {
            markers
                .iter()
                .find(|marker| marker.domain == path.domain && marker.path == path.path)
        });
        let has_selection = selected_marker.is_some() || selected_slice.is_some();

        let ws_clear = self.workspace.clone();
        let header = div()
            .h(style::CONTROL)
            .flex_shrink_0()
            .px(style::INSET)
            .flex()
            .items_center()
            .justify_between()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(panel_label(&theme, t!("ui.inspector.selected_marker")))
            .when(has_selection, |this| {
                this.child(
                    Button::new("inspector-clear-selection")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .tooltip(t!("ui.inspector.clear_selection_esc"))
                        .on_click(move |_, _, cx| {
                            let _ = ws_clear.update(cx, |ws, cx| ws.clear_selection(cx));
                        }),
                )
            });

        let body = if has_selection {
            self.render_selection_view(selection::SelectionParams {
                theme: &theme,
                session: &session,
                frame_count: frame_stats.frame_count,
                selected_slice,
                selected_marker,
                linked_section,
                time_unit,
            })
        } else {
            self.render_overview_view(
                overview::OverviewParams {
                    theme: &theme,
                    session: &session,
                    frame_stats: &frame_stats,
                    gpu_bubbles: &gpu_bubbles.report,
                    linked_section,
                    time_unit,
                    target_fps,
                    budget_ns,
                },
                cx,
            )
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .when(has_selection, |el| el.child(header))
            .child(
                div()
                    .id("inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p(style::INSET)
                    .child(body),
            )
            .into_any_element()
    }
}
