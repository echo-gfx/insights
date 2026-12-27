//! The existing Timeline dock hosts one full-size panel or a stack of
//! independently scrollable recordings with a common horizontal axis.
use super::sources::{Alignment, SourceView};
use super::*;
use crate::session::{format_duration, format_source};
use crate::style;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::Input,
    scroll::Scrollbar,
};
use gpui_kit::{AnyElement, FontWeight, TestSupportExt, WeakEntity};

pub(crate) struct SourceStack(pub(crate) WeakEntity<Workspace>);

pub(super) struct OffsetEditor {
    pub(super) source: SourceId,
    input: Entity<InputState>,
    _subscription: Subscription,
}

fn offset_ms(ns: i128) -> String {
    let sign = if ns < 0 { "-" } else { "" };
    let n = ns.unsigned_abs();
    format!("{sign}{}.{:06}", n / 1_000_000, n % 1_000_000)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn parse_offset_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    let negative = value.starts_with('-');
    let value = value.strip_prefix(['+', '-']).unwrap_or(value);
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if (whole.is_empty() && fraction.is_empty())
        || fraction.len() > 6
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let ms = if whole.is_empty() {
        0
    } else {
        whole.parse::<u64>().ok()?
    };
    let ns = format!("{fraction:0<6}").parse::<u64>().ok()?;
    let magnitude = i128::from(ms) * 1_000_000 + i128::from(ns);
    i64::try_from(if negative { -magnitude } else { magnitude }).ok()
}

impl Workspace {
    fn edit_offset(
        &mut self,
        source: SourceId,
        ns: i128,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(offset_ms(ns), window, cx);
            state
        });
        let subscription =
            cx.subscribe_in(&input, window, |ws, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    ws.apply_offset(window, cx);
                }
            });
        input.update(cx, |field, cx| field.focus(window, cx));
        self.sources.editor = Some(OffsetEditor {
            source,
            input,
            _subscription: subscription,
        });
        App::notify(cx, self.panels.stack.entity_id());
        cx.notify();
    }

    fn apply_offset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.sources.editor else {
            return;
        };
        let id = editor.source;
        let Some(offset) = parse_offset_ms(&editor.input.read(cx).value()) else {
            self.status_message = Some(t!("ui.sources.invalid_offset").into());
            cx.notify();
            return;
        };
        self.close_offset(window, cx);
        if let Some(slot) = self.timeline_slot(TimelineTarget::Source(id)) {
            let map = TimeMapping::new(slot.session.start_ns, offset.into());
            self.set_source_mapping(id, map, Alignment::Manual, cx);
        }
    }

    pub(super) fn close_offset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sources.editor = None;
        self.status_message = None;
        self.focus.focus(window, cx);
        App::notify(cx, self.panels.stack.entity_id());
        cx.notify();
    }
}

impl Render for SourceStack {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.0.upgrade() else {
            return div().into_any_element();
        };
        let ws = workspace.read(cx);
        if !ws.has_sources() {
            return ws.panels.timeline.clone().into_any_element();
        }
        let theme = cx.theme();
        let width = ws.panel_width("timeline", window, cx);
        let rows = ws.source_views().enumerate().map(|(index, source)| {
            let id = source.id;
            let folded = ws.sources.collapsed.contains(&id);
            let active = ws.source_active(id);
            let header = self.header(ws, &source, index, width, theme);
            div()
                .id(format!("source-row-{index}"))
                .w_full()
                .flex()
                .flex_col()
                .when(folded, |row| row.flex_shrink_0().h(px(28.)))
                .when(!folded, |row| row.flex_1().min_h(px(172.)))
                .border_l_2()
                .border_color(if active { theme.primary } else { theme.border })
                .child(header)
                .when(!folded, |row| {
                    row.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(source.timeline.clone()),
                    )
                })
        });
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("source-stack")
                    .flex()
                    .flex_col()
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&ws.sources.scroll)
                    .children(rows),
            )
            .child(Scrollbar::vertical(&ws.sources.scroll))
            .into_any_element()
    }
}

impl SourceStack {
    fn header(
        &self,
        ws: &Workspace,
        source: &SourceView<'_>,
        index: usize,
        width: f32,
        theme: &Theme,
    ) -> AnyElement {
        let id = source.id;
        let primary = id == SourceId::PRIMARY;
        let active = ws.source_active(id);
        let folded = ws.sources.collapsed.contains(&id);
        let slot = source.slot;
        let unit = ws.prefs.time_unit;
        let offset = source.start_offset();
        let hint = slot
            .session_path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| slot.label());
        let toggle = self.0.clone();
        let activate = self.0.clone();
        let anchor = self.0.clone();
        let remove = self.0.clone();
        let reset = self.0.clone();
        let add = self.0.clone();
        let edit = self.0.clone();
        let reference = ws.sources.reference;
        let can_anchor = ws.source_anchor(id).is_some() && (primary || reference.is_some());
        let button = |name: &str| {
            Button::new(format!("source-{name}-{index}"))
                .xsmall()
                .ghost()
                .compact()
        };
        let mut header = div()
            .id(format!("source-header-{index}"))
            .h(px(28.))
            .w_full()
            .pl_1()
            // Leave the stack's overlay scrollbar clear of the remove button.
            .pr(px(14.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .bg(if active {
                theme.sidebar_accent
            } else {
                theme.sidebar
            })
            .border_b_1()
            .border_color(theme.border)
            .overflow_hidden()
            .text_xs()
            .text_color(theme.foreground)
            .child(
                button("fold")
                    .icon(if folded {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .tooltip(if folded {
                        t!("ui.sources.expand")
                    } else {
                        t!("ui.sources.collapse")
                    })
                    .on_click(move |_, _, cx| {
                        let _ = toggle.update(cx, |ws, cx| {
                            if !ws.sources.collapsed.remove(&id) {
                                ws.sources.collapsed.insert(id);
                            }
                            App::notify(cx, ws.panels.stack.entity_id());
                        });
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .id(format!("source-activate-{index}"))
                    .test_support()
                    .h_full()
                    .cursor_pointer()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .hover(|s| s.bg(theme.accent))
                    .tooltip(move |window, cx| {
                        style::tooltip(hint.clone(), cx.theme()).build(window, cx)
                    })
                    .on_click(move |_, _, cx| {
                        let _ = activate.update(cx, |ws, cx| ws.show_source(id, cx));
                    })
                    .child(style::badge(
                        theme,
                        format_source(slot.session.source_format),
                        if active {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .overflow_hidden()
                            .text_ellipsis_middle()
                            .child(slot.label()),
                    ),
            );
        if let Some(editor) = ws.sources.editor.as_ref().filter(|e| e.source == id) {
            let apply = self.0.clone();
            let cancel = self.0.clone();
            return header
                .child(t!("ui.sources.offset"))
                .child(
                    div()
                        .w(px(128.))
                        .child(Input::new(&editor.input).small().h(px(23.))),
                )
                .child("ms")
                .child(
                    button("apply")
                        .icon(IconName::Check)
                        .tooltip(t!("ui.sources.apply"))
                        .on_click(move |_, window, cx| {
                            let _ = apply.update(cx, |ws, cx| ws.apply_offset(window, cx));
                        }),
                )
                .child(
                    button("cancel")
                        .icon(IconName::X)
                        .tooltip(t!("ui.load.cancel"))
                        .on_click(move |_, window, cx| {
                            let _ = cancel.update(cx, |ws, cx| ws.close_offset(window, cx));
                        }),
                )
                .into_any_element();
        }
        let label = if let Some(ns) = reference.filter(|_| primary) {
            tf!(
                "ui.sources.reference",
                time = format_duration(ns.saturating_sub(slot.session.start_ns) as f64, unit)
            )
        } else {
            source.alignment_label()
        };
        let color = match source.alignment {
            Alignment::Primary => theme.primary,
            Alignment::Calibrated(_) => theme.success,
            Alignment::Relative => theme.warning,
            Alignment::Manual => theme.foreground,
        };
        let availability = slot.viewer_warning().map(str::to_owned).or_else(|| {
            ws.sources
                .scope
                .is_some_and(|r| source.local_range(r).is_none())
                .then(|| t!("ui.sources.no_coverage").to_owned())
        });
        header = header.when_some(availability, |row, warning| {
            row.child(
                div()
                    .max_w(px(170.))
                    .text_color(theme.warning)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(warning),
            )
        });
        if primary && reference.is_some() {
            let show = self.0.clone();
            header = header.child(
                button("reference")
                    .label(label)
                    .tooltip(t!("ui.sources.show_reference"))
                    .on_click(move |_, _, cx| {
                        let _ = show.update(cx, |ws, cx| ws.show_reference(cx));
                    }),
            );
        } else if primary {
            header = header.child(style::badge(theme, label, color));
        } else {
            let offset_label = format!(
                "{}{} ms",
                if offset > 0 { "+" } else { "" },
                offset_ms(offset)
            );
            header = header.child(style::badge(theme, label, color)).child(
                button("offset")
                    .label(offset_label)
                    .tooltip(t!("ui.sources.edit_offset"))
                    .on_click(move |_, window, cx| {
                        let _ = edit.update(cx, |ws, cx| ws.edit_offset(id, offset, window, cx));
                    }),
            );
        }
        header
            .child(
                button("anchor")
                    .icon(if primary {
                        IconName::Pin
                    } else {
                        IconName::Link
                    })
                    .when(width >= 740., |b| {
                        b.label(if primary {
                            t!("ui.sources.pin")
                        } else {
                            t!("ui.sources.align")
                        })
                    })
                    .tooltip(if primary {
                        t!("ui.sources.pin_tip")
                    } else {
                        t!("ui.sources.align_tip")
                    })
                    .disabled(!can_anchor)
                    .on_click(move |_, _, cx| {
                        let _ = anchor.update(cx, |ws, cx| ws.anchor_source(id, cx));
                    }),
            )
            .when(
                (primary && reference.is_some()) || source.alignment == Alignment::Manual,
                |row| {
                    row.child(
                        button("reset")
                            .icon(IconName::RotateCcw)
                            .tooltip(if primary {
                                t!("ui.sources.clear_reference")
                            } else {
                                t!("ui.sources.reset")
                            })
                            .on_click(move |_, _, cx| {
                                let _ =
                                    reset.update(cx, |ws, cx| ws.reset_source_alignment(id, cx));
                            }),
                    )
                },
            )
            .when(primary, |row| {
                row.child(
                    button("add")
                        .icon(IconName::Plus)
                        .tooltip(t!("ui.sources.add"))
                        .on_click(move |_, _, cx| {
                            let _ = add.update(cx, |ws, cx| ws.open_sources(cx));
                        }),
                )
            })
            .when(!primary, |row| {
                row.child(
                    button("remove")
                        .icon(IconName::X)
                        .tooltip(t!("ui.sources.remove"))
                        .on_click(move |_, _, cx| {
                            let _ = remove.update(cx, |ws, cx| ws.remove_source(id, cx));
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_offset_roundtrips_at_nanosecond_precision() {
        for value in [i64::MIN, -1_000_001, -1, 0, 1, 1_000_000, i64::MAX] {
            assert_eq!(parse_offset_ms(&offset_ms(value.into())), Some(value));
        }
        assert_eq!(parse_offset_ms(" +.025 "), Some(25_000));
        for value in [
            "",
            "-",
            ".",
            "1e2",
            "NaN",
            "0.0000001",
            "1.2.3",
            "9223372036854.775808",
        ] {
            assert_eq!(parse_offset_ms(value), None);
        }
    }
}
