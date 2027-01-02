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
    configure_limits(panels, active, linked, None, cx);
}

struct LiveAxis {
    primary_shift_ns: i128,
    tails: Option<(i128, i128)>,
}

/// Navigation spans all recordings, but automatic following tracks only
/// the ends of live streams that are still advancing.
pub(super) fn sync_live<'a>(
    panels: impl Iterator<Item = Entry<'a>> + Clone,
    primary_shift_ns: i128,
    mut ends: impl Iterator<Item = i128>,
    cx: &mut App,
) {
    let tails = ends
        .next()
        .map(|first| ends.fold((first, first), |(lo, hi), t| (lo.min(t), hi.max(t))));
    let live = LiveAxis {
        primary_shift_ns,
        tails,
    };
    configure_limits(panels, 0, true, Some(live), cx);
}

fn configure_limits<'a>(
    panels: impl Iterator<Item = Entry<'a>> + Clone,
    active: usize,
    linked: bool,
    live: Option<LiveAxis>,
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
    for (index, (panel, mapping)) in panels.clone().enumerate() {
        let local = limits.map(|(lo, hi)| (mapping.from_axis(lo), mapping.from_axis(hi)));
        panel.update(cx, |panel, cx| {
            if index == active
                && let (Some(live), Some(bounds)) = (&live, local)
            {
                let tails = live
                    .tails
                    .map(|(lo, hi)| (mapping.from_axis(lo), mapping.from_axis(hi)));
                panel
                    .viewport
                    .update_live_limits(bounds, live.primary_shift_ns, tails);
            } else {
                panel.viewport.set_limits(local);
            }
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
