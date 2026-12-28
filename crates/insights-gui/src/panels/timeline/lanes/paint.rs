use gpui_kit::component::theme::Theme;
use gpui_kit::{
    AnyElement, BorderStyle, Bounds, Font, FontWeight, Hsla, Pixels, SharedString, TextAlign,
    TextRun, TruncateFrom, Window, bounds, div, fill, point, prelude::*, px, quad, size,
};
use insights_i18n::{t, tf};
use insights_model::{FlowKind, TrackId};
use insights_query::{DrawPrimitive, flows_for_slice, query_visible_flows};
use rustc_hash::FxHashMap;

use crate::palette::{Swatch, TimelinePalette};
use crate::session::{format_duration, format_tick};
use crate::theme::TimeUnit;

use super::super::{FlowMode, TimelinePanel};
use super::{
    BAR_HEIGHT, BarLabel, FlowCache, LaneRowKind, LaneView, LanesParams, MIN_LABEL_PX, PaintBar,
    PaintBubble, PaintFlow, ROW_PITCH, RowPlan,
};

pub(super) struct LanePaintData {
    grid: Hsla,
    track_sep: Hsla,
    row_alt: Hsla,
    crosshair_color: Hsla,
    label_font_family: SharedString,
    frame_boundary_color: Hsla,
    search_border: Hsla,
    measure_fill: Hsla,
    measure_edge: Hsla,
    group_band_fill: Hsla,
    bubble_fill: Hsla,
    bubble_edge: Hsla,
    bubble_ink: Hsla,
    crosshair: Option<f32>,
    measure_px: Option<(f32, f32)>,
    grid_xs: Vec<f32>,
    frame_line_xs: Vec<f32>,
    track_sep_rows: Vec<usize>,
    group_band_rows: Vec<usize>,
    paint_rows: Vec<(usize, Vec<PaintBar>)>,
    paint_bubbles: Vec<PaintBubble>,
    paint_flows: Vec<PaintFlow>,
}

impl TimelinePanel {
    pub(super) fn build_paint_data(
        &self,
        params: &LanesParams<'_>,
        theme: &Theme,
    ) -> LanePaintData {
        let LanesParams {
            session,
            row_plan,
            rows,
            first_row,
            last_row,
            ticks,
            view:
                LaneView {
                    selection,
                    colors,
                    search,
                    selected_slice,
                    gpu_bubbles,
                    time_unit,
                    ..
                },
            ..
        } = params;
        let dark = theme.is_dark();
        let palette = TimelinePalette::get(dark);
        let has_search = search.is_some();
        let (vis_start, vis_end) = self.viewport.visible_range();

        let first_frame_idx = session
            .frames
            .partition_point(|frame| frame.end_ns < vis_start);
        let mut frame_line_xs: Vec<f32> = Vec::new();
        for frame in &session.frames[first_frame_idx..] {
            if frame.start_ns > vis_end {
                break;
            }
            if let Some(x) = self.viewport.x_at(frame.start_ns) {
                frame_line_xs.push(x);
            }
            if frame_line_xs.len() > 48 {
                frame_line_xs.clear();
                break;
            }
        }
        let measure_px = self.viewport.measured_axis().and_then(|(a, b)| {
            let (start, end) = self.viewport.axis();
            (b > start && a < end).then(|| {
                (
                    self.viewport.project(a.max(start)),
                    self.viewport.project(b.min(end)),
                )
            })
        });

        let track_sep_rows: Vec<usize> = rows
            .iter()
            .filter_map(|row| {
                let is_sep = match row.kind {
                    LaneRowKind::ProcessGroup { .. } => row.row_index > 0,
                    LaneRowKind::Lane { is_track_start, .. } => is_track_start && row.row_index > 0,
                };
                is_sep.then_some(row.row_index)
            })
            .collect();

        let group_band_rows: Vec<usize> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.kind, LaneRowKind::ProcessGroup { .. }).then_some(row.row_index)
            })
            .collect();

        let view_w = self.viewport.width_px();
        let ts_to_x = |t: u64| self.viewport.project(t as i128);
        let x_offset = ts_to_x(vis_start);

        let mut paint_bubbles: Vec<PaintBubble> = Vec::new();
        if self.show_bubbles && !gpu_bubbles.report.bubbles.is_empty() {
            for row in *rows {
                let LaneRowKind::Lane {
                    is_gpu: true,
                    depth,
                    ..
                } = row.kind
                else {
                    continue;
                };
                for bubble in gpu_bubbles.in_range(row.track_id, depth, vis_start, vis_end) {
                    let x0 = ts_to_x(bubble.start_ns.max(vis_start));
                    let x1 = ts_to_x(bubble.end_ns.min(vis_end));
                    let w = x1 - x0;
                    if w < 1.0 {
                        continue;
                    }
                    let label = (w >= 56.0).then(|| {
                        let duration = format_duration(bubble.duration_ns as f64, *time_unit);
                        if w >= 84. {
                            tf!("ui.timeline.gap", duration = duration)
                        } else {
                            duration
                        }
                    });
                    paint_bubbles.push(PaintBubble {
                        row_index: row.row_index,
                        x_start: x0,
                        x_end: x1,
                        label,
                    });
                }
            }
        }

        let mut paint_flows: Vec<PaintFlow> = Vec::new();
        if self.flow_mode != FlowMode::Off
            && !session.flows.is_empty()
            && (self.flow_mode == FlowMode::All || selected_slice.is_some())
        {
            let mut row_by_lane: FxHashMap<(TrackId, u16), usize> =
                FxHashMap::with_capacity_and_hasher(row_plan.len(), Default::default());
            for (idx, entry) in row_plan.iter().enumerate() {
                if let RowPlan::Lane {
                    track_id, depth, ..
                } = *entry
                {
                    row_by_lane.insert((track_id, depth), idx);
                }
            }
            let selected = selected_slice.map(|s| (s.track_id, s.depth, s.slice_index));
            let key = (vis_start, vis_end, self.flow_mode, selected);
            let mut cache = self.flow_cache.borrow_mut();
            if cache.as_ref().is_none_or(|c| c.key != key) {
                let mut edges = if self.flow_mode == FlowMode::All {
                    query_visible_flows(session, vis_start, vis_end, 160)
                } else {
                    Vec::new()
                };
                if let Some((track, depth, index)) = selected {
                    for edge in flows_for_slice(session, track, depth, index) {
                        if !edges.contains(&edge)
                            && edge.src_ts_ns.max(edge.dst_ts_ns) >= vis_start
                            && edge.src_ts_ns.min(edge.dst_ts_ns) <= vis_end
                        {
                            edges.push(edge);
                        }
                    }
                }
                *cache = Some(FlowCache { key, edges });
            }
            for edge in &cache.as_ref().unwrap().edges {
                let (Some(&src_row), Some(&dst_row)) = (
                    row_by_lane.get(&(edge.src_track_id, edge.src_depth)),
                    row_by_lane.get(&(edge.dst_track_id, edge.dst_depth)),
                ) else {
                    continue;
                };
                if (src_row < *first_row && dst_row < *first_row)
                    || (src_row >= *last_row && dst_row >= *last_row)
                {
                    continue;
                }
                let highlighted = selected_slice.is_some_and(|sel| {
                    (edge.src_track_id == sel.track_id
                        && edge.src_depth == sel.depth
                        && edge.src_slice_index as usize == sel.slice_index)
                        || (edge.dst_track_id == sel.track_id
                            && edge.dst_depth == sel.depth
                            && edge.dst_slice_index as usize == sel.slice_index)
                });
                let color = if highlighted {
                    theme.warning.opacity(0.95)
                } else if edge.kind == FlowKind::CpuToGpu {
                    theme.cyan.opacity(0.58)
                } else {
                    theme.blue.opacity(0.45)
                };
                paint_flows.push(PaintFlow {
                    x0: ts_to_x(edge.src_ts_ns).clamp(-4.0, view_w + 4.0),
                    y0: src_row as f32 * ROW_PITCH + ROW_PITCH * 0.5,
                    x1: ts_to_x(edge.dst_ts_ns).clamp(-4.0, view_w + 4.0),
                    y1: dst_row as f32 * ROW_PITCH + ROW_PITCH * 0.5,
                    color,
                    thickness: if highlighted { 2.0 } else { 1.25 },
                    highlighted,
                });
            }
            // Paint highlighted flows last so they sit clearly above background connectors
            paint_flows.sort_by_key(|f| f.highlighted);
        }

        let grid_xs: Vec<f32> = ticks.iter().map(|(_, x)| *x).collect();
        let paint_rows: Vec<(usize, Vec<PaintBar>)> = rows
            .iter()
            .filter_map(|row| {
                let LaneRowKind::Lane {
                    depth,
                    has_children,
                    primitives,
                    ..
                } = &row.kind
                else {
                    return None;
                };
                let RowPlan::Lane { track_index, .. } = row_plan[row.row_index] else {
                    return None;
                };
                let track = &session.tracks[track_index];
                let domain = track.domain();
                let point = session.is_sample_track(track);
                let named =
                    |id: u32| palette.slice(domain, colors.get(id as usize).copied().unwrap_or(0));
                let name_swatch = |fill| Swatch {
                    fill,
                    ink: palette.ink,
                };
                let is_container = !point && *depth == 0 && *has_children;
                let bars = primitives
                    .iter()
                    .map(|primitive| match primitive {
                        DrawPrimitive::Slice {
                            name_id,
                            slice_index,
                            x_start,
                            x_end,
                            ..
                        } => {
                            let width_px = (*x_end - *x_start).max(1.0);
                            let name = session.strings.get(*name_id);
                            let exact = selected_slice.is_some_and(|s| {
                                s.track_id == row.track_id
                                    && s.depth == *depth
                                    && s.slice_index == *slice_index
                            });
                            let selected = exact
                                || selection.is_some_and(|key| {
                                    key.domain == domain
                                        && key.path.last().map(String::as_str) == name
                                        && insights_query::comparison::matches_path(
                                            session,
                                            track,
                                            *depth,
                                            *slice_index,
                                            &key.path,
                                        )
                                });
                            let search_hit = search.is_some_and(|results| {
                                results.highlights(row.track_id, *depth, *slice_index, 1)
                            });
                            let swatch = if is_container {
                                name_swatch(palette.container)
                            } else {
                                name_swatch(named(*name_id))
                            };
                            let label = if !point && width_px >= MIN_LABEL_PX {
                                name.map(|n| BarLabel {
                                    name_len: n.len(),
                                    text: if width_px >= 120.0 {
                                        format!(
                                            "{n} ({})",
                                            format_tick(
                                                track.lanes[*depth as usize].slices[*slice_index]
                                                    .dur_ns,
                                                *time_unit
                                            )
                                        )
                                    } else {
                                        n.to_owned()
                                    },
                                })
                            } else {
                                None
                            };
                            PaintBar {
                                point,
                                exact,
                                height: BAR_HEIGHT,
                                x_start: x_offset + *x_start,
                                x_end: x_offset + *x_end,
                                swatch,
                                selected,
                                search_hit,
                                label,
                            }
                        }
                        DrawPrimitive::Aggregate {
                            first_slice_index,
                            count,
                            active_duration_ns,
                            start_ns,
                            end_ns,
                            name_id,
                            x_start,
                            x_end,
                            ..
                        } => {
                            let width_px = (*x_end - *x_start).max(1.0);
                            let name = name_id.and_then(|id| session.strings.get(id));
                            let exact = selected_slice.filter(|s| {
                                s.track_id == row.track_id
                                    && s.depth == *depth
                                    && (*first_slice_index..*first_slice_index + *count)
                                        .contains(&s.slice_index)
                            });
                            let selected = exact.is_some();
                            let search_hit = search.is_some_and(|results| {
                                results.highlights(row.track_id, *depth, *first_slice_index, *count)
                            });
                            let swatch = name_swatch(name_id.map_or(palette.mixed, named));
                            let label = if !point && width_px >= 48.0 {
                                Some(match name {
                                    Some(n) if width_px >= 100.0 => BarLabel {
                                        name_len: n.len(),
                                        text: format!("{n} ×{count}"),
                                    },
                                    _ => BarLabel {
                                        name_len: 0,
                                        text: format!("×{count}"),
                                    },
                                })
                            } else {
                                None
                            };
                            let busy = (*active_duration_ns as f64
                                / end_ns.saturating_sub(*start_ns).max(1) as f64)
                                .clamp(0., 1.);
                            PaintBar {
                                point,
                                exact: selected,
                                height: (BAR_HEIGHT * busy as f32).max(2.),
                                x_start: if point {
                                    ts_to_x(exact.map_or(*start_ns, |s| s.start_ns))
                                } else {
                                    x_offset + *x_start
                                },
                                x_end: x_offset + *x_end,
                                swatch,
                                selected,
                                search_hit,
                                label,
                            }
                        }
                    })
                    .map(|mut bar| {
                        if has_search && !bar.search_hit && !bar.selected {
                            bar.swatch.fill = bar.swatch.fill.opacity(0.16);
                            bar.swatch.ink = theme.muted_foreground;
                        }
                        bar
                    })
                    .collect();
                Some((row.row_index, bars))
            })
            .collect();

        LanePaintData {
            grid: theme.foreground.opacity(0.055),
            track_sep: theme.border,
            row_alt: theme.sidebar.opacity(if dark { 0.42 } else { 0.55 }),
            crosshair_color: theme.foreground.opacity(0.8),
            label_font_family: theme.font_family.clone(),
            frame_boundary_color: theme.foreground.opacity(0.18),
            search_border: theme.warning,
            measure_fill: theme.primary.opacity(0.08),
            measure_edge: theme.primary,
            group_band_fill: theme.tab_bar.opacity(if dark { 0.55 } else { 0.65 }),
            bubble_fill: theme.warning.opacity(if dark { 0.20 } else { 0.18 }),
            bubble_edge: theme.warning.opacity(0.85),
            bubble_ink: theme.warning,
            crosshair: self.viewport.crosshair(),
            measure_px,
            grid_xs,
            frame_line_xs,
            track_sep_rows,
            group_band_rows,
            paint_rows,
            paint_bubbles,
            paint_flows,
        }
    }

    pub(super) fn hover_tooltip(
        &self,
        theme: &Theme,
        content_height: Pixels,
        time_unit: TimeUnit,
        origin: i128,
    ) -> Option<AnyElement> {
        self.hovered.as_ref().map(|info| {
            let canvas_w = self
                .lane_bounds
                .get()
                .map(|b| f32::from(b.size.width))
                .unwrap_or_else(|| self.viewport.width_px())
                .max(1.0);
            let canvas_h = f32::from(content_height);
            let tip_w = 264.0_f32;
            let tip_x = if info.x_px + 14.0 + tip_w > canvas_w {
                (info.x_px - tip_w - 10.0).max(4.0)
            } else {
                info.x_px + 14.0
            };
            let tip_y = if info.y_px + 104.0 > canvas_h {
                (info.y_px - 88.0).max(4.0)
            } else {
                info.y_px + 12.0
            };
            let busy_line = info.active_duration_ns.map(|active| {
                let span = info.dur_ns.max(1);
                let pct = (active as f64 / span as f64 * 100.0).clamp(0.0, 100.0);
                tf!(
                    "ui.timeline.active_span_pct_busy",
                    p0 = format_duration(active as f64, time_unit),
                    p1 = format_duration(span as f64, time_unit),
                    pct = format!("{:.0}", pct)
                )
            });
            crate::style::floating(div(), theme)
                .absolute()
                .left(px(tip_x))
                .top(px(tip_y))
                .w(px(tip_w))
                .p_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.popover_foreground)
                        .text_ellipsis()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(info.title.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .text_ellipsis()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(tf!(
                                    "ui.timeline.depth",
                                    p0 = info.track_name,
                                    p1 = info.depth
                                )),
                        )
                        .child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_color(theme.cyan)
                                .whitespace_nowrap()
                                .child(if info.sample {
                                    t!("ui.sources.sample").to_owned()
                                } else {
                                    format_duration(info.dur_ns as f64, time_unit)
                                }),
                        ),
                )
                .when_some(busy_line, |this, line| {
                    this.child(
                        div()
                            .font_family(theme.mono_font_family.clone())
                            .text_size(px(10.))
                            .text_color(theme.foreground)
                            .child(line),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .child(format!(
                                    "@ {}",
                                    format_duration(
                                        (i128::from(info.start_ns) - origin) as f64,
                                        time_unit
                                    )
                                )),
                        )
                        .when(info.aggregate_count.is_some(), |this| {
                            this.child(
                                div()
                                    .text_color(theme.cyan)
                                    .child(t!("ui.timeline.click_to_zoom")),
                            )
                        }),
                )
                .into_any_element()
        })
    }
}

pub(super) fn paint_lane_canvas(
    data: &LanePaintData,
    view_bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let top = view_bounds.origin.y;
    let left = view_bounds.origin.x;
    let width = view_bounds.size.width;
    let height = view_bounds.size.height;

    for x in &data.grid_xs {
        window.paint_quad(fill(
            bounds(point(left + px(*x), top), size(px(1.), height)),
            data.grid,
        ));
    }
    for x in &data.frame_line_xs {
        window.paint_quad(fill(
            bounds(point(left + px(*x), top), size(px(1.), height)),
            data.frame_boundary_color,
        ));
    }
    for row_index in &data.group_band_rows {
        let row_top = top + px(*row_index as f32 * ROW_PITCH);
        window.paint_quad(fill(
            bounds(point(left, row_top), size(width, px(ROW_PITCH))),
            data.group_band_fill,
        ));
    }

    if let Some((mx0, mx1)) = data.measure_px {
        window.paint_quad(fill(
            bounds(
                point(left + px(mx0), top),
                size(px((mx1 - mx0).max(1.5)), height),
            ),
            data.measure_fill,
        ));
    }

    let font = Font {
        family: data.label_font_family.clone(),
        weight: FontWeight::MEDIUM,
        ..Font::default()
    };
    let font_size = px(11.0);
    paint_bars(data, view_bounds, &font, font_size, window, cx);
    paint_bubbles(data, left, top, &font, window, cx);
    paint_flows(data, left, top, window);

    for row_index in &data.track_sep_rows {
        let sep_y = top + px(*row_index as f32 * ROW_PITCH);
        window.paint_quad(fill(
            bounds(point(left, sep_y), size(width, px(1.))),
            data.track_sep,
        ));
    }
    if let Some((mx0, mx1)) = data.measure_px {
        window.paint_quad(fill(
            bounds(point(left + px(mx0), top), size(px(1.5), height)),
            data.measure_edge,
        ));
        window.paint_quad(fill(
            bounds(point(left + px(mx1), top), size(px(1.5), height)),
            data.measure_edge,
        ));
    }
    if let Some(x) = data.crosshair {
        window.paint_quad(fill(
            bounds(point(left + px(x), top), size(px(1.), height)),
            data.crosshair_color,
        ));
    }
}

fn paint_bars(
    data: &LanePaintData,
    view_bounds: Bounds<Pixels>,
    font: &Font,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    let left = view_bounds.origin.x;
    let top = view_bounds.origin.y;
    let width = view_bounds.size.width;
    let mut wrapper = window.text_system().line_wrapper(font.clone(), font_size);
    for (row_index, row_bars) in &data.paint_rows {
        let row_top = top + px(*row_index as f32 * ROW_PITCH);
        if row_index % 2 == 1 {
            window.paint_quad(fill(
                bounds(point(left, row_top), size(width, px(ROW_PITCH))),
                data.row_alt,
            ));
        }
        let bar_y = row_top + px(2.0);
        for bar in row_bars {
            if bar.point {
                // Use a stem for an instant, even in a dense LoD bucket.
                let x = left + px(bar.x_start);
                let color = if bar.exact {
                    bar.swatch.ink
                } else if bar.search_hit {
                    data.search_border
                } else {
                    bar.swatch.fill
                };
                let (stem, cap) = if bar.exact { (3., 9.) } else { (1.5, 5.) };
                window.paint_quad(fill(
                    bounds(
                        point(x - px(stem / 2.), bar_y),
                        size(px(stem), px(BAR_HEIGHT)),
                    ),
                    color,
                ));
                window.paint_quad(fill(
                    bounds(point(x - px(cap / 2.), bar_y), size(px(cap), px(4.))),
                    color,
                ));
                continue;
            }
            let raw_w = bar.x_end - bar.x_start;
            let bar_w = if raw_w >= 4.0 {
                (raw_w - 1.0).max(1.5)
            } else {
                raw_w.max(1.5)
            };
            let bar_bounds = bounds(
                point(left + px(bar.x_start), bar_y + px(BAR_HEIGHT - bar.height)),
                size(px(bar_w), px(bar.height)),
            );
            if bar.selected || bar.search_hit {
                let border = if bar.selected {
                    bar.swatch.ink
                } else {
                    data.search_border
                };
                let thickness = if bar.exact { 2. } else { 1. };
                window.paint_quad(quad(
                    bar_bounds,
                    px(0.),
                    bar.swatch.fill,
                    px(thickness),
                    border,
                    BorderStyle::Solid,
                ));
            } else {
                window.paint_quad(fill(bar_bounds, bar.swatch.fill));
            }
            if let Some(label) = &bar.label {
                let mut text = label.text.clone();
                let width = px(bar_w - 10.);
                if let Some(range) =
                    wrapper.truncation_range(&text, width, "…", TruncateFrom::Middle)
                {
                    if range.end <= label.name_len {
                        text.replace_range(range, "…");
                    } else {
                        // Never clip the leading digits off a duration or count.
                        let suffix = format!("…{}", &text[label.name_len..]);
                        if wrapper
                            .truncation_range(&suffix, width, "", TruncateFrom::End)
                            .is_some()
                        {
                            text.truncate(label.name_len);
                            if let Some(range) =
                                wrapper.truncation_range(&text, width, "…", TruncateFrom::Middle)
                            {
                                text.replace_range(range, "…");
                            }
                        } else if let Some(range) =
                            wrapper.truncation_range(&text, width, &suffix, TruncateFrom::End)
                        {
                            text.replace_range(range, &suffix);
                        }
                    }
                }
                let runs = [TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: bar.swatch.ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }];
                let shaped = window
                    .text_system()
                    .shape_line(text.into(), font_size, &runs, None);
                let _ = shaped.paint(
                    point(left + px(bar.x_start + 5.0), bar_y),
                    px(BAR_HEIGHT),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }
}

fn paint_bubbles(
    data: &LanePaintData,
    left: Pixels,
    top: Pixels,
    font: &Font,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    for bubble in &data.paint_bubbles {
        let row_top = top + px(bubble.row_index as f32 * ROW_PITCH) + px(2.0);
        let bw = (bubble.x_end - bubble.x_start).max(2.0);
        window.paint_quad(fill(
            bounds(
                point(left + px(bubble.x_start), row_top),
                size(px(bw), px(BAR_HEIGHT)),
            ),
            data.bubble_fill,
        ));
        window.paint_quad(fill(
            bounds(
                point(left + px(bubble.x_start), row_top),
                size(px(bw), px(1.5)),
            ),
            data.bubble_edge,
        ));
        window.paint_quad(fill(
            bounds(
                point(left + px(bubble.x_start), row_top + px(BAR_HEIGHT - 1.5)),
                size(px(bw), px(1.5)),
            ),
            data.bubble_edge,
        ));
        for i in (0..bw as usize).step_by(9) {
            for k in 0..6 {
                let x = i as f32 + k as f32 * 1.5;
                if x + 1. < bw {
                    window.paint_quad(fill(
                        bounds(
                            point(
                                left + px(bubble.x_start + x),
                                row_top + px(15. - k as f32 * 3.),
                            ),
                            size(px(1.), px(3.)),
                        ),
                        data.bubble_edge.opacity(0.25),
                    ));
                }
            }
        }
        if let Some(text) = &bubble.label {
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: data.bubble_ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(text.clone()),
                px(10.0),
                &[run],
                None,
            );
            if shaped.width > px(bw - 8.) {
                continue;
            }
            let _ = shaped.paint(
                point(left + px(bubble.x_start + 4.0), row_top),
                px(BAR_HEIGHT),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

fn paint_flows(data: &LanePaintData, left: Pixels, top: Pixels, window: &mut Window) {
    for flow in &data.paint_flows {
        let t = flow.thickness;
        let mid_x = (flow.x0 + flow.x1) * 0.5;
        let h1_x = flow.x0.min(mid_x);
        let h1_w = (mid_x - flow.x0).abs().max(t);
        window.paint_quad(fill(
            bounds(
                point(left + px(h1_x), top + px(flow.y0 - t * 0.5)),
                size(px(h1_w), px(t)),
            ),
            flow.color,
        ));
        let v_y = flow.y0.min(flow.y1);
        let v_h = (flow.y1 - flow.y0).abs().max(t);
        window.paint_quad(fill(
            bounds(
                point(left + px(mid_x - t * 0.5), top + px(v_y)),
                size(px(t), px(v_h)),
            ),
            flow.color,
        ));
        let h2_x = mid_x.min(flow.x1);
        let h2_w = (flow.x1 - mid_x).abs().max(t);
        window.paint_quad(fill(
            bounds(
                point(left + px(h2_x), top + px(flow.y1 - t * 0.5)),
                size(px(h2_w), px(t)),
            ),
            flow.color,
        ));
        let dot = if flow.highlighted { 5.0 } else { 3.5 };
        window.paint_quad(fill(
            bounds(
                point(
                    left + px(flow.x0 - dot * 0.5),
                    top + px(flow.y0 - dot * 0.5),
                ),
                size(px(dot), px(dot)),
            ),
            flow.color,
        ));
        let tip = if flow.highlighted { 6.0 } else { 4.5 };
        window.paint_quad(fill(
            bounds(
                point(
                    left + px(flow.x1 - tip * 0.5),
                    top + px(flow.y1 - tip * 0.5),
                ),
                size(px(tip), px(tip)),
            ),
            flow.color,
        ));
    }
}
