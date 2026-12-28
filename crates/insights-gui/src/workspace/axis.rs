//! Viewport mechanics shared by the workspace and Compare. Each owner decides
//! how to obtain its mappings, which panel is active and how to scope queries.
use super::TimelinePanel;
use gpui_kit::{App, Entity};
use insights_model::{TimeAlignment, TimeMapping};

pub(super) type Entry<'a> = (&'a Entity<TimelinePanel>, TimeMapping);

/// Union limits allow each viewport to show the same time span, with
/// empty margins wherever the corresponding recording has no data.
pub(super) fn configure<'a>(
    panels: impl Iterator<Item = Entry<'a>> + Clone,
    active: usize,
    linked: bool,
    cx: &mut App,
) {
    let limits = if linked {
        let (mappings, bounds): (Vec<_>, Vec<_>) = panels
            .clone()
            .map(|(panel, map)| {
                let view = panel.read(cx).viewport;
                (map, (view.world_start(), view.world_end()))
            })
            .unzip();
        TimeAlignment::new(mappings).axis_bounds(&bounds)
    } else {
        None
    };
    for (panel, mapping) in panels.clone() {
        let local = limits.map(|(lo, hi)| (mapping.from_axis(lo), mapping.from_axis(hi)));
        panel.update(cx, |panel, cx| {
            panel.viewport.set_limits(local);
            panel.clear_hover();
            cx.notify();
        });
    }
    mirror(panels, active, linked, cx);
}

/// Finding the second anchor can take the user far from the first. Pan
/// only when the new mapping would leave the aligned point off screen.
pub(super) fn reveal<'a>(
    panels: impl Iterator<Item = Entry<'a>> + Clone,
    axis_ns: i128,
    cx: &mut App,
) {
    if panels.clone().any(|(panel, mapping)| {
        let (lo, hi) = panel.read(cx).viewport.axis();
        !(lo..hi).contains(&mapping.from_axis(axis_ns))
    }) {
        center_on(panels, axis_ns, cx);
    }
}

/// Keep each panel's zoom and measurement, even on unlinked Compare sides.
/// This is navigation, so it must not activate a different source.
pub(super) fn center_on<'a>(panels: impl Iterator<Item = Entry<'a>>, axis_ns: i128, cx: &mut App) {
    for (panel, mapping) in panels {
        panel.update(cx, |panel, cx| {
            let (lo, hi) = panel.viewport.axis();
            let span = hi - lo;
            let start = mapping.from_axis(axis_ns) - span / 2;
            panel.viewport.set_axis(start, start + span);
            panel.clear_hover();
            cx.notify();
        });
    }
}

/// Pointer motion uses this path, so iterate the existing panels directly
/// without building a new collection of view or clock handles on each event.
pub(super) fn mirror<'a>(
    panels: impl Iterator<Item = Entry<'a>> + Clone,
    active: usize,
    linked: bool,
    cx: &mut App,
) {
    let Some((panel, origin)) = panels.clone().nth(active) else {
        return;
    };
    let source = panel.read(cx);
    let (view, gutter) = (source.viewport, source.gutter);
    for (index, (panel, mapping)) in panels.enumerate() {
        if index == active || (!linked && panel.read(cx).gutter == gutter) {
            continue;
        }
        panel.update(cx, |panel, cx| {
            panel.gutter = gutter;
            if linked {
                panel.viewport.mirror(view, origin.offset_to(mapping));
                panel.clear_hover();
            }
            // A mirrored change must not become another input event.
            cx.notify();
        });
    }
}
