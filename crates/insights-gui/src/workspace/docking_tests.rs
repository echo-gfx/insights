use super::*;
use crate::session::load_synthetic_demo;
use crate::style;
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::{TestAppContext, VisualTestContext, component::Root, size};
use insights_ingest::synthetic::{SyntheticConfig, generate};

fn mount(cx: &mut TestAppContext, compare: bool) -> (Entity<Workspace>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::init(ThemeMode::Dark, cx);
        crate::actions::bind_keys(cx);
    });
    let mut handle = None;
    let window = cx.open_window(size(px(1280.), px(760.)), |window, cx| {
        let primary = load_synthetic_demo(9000, 15).unwrap();
        let comparison = compare.then(|| {
            let mut head = generate(&SyntheticConfig {
                slice_count: 11000,
                frame_count: 17,
                regressed_pass: Some("GBuffer".into()),
                degradation_percent: 30.,
                ..Default::default()
            })
            .unwrap();
            for f in &mut head.frames {
                f.frame_number += 300;
            }
            // Unequal counts, unrelated frame numbers and an early peak in the Head.
            head.frames[3].end_ns += 1000;
            head.frames[4].start_ns += 1000;
            SessionSlot::new(
                LoadedSession::from_session(head),
                Some("secret-head.pftrace".into()),
            )
        });
        let workspace = cx.new(|cx| {
            Workspace::new(
                WorkspaceInit {
                    loaded: primary,
                    has_loaded_session: true,
                    comparison,
                    session_path: Some("secret-base.pftrace".into()),
                    prefs: Default::default(),
                },
                window,
                cx,
            )
        });
        workspace.update(cx, |ws, cx| ws.initialize(window, cx));
        handle = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    cx.run_until_parked();
    (
        handle.unwrap(),
        VisualTestContext::from_window(window.into(), cx),
    )
}

fn choose_menu_item(cx: &mut VisualTestContext, id: &'static str, index: usize) {
    use gpui_kit::test::TestWindowExt;
    cx.update(|window, cx| window.click(id, cx));
    cx.run_until_parked();
    cx.update(|window, _| assert!(window.find("popup-menu").visible()));
    cx.simulate_keystrokes(&format!("{}enter", "down ".repeat(index + 1)));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn title_bar_and_rail_stay_aligned_with_search_and_long_filenames(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let name = format!("{}-抓取测试.pftrace", "render-stages".repeat(15));
            ws.base.session_path = Some(Path::new("before").join(&name));
            ws.comparison.as_mut().unwrap().session_path = Some(Path::new("after").join(&name));
            cx.notify();
        });
    });
    for (width, expected) in [
        (720., 224.),
        (880., 272.),
        (1120., 320.),
        (1280., 320.),
        (1440., 360.),
        (1580., 360.),
        (1920., 360.),
    ] {
        cx.simulate_resize(size(px(width), px(600.)));
        // The title bar applies its measured native window controls inset on the next frame.
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        for keys in ["ctrl-f s h a d o w", "escape"] {
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            cx.update(|window, _| {
                let bar = window.find("title-bar").bounds();
                assert_eq!(bar.size.height, px(36.));
                let center = window.find("search-center").bounds();
                let available = window.find("toolbar-content").bounds();
                assert!((center.center().x - available.center().x).abs() <= px(1.));
                if available.size.width == px(width) {
                    assert_eq!(center.size.width, px(expected));
                    assert!(
                        (window.find("toggle-sidebar").bounds().center().x - px(22.)).abs()
                            <= px(1.)
                    );
                }
                assert_eq!(center.size.height, px(28.));
                assert!(window.find("session-menu").bounds().right() < center.left());
                assert!(window.find("toggle-bottom-drawer").bounds().left() > center.right());
                for id in ["rail-timeline", "rail-compare", "rail-settings"] {
                    let bounds = window.find(id).bounds();
                    assert_eq!(bounds.size, size(px(44.), px(40.)));
                    assert_eq!(bounds.center().x, px(22.));
                }
            });
        }
    }
}

fn advance_frame(cx: &mut VisualTestContext, millis: u64) {
    cx.executor().advance_clock(Duration::from_millis(millis));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn sidebar_expands_reversibly_and_respects_reduced_motion(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    let rail_right = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("rail-timeline").bounds().right())
    };

    cx.simulate_keystrokes("ctrl-b");
    advance_frame(&mut cx, 60);
    let partial = rail_right(&mut cx);
    assert!(
        partial > style::RAIL_WIDTH && partial < style::SIDEBAR_WIDTH,
        "{partial:?}"
    );
    cx.simulate_keystrokes("ctrl-b");
    assert_eq!(rail_right(&mut cx), partial);
    advance_frame(&mut cx, 200);
    assert_eq!(rail_right(&mut cx), style::RAIL_WIDTH);

    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.update(|window, cx| window.click("toggle-sidebar", cx));
    assert_eq!(rail_right(&mut cx), style::SIDEBAR_WIDTH);
    #[cfg(debug_assertions)]
    {
        let icon = cx.debug_bounds("rail-timeline-icon").unwrap();
        let title = cx.debug_bounds("rail-timeline-title").unwrap();
        assert_eq!(icon.center().x, style::RAIL_WIDTH / 2.);
        let shortcut = cx.debug_bounds("rail-timeline-shortcut").unwrap();
        assert!(title.left() >= icon.right() && title.right() < shortcut.left());
        assert!(shortcut.right() < style::SIDEBAR_WIDTH);
        for (label, key) in [
            ("rail-compare-title", "rail-compare-shortcut"),
            ("rail-settings-title", "rail-settings-shortcut"),
        ] {
            let key = cx.debug_bounds(key).unwrap();
            assert!(cx.debug_bounds(label).unwrap().right() < key.left());
            assert_eq!(key.right(), shortcut.right());
        }
    }
    cx.simulate_keystrokes("ctrl-b");
    assert_eq!(rail_right(&mut cx), style::RAIL_WIDTH);
    #[cfg(debug_assertions)]
    {
        assert!(cx.debug_bounds("rail-timeline-title").is_none());
        assert!(cx.debug_bounds("rail-timeline-shortcut").is_none());
    }
}

#[gpui_kit::test]
fn sidebar_hover_is_inset_and_keeps_the_current_page_indicator(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        cx.update(|window, cx| Theme::change(mode, Some(window), cx));
        for width in [style::RAIL_WIDTH, style::SIDEBAR_WIDTH] {
            for target in ["rail-compare", "rail-settings", "rail-timeline"] {
                cx.update(|window, cx| window.hover(target, cx));
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let quads = window.painted_quads();
                    for id in ["rail-timeline", "rail-compare", "rail-settings"] {
                        let row = window.find(id).bounds();
                        assert_eq!(row.size.width, width);
                        let bounds = row.scale(window.scale_factor());
                        // Count inset fills too, but exclude the full-height rail behind them.
                        let mut fills = quads.iter().filter(|q| {
                            q.bounds.size.height <= bounds.size.height
                                && q.bounds.contains(&bounds.center())
                                && q.content_mask.bounds.contains(&bounds.center())
                                && !q.background.is_transparent()
                        });
                        if id == target {
                            let fill = fills.next().expect("missing sidebar highlight");
                            assert!(fill.bounds.left() > bounds.left());
                            assert!(fill.bounds.right() < bounds.right());
                            assert_eq!(fill.bounds.center(), bounds.center());
                            assert_eq!(fill.background, cx.theme().accent.into());
                        }
                        let indicator = quads.iter().any(|q| {
                            bounds.contains(&q.bounds.center())
                                && q.bounds.left() == px(1.).scale(window.scale_factor())
                                && q.background == cx.theme().sidebar_primary.into()
                        });
                        assert_eq!(indicator, id == "rail-timeline");
                        assert!(fills.next().is_none(), "unexpected extra fill on {id}");
                    }
                });
            }
            cx.simulate_keystrokes("ctrl-b");
        }
    }
}

#[gpui_kit::test]
fn tabbing_to_a_sidebar_item_keeps_the_current_page_until_activation(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    for _ in 0..24 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        if cx.update(|window, _| window.find("rail-compare").focused() == Some(true)) {
            break;
        }
    }
    cx.update(|window, _| assert_eq!(window.find("rail-compare").focused(), Some(true)));
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Workspace);
    cx.update(|window, cx| window.press("enter", cx));
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Compare);
}

#[gpui_kit::test]
fn session_menu_animates_on_reopen_and_dismisses_mid_slide(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    let top = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("popup-menu").bounds().top())
    };
    cx.update(|window, cx| window.click("session-menu", cx));
    let start = top(&mut cx);
    advance_frame(&mut cx, 16);
    let moving = top(&mut cx);
    assert!(moving > start);
    cx.simulate_keystrokes("escape");
    cx.update(|window, _| assert!(window.try_find("popup-menu").is_none()));
    cx.update(|window, cx| window.click("session-menu", cx));
    assert_eq!(top(&mut cx), start);
    advance_frame(&mut cx, 200);
    let end = top(&mut cx);
    assert!(end > moving);
    assert_eq!(end - start, px(4.));
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        cx.set_reduce_motion(true);
        window.click("session-menu", cx);
    });
    assert_eq!(top(&mut cx), end);
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn shortcuts_slide_up_and_dismiss_on_outside_click(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    cx.update(|window, cx| window.click("shortcuts-help-btn", cx));
    let start = cx.debug_bounds("shortcuts-help").unwrap().top();
    advance_frame(&mut cx, 200);
    assert!(cx.debug_bounds("shortcuts-help").unwrap().top() < start);
    cx.simulate_click(gpui_kit::point(px(100.), px(120.)), Default::default());
    assert!(cx.debug_bounds("shortcuts-help").is_none());
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn dock_tabs_reverse_the_indicator_without_moving_content(cx: &mut TestAppContext) {
    let (_, mut cx) = mount(cx, false);
    let click = |cx: &mut VisualTestContext, id| {
        let center = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(center, Default::default());
        cx.run_until_parked();
    };
    advance_frame(&mut cx, 250);
    let top = cx.debug_bounds("summary-panel").unwrap().top();
    click(&mut cx, "dock-tab-1");
    let start = cx.debug_bounds("call-tree-panel").unwrap().top();
    advance_frame(&mut cx, 60);
    let moving = cx.debug_bounds("call-tree-panel").unwrap().top();
    assert_eq!(start, top);
    assert_eq!(moving, top);
    let partial = cx.debug_bounds("call-tree-indicator").unwrap().size.width;
    assert!(partial > px(0.));
    click(&mut cx, "dock-tab-0");
    assert_eq!(
        cx.debug_bounds("call-tree-indicator").unwrap().size.width,
        partial
    );
    advance_frame(&mut cx, 200);
    assert_eq!(cx.debug_bounds("summary-panel").unwrap().top(), top);
    assert_eq!(
        cx.debug_bounds("call-tree-indicator").unwrap().size.width,
        px(0.)
    );
    cx.update(|_, cx| cx.set_reduce_motion(true));
    click(&mut cx, "dock-tab-1");
    assert_eq!(cx.debug_bounds("call-tree-panel").unwrap().top(), top);
    assert!(cx.debug_bounds("call-tree-indicator").unwrap().size.width > partial);
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn sampled_analysis_switch_keeps_timed_views_available_in_a_narrow_dock(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;

    let (ws, mut cx) = mount(cx, false);
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial/runtime.jfr.json");
    let session = crate::session::load_session_with_options(
        Some(&path),
        None,
        insights_ingest::OpenOptions::default(),
    )
    .unwrap()
    .session;
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.update_live_primary(session.as_ref().clone(), cx)
        });
    });
    advance_frame(&mut cx, 250);
    assert!(ws.read_with(&cx, |ws, _| {
        ws.active_analysis().sample_profile().total_samples > 0
    }));
    let call_tree_tab = cx.debug_bounds("dock-tab-1").unwrap().center();
    cx.simulate_click(call_tree_tab, Default::default());
    advance_frame(&mut cx, 250);
    cx.simulate_resize(size(px(720.), px(600.)));
    advance_frame(&mut cx, 60);

    let panel = cx.debug_bounds("call-tree-panel").unwrap();
    let source_switch = cx.debug_bounds("analysis-source-switch").unwrap();
    assert!(source_switch.left() >= panel.left() && source_switch.right() <= panel.right());

    cx.update(|window, cx| window.click("analysis-source-timed", cx));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.analysis_mode),
        crate::panels::AnalysisMode::Timed
    );
    cx.update(|window, cx| window.click("analysis-source-samples", cx));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.analysis_mode),
        crate::panels::AnalysisMode::Samples
    );
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn analysis_views_compute_off_the_ui_executor_and_reuse_cached_rows(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.set_analysis_mode(crate::panels::AnalysisMode::Timed, cx);
            let session = ws.base.session.as_ref().clone();
            ws.update_live_primary(session, cx);
        });
    });
    let tab = cx.debug_bounds("dock-tab-1").unwrap().center();
    cx.simulate_click(tab, Default::default());
    cx.run_until_parked();

    advance_frame(&mut cx, 100);
    assert!(ws.read_with(&cx, |ws, _| {
        ws.active_analysis().cached_call_tree().is_some()
    }));

    let call_tree = ws.read_with(&cx, |ws, _| {
        ws.active_analysis().cached_call_tree().unwrap()
    });
    advance_frame(&mut cx, 100);
    let same_call_tree = ws.read_with(&cx, |ws, _| {
        ws.active_analysis().cached_call_tree().unwrap()
    });
    assert!(std::sync::Arc::ptr_eq(&call_tree, &same_call_tree));
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn hiding_focused_panels_keeps_workspace_shortcuts_live(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    advance_frame(&mut cx, 240);
    for (target, shortcut, button) in [
        ("marker-row-1", "ctrl-j", true),
        ("dock-tab-1", "ctrl-j", false),
        ("inspector-panel", "ctrl-i", false),
    ] {
        let center = cx.debug_bounds(target).unwrap().center();
        cx.simulate_click(center, Default::default());
        cx.run_until_parked();
        if button {
            cx.update(|window, cx| window.click("toggle-bottom-drawer", cx));
        } else {
            cx.simulate_keystrokes(shortcut);
        }
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(&cx, |ws, cx| ws.panel_visibility(cx)),
            (shortcut == "ctrl-i", shortcut == "ctrl-j"),
            "{target}"
        );
        cx.simulate_keystrokes(shortcut);
        cx.run_until_parked();
        assert_eq!(
            ws.read_with(&cx, |ws, cx| ws.panel_visibility(cx)),
            (true, true),
            "could not reopen {target}"
        );
        if target == "dock-tab-1" {
            assert!(cx.debug_bounds("call-tree-panel").is_some());
        }
        cx.simulate_keystrokes("ctrl-shift-p");
        assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
        cx.simulate_keystrokes("escape");
        advance_frame(&mut cx, 240);
    }
}

#[gpui_kit::test]
fn responsive_dock_preserves_focus_outside_the_hidden_panel(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.update(|window, cx| {
        let layouts = ws.read(cx).layouts.as_ref().unwrap();
        let inspector = layouts.modes[0].panels.last().unwrap();
        inspector.focus_handle(cx).focus(window, cx);
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f a");
    cx.simulate_resize(size(px(1280.), px(760.)));
    cx.simulate_resize(size(px(900.), px(600.)));
    cx.simulate_keystrokes("b");
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_query.clone()), "ab");
}

#[gpui_kit::test]
fn inspector_collapses_at_each_workspace_breakpoint(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    for (page, breakpoint) in [("ctrl-2", 1280.), ("ctrl-1", 1080.)] {
        cx.simulate_keystrokes(page);
        for width in [720., 880., breakpoint - 1., breakpoint, 1440., 1920.] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();
            assert_eq!(
                ws.read_with(&cx, |ws, cx| ws.panel_visibility(cx).1),
                width >= breakpoint
            );
        }
    }
}

#[gpui_kit::test]
fn short_comparison_keeps_the_timelines_readable_and_restores_the_saved_layout(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt;
    use insights_query::comparison::Metric;
    let (ws, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.pair.scope = Some([(0, 1_000_000); 2]);
            ws.notify_compare(cx);
        });
    });
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-b");
    advance_frame(&mut cx, 200);
    let states = |cx: &VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let layout = &ws.layouts.as_ref().unwrap().modes[1];
            (layout.analysis_visible(cx), layout.save(cx).analysis)
        })
    };
    assert_eq!(states(&cx), (false, true));
    cx.simulate_keystrokes("ctrl-j");
    advance_frame(&mut cx, 16);
    assert_eq!(states(&cx), (true, true));
    cx.update(|window, _| {
        let lanes = window.find_all("timeline-scroll");
        assert_eq!(lanes.len(), 2);
        for lane in lanes {
            // At least two complete rows plus the collapsed counter header.
            assert!(lane.bounds().size.height >= px(44.), "{:?}", lane.bounds());
        }
        let mut right = style::SIDEBAR_WIDTH;
        for id in [
            "domain",
            "metric",
            "status",
            "threshold",
            "clear-scope",
            "columns",
            "copy-row",
        ] {
            let b = window.find(id).bounds();
            assert!(b.left() >= right && b.right() <= px(720.), "{id}: {b:?}");
            right = b.right();
        }
    });
    choose_menu_item(&mut cx, "metric", 2);
    assert_eq!(ws.read_with(&cx, |ws, _| ws.pair.metric), Metric::P95);
    cx.simulate_keystrokes("ctrl-j");
    assert_eq!(states(&cx), (false, true));
    cx.simulate_resize(size(px(1280.), px(760.)));
    assert_eq!(states(&cx), (true, true));
    cx.simulate_keystrokes("ctrl-j");
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-j");
    assert_eq!(states(&cx), (true, false));
    cx.simulate_resize(size(px(1280.), px(760.)));
    assert_eq!(states(&cx), (false, false));
}

#[gpui_kit::test]
fn narrow_comparison_distinguishes_recordings_and_keeps_actions_in_view(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-b");
    advance_frame(&mut cx, 200);
    let set_names = |cx: &mut VisualTestContext, file: &str| {
        cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.base.session_path = Some(Path::new("before").join(file));
                ws.comparison.as_mut().unwrap().session_path = Some(Path::new("after").join(file));
                ws.notify_compare(cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
    };
    set_names(&mut cx, "frame.json");
    for dirs in [["before", "after"], ["after", "before"]] {
        cx.update(|window, cx| {
            for (index, dir) in dirs.into_iter().enumerate() {
                let name = window.find(("compare-filename", index));
                assert!(name.visible());
                assert_eq!(
                    name.label(),
                    Some(Path::new(dir).join("frame.json").to_string_lossy().as_ref())
                );
            }
            window.click("swap", cx);
        });
        cx.run_until_parked();
    }
    set_names(
        &mut cx,
        &format!("{}-光照.pftrace", "render-pass".repeat(12)),
    );
    for manual in [false, true] {
        if manual {
            choose_menu_item(&mut cx, "alignment", 2);
        }
        cx.update(|window, _| {
            let first = window.find(("compare-filename", 0usize)).bounds();
            let swap = window.find("swap").bounds();
            let second = window.find(("compare-filename", 1usize)).bounds();
            assert!(first.right() <= swap.left() && swap.right() <= second.left());
            let mut right = second.right();
            for id in ["toggle-link", "alignment", "scope"] {
                let bounds = window.find(id).bounds();
                assert!(
                    bounds.left() >= right && bounds.right() <= px(720.),
                    "{id}: {bounds:?}"
                );
                right = bounds.right();
            }
        });
    }
}

#[gpui_kit::test]
fn alignment_menu_toggles_pending_anchors_and_restores_automatic_alignment(
    cx: &mut TestAppContext,
) {
    let (ws, mut cx) = mount(cx, true);
    let auto = ws.read_with(&cx, |ws, _| ws.pair.anchors.unwrap());
    choose_menu_item(&mut cx, "alignment", 0);
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.pair.pending),
        [Some(auto[0]), None]
    );
    choose_menu_item(&mut cx, "alignment", 0);
    assert_eq!(ws.read_with(&cx, |ws, _| ws.pair.pending), [None; 2]);
    choose_menu_item(&mut cx, "alignment", 1);
    choose_menu_item(&mut cx, "alignment", 0);
    ws.read_with(&cx, |ws, _| {
        assert!(ws.pair.locked && ws.pair.linked);
        assert_eq!(ws.pair.pending, [None; 2]);
        assert_eq!(ws.pair.anchors, Some(auto));
    });
    choose_menu_item(&mut cx, "alignment", 2);
    ws.read_with(&cx, |ws, _| {
        assert!(ws.pair.locked && ws.pair.linked);
        assert!(ws.pair.selected.is_none());
        assert_ne!(ws.pair.anchors, Some(auto));
    });
    choose_menu_item(&mut cx, "alignment", 3);
    ws.read_with(&cx, |ws, _| {
        assert!(!ws.pair.locked && ws.pair.linked);
        assert_eq!(ws.pair.anchors, Some(auto));
    });
}

#[gpui_kit::test]
fn identical_gpu_gaps_show_recording_offsets_and_reveal_the_correct_interval(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial/base.json");
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.load_path(base, false, cx)));
    cx.run_until_parked();
    for (index, offset) in [17_700_000, 37_700_000].into_iter().enumerate() {
        cx.update(|window, cx| {
            assert!(window.try_find("device-section").is_none());
            let id = format!("inspector-gpu-bubble-{index}");
            let row = window.find(id.clone());
            let label = row.label().unwrap();
            assert!(label.contains("Tonemap → Shadows"));
            assert!(label.contains(&format!("+{:.2} ms", offset as f64 / 1e6)));
            window.click(id, cx);
        });
        cx.run_until_parked();
        ws.read_with(&cx, |ws, cx| {
            let viewport = ws.panels.timeline.read(cx).viewport;
            let (lo, hi) = viewport.visible_range();
            let start = ws.base.session.start_ns + offset;
            assert!(lo <= start && hi >= start + 2_500_000 && hi - lo < 5_000_000);
            assert!(viewport.measure_range().is_none());
        });
    }
}

#[gpui_kit::test]
fn inspector_keeps_track_warning_details_and_omits_unknown_device_fields(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let session = Arc::make_mut(&mut ws.base.session);
            session.warnings = vec![
                "Multiple GPU frame tracks with different boundaries (render-0, render-1). Select columns.track_prefix for gating.".into()
            ];
            session.device = insights_model::DeviceInfo {
                name: Some(" Unknown ".into()),
                vendor: Some(" ".into()),
                backend: None,
            };
            ws.panels.notify_all(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let warning = window.find(("gpu-frame-warning", 0usize));
        assert_eq!(
            warning.label(),
            Some(t!("ui.inspector.gpu_frame_track_conflict"))
        );
        let details = warning.description().unwrap();
        assert!(details.contains("render-0, render-1") && details.contains("columns.track_prefix"));
        assert!(window.try_find("device-section").is_none());
        ws.update(cx, |ws, cx| {
            Arc::make_mut(&mut ws.base.session).device.backend = Some("Vulkan".into());
            ws.panels.notify_all(cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert!(window.try_find("device-section").is_some());
    });
}

#[gpui_kit::test]
fn track_actions_are_keyboard_accessible_and_keep_focus_on_hide(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    let id = ws.read_with(&cx, |ws, _| ws.base.session.tracks[0].id as usize);
    let pin = ("track-pin", id);
    let hide = ("track-hide", id);
    for _ in 0..32 {
        cx.simulate_keystrokes("tab");
        if cx.update(|window, _| window.find(pin).focused() == Some(true)) {
            break;
        }
    }
    cx.update(|window, cx| {
        assert_eq!(window.find(pin).focused(), Some(true));
        assert_eq!(window.find(pin).bounds().size, size(px(22.), px(20.)));
        window.press("enter", cx);
        assert!(
            window
                .find(pin)
                .label()
                .unwrap()
                .contains(t!("ui.timeline.unpin_track"))
        );
        window.press("tab", cx);
        assert_eq!(window.find(hide).focused(), Some(true));
        window.press("space", cx);
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert!(window.try_find(pin).is_none());
        assert!(window.find("timeline-restore-hidden").visible());
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
}

#[gpui_kit::test]
fn appearance_switches_from_system_to_explicit_mode(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-,");
    cx.update(|window, cx| window.click(("pref-theme", 2usize), cx));
    cx.run_until_parked();
    let is_dark = cx.update(|window, cx| {
        assert_eq!(ws.read(cx).prefs.theme, ThemePreference::System);
        assert_eq!(cx.theme().mode, ThemeMode::from(window.appearance()));
        cx.theme().is_dark()
    });
    cx.dispatch_action(ToggleTheme);
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_ne!(ws.prefs.theme, ThemePreference::System);
        assert_ne!(cx.theme().is_dark(), is_dark);
    });
}

#[gpui_kit::test]
fn summary_menus_apply_the_chosen_filter_directly(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_query::comparison::Status;
    let (ws, mut cx) = mount(cx, true);
    choose_menu_item(&mut cx, "threshold", 3);
    assert_eq!(ws.read_with(&cx, |ws, _| ws.pair.threshold), 10.);
    choose_menu_item(&mut cx, "status", 6);
    cx.update(|window, _| {
        let status = window.find("status");
        let label = status.label().unwrap();
        assert!(
            label.contains(crate::session::status_label(Status::Unavailable)),
            "{label}"
        );
    });
    cx.simulate_keystrokes("ctrl-1");
    choose_menu_item(&mut cx, "domain", 2);
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.domain_filter),
        Some(TrackDomain::Cpu)
    );
}

#[gpui_kit::test]
fn title_bar_search_follows_clicks_and_keyboard_focus(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|window, cx| window.click("search-shortcut", cx));
    cx.simulate_keystrokes("s h a");
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_query.clone()), "sha");
    cx.simulate_keystrokes("ctrl-shift-p ctrl-f d o w");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(!ws.commands_open);
        assert_eq!(ws.search_query, "shadow");
    });
    cx.simulate_keystrokes("ctrl-shift-p ctrl-,");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(!ws.commands_open);
        assert_eq!(ws.page, AppPage::Settings);
    });
    cx.update(|window, cx| {
        let center = window.find("commands").bounds();
        assert_eq!(center.size, size(px(224.), px(28.)));
        assert_eq!(
            center.center().x,
            window.find("toolbar-content").bounds().center().x
        );
        window.click("commands", cx);
    });
    cx.simulate_keystrokes("e x t ctrl-f");
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.commands_open);
        assert_eq!(ws.command.read(cx).query(cx).as_ref(), "ext");
    });
}

#[gpui_kit::test]
fn commands_and_settings_leave_slice_search_intact(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-f s h a d o w");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    let count = ws.read_with(&cx, |ws, _| ws.search_count());
    assert!(count > 0);
    cx.update(|window, cx| window.click("commands", cx));
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    for keys in ["ctrl-,", "ctrl-2"] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        cx.update(|window, _| {
            assert!(window.try_find("search-center").is_none());
            assert!(window.try_find("toggle-inspector").is_none());
            assert!(window.try_find("toggle-bottom-drawer").is_none());
            assert!(window.find("commands").visible());
        });
        cx.simulate_keystrokes("ctrl-f");
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        let layout = ws.read_with(&cx, |ws, cx| ws.panel_visibility(cx));
        cx.simulate_keystrokes("ctrl-i ctrl-j f3 escape");
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(ws.panel_visibility(cx), layout);
            assert!(ws.search_cursor.is_none());
            assert_eq!(ws.search_query, "shadow");
            assert_eq!(ws.search_count(), count);
        });
    }
    cx.simulate_keystrokes("ctrl-1 f3");
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| ws.selected_slice.is_some()));
}

fn session_menu_has_background(window: &Window, color: gpui_kit::Hsla) -> bool {
    use gpui_kit::test::TestWindowExt;
    let bounds = window
        .find("session-menu")
        .bounds()
        .scale(window.scale_factor());
    window
        .painted_quads()
        .iter()
        .any(|quad| quad.bounds == bounds && quad.background == color.into())
}

#[gpui_kit::test]
fn session_menu_highlights_on_hover(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        cx.update(|window, cx| Theme::change(mode, Some(window), cx));
        for target in ["session-menu", "toggle-sidebar"] {
            cx.update(|window, cx| window.hover(target, cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let highlighted = session_menu_has_background(window, cx.theme().accent);
                assert_eq!(highlighted, target == "session-menu");
            });
        }
    }
}

#[gpui_kit::test]
fn session_menu_can_return_to_the_loaded_pair_without_reloading(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    let before = ws.read_with(&cx, |ws, _| (ws.pair.anchors, ws.load_generation));
    cx.simulate_keystrokes("ctrl-1");
    choose_menu_item(&mut cx, "session-menu", 0);
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!((ws.pair.anchors, ws.load_generation), before);
    });
}

#[gpui_kit::test]
fn loaded_comparison_only_shows_the_active_page_indicator(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, true);
    for (keys, active) in [
        ("ctrl-1", false),
        ("ctrl-2", true),
        ("ctrl-b", true),
        ("ctrl-1", false),
    ] {
        cx.simulate_keystrokes(keys);
        advance_frame(&mut cx, 200);
        cx.update(|window, cx| {
            let row = window.find("rail-compare");
            assert_eq!(row.label(), Some(tr("Compare")));
            let bounds = row.bounds().scale(window.scale_factor());
            let accents = window
                .painted_quads()
                .iter()
                .filter(|q| {
                    bounds.contains(&q.bounds.center())
                        && q.content_mask.bounds.contains(&q.bounds.center())
                        && q.background == cx.theme().sidebar_primary.into()
                })
                .count();
            assert_eq!(accents, usize::from(active));
        });
    }
}

#[gpui_kit::test]
fn welcome_uses_one_menu_button_with_or_without_recent_files(cx: &mut TestAppContext) {
    use gpui_kit::{point, test::TestWindowExt};
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.has_loaded_session = false;
            cx.notify();
        });
    });
    cx.run_until_parked();
    let bounds = cx.update(|window, cx| {
        let button = window.find("session-menu");
        assert_eq!(button.label(), Some(t!("ui.session_menu.open_trace")));
        assert!(button.bounds().right() < window.find("commands").bounds().left());
        assert!(window.find("welcome-open-trace").visible());
        window.click("session-menu", cx);
        button.bounds()
    });
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        let menu = window.within("popup-menu");
        assert!(menu.find_by_label(t!("ui.common.open_trace")).visible());
        assert!(
            menu.try_find_by_label(t!("ui.common.recent_files"))
                .is_none()
        );
    });
    cx.simulate_keystrokes("escape");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial/base.json");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            for i in 1..crate::theme::MAX_RECENT_FILES {
                ws.prefs
                    .record_recent_file(format!("/recordings/{i}/trace.json").into());
            }
            ws.prefs.record_recent_file(path.clone());
            cx.notify();
        });
    });
    cx.run_until_parked();
    // The folder, caption and chevron all highlight and open the same surface.
    for x in [
        bounds.left() + px(13.),
        bounds.center().x,
        bounds.right() - px(13.),
    ] {
        let position = point(x, bounds.center().y);
        cx.simulate_mouse_move(position, None, Default::default());
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(window.find("session-menu").bounds(), bounds);
            assert!(session_menu_has_background(window, cx.theme().accent));
        });
        cx.simulate_click(position, Default::default());
        advance_frame(&mut cx, 200);
        cx.update(|window, cx| {
            assert!(session_menu_has_background(
                window,
                cx.theme().sidebar_accent
            ));
            let popup = window.find("popup-menu").bounds();
            assert_eq!(popup.left(), bounds.left());
            assert!(popup.bottom() <= window.viewport_size().height);
            let menu = window.within("popup-menu");
            assert!(menu.find_by_label(t!("ui.common.open_trace")).visible());
            assert!(menu.find_by_label(&path.display().to_string()).visible());
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, _| assert!(window.try_find("popup-menu").is_none()));
    }
    choose_menu_item(&mut cx, "session-menu", 1);
    ws.read_with(&cx, |ws, _| {
        assert!(ws.has_loaded_session);
        assert_eq!(ws.base.label(), "base.json");
        assert_eq!(ws.page, AppPage::Workspace);
    });
}

#[gpui_kit::test]
fn session_menu_restores_keyboard_focus_to_the_trigger_on_escape(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("tab tab");
    for key in ["enter", "space"] {
        cx.update(|window, _| {
            let trigger = window.find("session-menu");
            assert_eq!(trigger.focused(), Some(true));
            assert_eq!(trigger.expanded(), Some(false));
        });
        cx.simulate_keystrokes(key);
        cx.update(|window, _| {
            assert!(window.find("popup-menu").visible());
            assert_eq!(window.find("session-menu").expanded(), Some(true));
            assert_eq!(window.find("session-open").selected(), Some(true));
        });
        cx.simulate_keystrokes("escape");
        cx.update(|window, _| assert!(window.try_find("popup-menu").is_none()));
    }
}

#[gpui_kit::test]
fn session_menu_closes_when_focus_or_the_page_changes(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    // The test platform only delivers blur events for an active window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    for keys in ["tab", "shift-tab", "ctrl-1", "ctrl-2"] {
        cx.update(|window, cx| window.click("session-menu", cx));
        advance_frame(&mut cx, 150);
        cx.simulate_keystrokes(keys);
        advance_frame(&mut cx, 50);
        cx.update(|window, _| {
            assert!(window.try_find("popup-menu").is_none(), "{keys}");
            assert_eq!(window.find("session-menu").expanded(), Some(false));
        });
        let page = if keys == "ctrl-1" {
            AppPage::Workspace
        } else {
            AppPage::Compare
        };
        assert_eq!(ws.read_with(&cx, |ws, _| ws.page), page);
    }
}

#[gpui_kit::test]
fn session_menu_keeps_letter_keys_from_moving_the_timeline(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    let axis =
        |cx: &VisualTestContext| ws.read_with(cx, |ws, cx| ws.timeline().read(cx).viewport.axis());
    let start = axis(&cx);
    cx.update(|window, cx| window.click("session-menu", cx));
    advance_frame(&mut cx, 200);
    cx.simulate_keystrokes("w");
    assert_eq!(axis(&cx), start);
    cx.simulate_keystrokes("escape w");
    assert_ne!(axis(&cx), start);
}

#[gpui_kit::test]
fn session_menu_scrolls_only_files_and_switches_sections_in_place(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            for i in 0..crate::theme::MAX_RECENT_FILES {
                ws.prefs
                    .record_recent_file(format!("/recordings/{i}/trace.json").into());
            }
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("session-menu", cx));
    advance_frame(&mut cx, 200);
    let height = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("popup-menu").bounds().size.height)
    };
    let closed = height(&mut cx);
    let replace = cx.update(|window, cx| {
        window.click("session-history", cx);
        window.find("session-base").bounds()
    });
    advance_frame(&mut cx, 55);
    let moving = height(&mut cx);
    advance_frame(&mut cx, 200);
    assert!(closed < moving && moving < height(&mut cx));
    cx.simulate_keystrokes("end up");
    advance_frame(&mut cx, 20);
    cx.update(|window, _| {
        let menu = window.find("popup-menu").bounds();
        assert!(menu.bottom() < window.viewport_size().height);
        assert_eq!(window.find("session-base").bounds(), replace);
        let list = window.find("session-recent-list").bounds();
        let last = window.find(("session-recent", crate::theme::MAX_RECENT_FILES - 1));
        assert_eq!(last.selected(), Some(true));
        assert!(last.bounds().top() >= list.top() && last.bounds().bottom() <= list.bottom());
        assert!(last.bounds().right() < list.right());
        assert!(list.bottom() <= window.find("session-info").bounds().top());
    });
    cx.simulate_keystrokes("down right");
    advance_frame(&mut cx, 200);
    cx.update(|window, cx| {
        assert!(window.try_find("session-recent-list").is_none());
        assert!(window.find("session-details").visible());
        let left = window.find(("session-field", 0usize));
        let right = window.find(("session-field", 1usize));
        assert_eq!(left.value(), Some("secret-base.pftrace"));
        assert_eq!(right.value(), Some("secret-head.pftrace"));
        assert_ne!(left.label(), right.label());
        assert!(left.bounds().right() < right.bounds().left());
        assert!(right.bounds().right() < window.find("popup-menu").bounds().right());
        cx.set_reduce_motion(true);
    });
    cx.simulate_keystrokes("left");
    assert_eq!(height(&mut cx), closed);
    cx.simulate_keystrokes("up right");
    cx.update(|window, _| {
        let first = window.find(("session-recent", 0usize));
        assert_eq!(first.selected(), Some(true));
        assert_eq!(
            first.bounds().top(),
            window.find("session-recent-list").bounds().top()
        );
    });
}

#[gpui_kit::test]
fn session_menu_reverses_disclosures_without_losing_selection(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.update(|window, cx| {
        ws.update(cx, |ws, _| {
            ws.prefs.record_recent_file("project/trace.json".into())
        });
        window.click("session-menu", cx);
    });
    advance_frame(&mut cx, 200);
    cx.simulate_keystrokes("end up space");
    advance_frame(&mut cx, 40);
    cx.simulate_keystrokes("end right");
    advance_frame(&mut cx, 35);
    cx.simulate_keystrokes("up right");
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        assert_eq!(window.find("session-history").expanded(), Some(true));
        assert_eq!(window.find("session-info").expanded(), Some(false));
        assert!(window.try_find("session-details").is_none());
        assert_eq!(
            window.find(("session-recent", 0usize)).selected(),
            Some(true)
        );
    });
    cx.simulate_keystrokes("left home");
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        assert_eq!(window.find("session-open").selected(), Some(true));
        assert!(window.try_find("session-recent-list").is_none());
    });
}

#[gpui_kit::test]
fn session_menu_keeps_details_keyboard_accessible_and_closes_in_place(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|window, cx| window.click("session-menu", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("end right");
    advance_frame(&mut cx, 50);
    cx.update(|window, _| {
        assert_eq!(window.find("session-info").expanded(), Some(true));
        assert!(window.find("session-details").visible());
    });
    cx.simulate_keystrokes("left");
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        assert_eq!(window.find("session-info").expanded(), Some(false));
        assert!(window.try_find("session-details").is_none());
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Workspace);
    cx.update(|window, _| assert!(window.try_find("popup-menu").is_none()));
    // External tools remain directly reachable from the command palette.
    cx.simulate_keystrokes("ctrl-shift-p e x t e r n a l enter");
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Settings);
    cx.update(|window, _| {
        let rescan = window.find("settings-rescan-tools");
        assert_eq!(rescan.focused(), Some(true));
        assert_eq!(rescan.bounds().size, size(style::CONTROL, style::CONTROL));
    });
}

#[gpui_kit::test]
fn language_switch_keeps_recordings_and_english_command_search(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_i18n::Language;
    let (ws, mut cx) = mount(cx, true);
    cx.simulate_keystrokes("ctrl-,");
    cx.update(|window, cx| window.click(("pref-language", 0usize), cx));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.prefs.language),
        Language::SimplifiedChinese
    );
    assert_eq!(t!("ui.common.settings"), "设置");
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Compare);
    cx.simulate_keystrokes("ctrl-shift-p o p e n space s e t t i n g s enter");
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Settings);
    cx.update(|window, cx| window.click(("pref-language", 1usize), cx));
    cx.run_until_parked();
    assert_eq!(t!("ui.common.settings"), "Settings");
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.prefs.language),
        Language::English
    );
}

#[gpui_kit::test]
fn settings_tabs_have_one_tab_stop_and_a_reversible_indicator(cx: &mut TestAppContext) {
    use gpui_kit::{Role, test::TestWindowExt};
    let (_, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-,");
    let indicator = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.find("settings-indicator").bounds().center().x)
    };
    let general = indicator(&mut cx);
    let tools = cx.update(|window, _| {
        let tab = window.find("settings-general");
        assert_eq!(tab.role(), Some(Role::Tab));
        assert_eq!(tab.selected(), Some(true));
        assert_eq!(tab.focused(), Some(true));
        assert_eq!(general, tab.bounds().center().x);
        window.find("settings-tools").bounds().center().x
    });
    cx.simulate_keystrokes("right");
    advance_frame(&mut cx, 30);
    let partial = indicator(&mut cx);
    assert!(general < partial && partial < tools);
    cx.simulate_keystrokes("left");
    assert_eq!(indicator(&mut cx), partial);
    advance_frame(&mut cx, 180);
    assert_eq!(indicator(&mut cx), general);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.simulate_keystrokes("end");
    assert_eq!(indicator(&mut cx), tools);
    cx.simulate_keystrokes("tab");
    cx.update(|window, _| {
        assert_eq!(window.find("settings-rescan-tools").focused(), Some(true));
    });
    cx.simulate_keystrokes("shift-tab home tab");
    cx.update(|window, _| {
        assert_eq!(window.find(("pref-theme", 0usize)).focused(), Some(true));
    });
}

#[gpui_kit::test]
fn discovered_paths_are_copyable_but_have_no_uninstall_action(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    let path = "/opt/tools/perfetto/bin/trace_processor_shell";
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.downloads[0].status.instances.clear();
            for part in &mut ws.downloads[0].components {
                part.source = PathSource::Auto;
                part.invalid = false;
                part.path = Some(if part.kind == ToolKind::TraceProcessor {
                    path.into()
                } else {
                    "/opt/tools/perfetto/bin/perfetto".into()
                });
            }
            ws.open_settings(SettingsSection::Tool(ToolKind::TraceProcessor), window, cx);
        });
    });
    advance_frame(&mut cx, 200);
    cx.simulate_keystrokes("tab");
    cx.update(|window, cx| {
        let path_label = window.find("path-INSIGHTS_TRACE_PROCESSOR");
        assert_eq!(path_label.label(), Some(path));
        assert_eq!(path_label.focused(), Some(true));
        assert!(window.find("focused-tool-path").visible());
        assert!(window.try_find("perfetto-User-remove").is_none());
        assert!(window.try_find("perfetto-System-remove").is_none());
        assert!(window.try_find(("tool-primary", 0usize)).is_none());
        assert!(window.find("folder-INSIGHTS_TRACE_PROCESSOR").visible());
        window.click("copy-INSIGHTS_TRACE_PROCESSOR", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some(path)
        );
    });
}

#[gpui_kit::test]
fn settings_jobs_survive_tab_changes_and_check_cancellation_is_scoped(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_tools::{
        downloads::{Action, InstallProgress, Scope},
        process::CancelToken,
    };
    let (ws, mut cx) = mount(cx, false);
    let tokens = [CancelToken::new(), CancelToken::new(), CancelToken::new()];
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.sidebar_expanded = true;
            let mut checks = tools::UpdateChecks::new(cx);
            checks.total = 2;
            ws.update_checks = Some(checks);
            ws.downloads[0].running = Some((ToolAction::Check, tokens[0].clone()));
            ws.downloads[1].running = Some((ToolAction::Check, tokens[1].clone()));
            ws.downloads[2].running = Some((
                ToolAction::Manage(Scope::User, Action::Install),
                tokens[2].clone(),
            ));
            ws.downloads[2].progress = Some(InstallProgress::Downloading(47));
            ws.open_settings(SettingsSection::ExternalTools, window, cx);
        });
    });
    cx.run_until_parked();
    advance_frame(&mut cx, 100);
    cx.update(|window, _| {
        assert!(window.try_find("tool-check-spinner").is_none());
        assert!(window.try_find(("tool-progress", 0usize)).is_none());
        assert!(window.find(("tool-progress", 2usize)).visible());
        let count = window.find("tool-check-count").bounds();
        assert!(count.left() > window.find("settings-tools").bounds().right());
        assert!(count.right() <= window.find("settings-rescan-tools").bounds().left());
    });
    cx.simulate_keystrokes("ctrl-,");
    cx.update(|window, _| {
        assert_eq!(
            window.find("workspace-status").label(),
            Some("RenderDoc · 47%")
        );
    });
    cx.simulate_keystrokes("right");
    advance_frame(&mut cx, 200);
    cx.update(|window, cx| {
        assert!(window.find("tool-check-spinner").visible());
        assert!(window.find(("tool-progress", 2usize)).visible());
        assert_eq!(
            window.find("workspace-status").label(),
            Some(t!("ui.workspace.ready"))
        );
        window.click(("tool-cancel", 0usize), cx);
        assert!(tokens[0].is_cancelled());
        assert!(!tokens[1].is_cancelled());
        window.click("settings-check-updates", cx);
        assert!(tokens[1].is_cancelled());
        assert!(!tokens[2].is_cancelled());
    });
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.downloads[2].progress = Some(InstallProgress::Verifying);
            App::notify(cx, ws.settings.entity_id());
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert!(window.try_find(("tool-progress", 2usize)).is_none());
    });
    cx.simulate_keystrokes("ctrl-1");
    cx.update(|window, _| {
        let expected = format!("RenderDoc · {}", t!("ui.settings.verifying"));
        assert_eq!(
            window.find("workspace-status").label(),
            Some(expected.as_str())
        );
    });
}

#[gpui_kit::test]
fn settings_center_both_tabs_and_fit_collapsed_tools(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-,");
    let scroll = ws.read_with(&cx, |ws, cx| ws.settings.read(cx).scroll_handle().clone());
    for (width, rail) in [(1280., style::RAIL_WIDTH), (720., style::SIDEBAR_WIDTH)] {
        cx.simulate_resize(size(px(width), px(460.)));
        advance_frame(&mut cx, 200);
        let bounds = scroll.bounds();
        assert_eq!(bounds.left(), rail);
        assert_eq!(bounds.right(), px(width));
        let general = scroll.bounds_for_item(0).unwrap();
        assert_eq!(general.center().x, bounds.center().x);
        assert!(general.left() >= rail + px(20.));
        assert!(general.size.width <= px(1040.));
        cx.update(|window, _| {
            let cache = window.find("storage-cache-more").bounds();
            let tools = window.find("storage-tools-more").bounds();
            assert!(window.try_find("settings-clear-cache").is_none());
            assert!(tools.bottom() <= bounds.bottom());
            assert!(cache.bottom() < tools.top());
            assert_eq!(cache.right(), tools.right());
            assert!(tools.right() <= general.right());
            for id in ["cache", "tools"] {
                let path = window.find(format!("storage-{id}-path")).bounds();
                let choose = window.find(format!("storage-{id}-choose")).bounds();
                assert!(path.size.width > px(140.));
                assert!(path.right() <= choose.left());
                assert!(choose.right() <= tools.left());
            }
            assert!(window.find("frame-budget").bounds().right() <= general.right());
            assert!(window.try_find("settings-rescan-tools").is_none());
        });
        cx.simulate_keystrokes("right");
        advance_frame(&mut cx, 200);
        let (tools, count) = ws.read_with(&cx, |ws, cx| {
            (
                ws.settings.read(cx).scroll_handle().clone(),
                ws.downloads.len(),
            )
        });
        assert_eq!(tools.offset().y, px(0.));
        for index in 0..count {
            let section = tools.bounds_for_item(index).unwrap();
            assert_eq!(section.center().x, bounds.center().x);
            assert_eq!(section.size.width, general.size.width);
            if index < 8 {
                assert!(section.bottom() <= tools.bounds().bottom());
            }
        }
        cx.simulate_keystrokes("home ctrl-b");
    }
}

#[gpui_kit::test]
fn settings_storage_menus_copy_the_full_path_with_the_keyboard(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-b ctrl-,");
    advance_frame(&mut cx, 200);
    let home = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
    let cache = home.join("projects/graphics/performance-testing/data/replay/frames/cache");
    let tools = home.join("projects/graphics/performance-testing/data/tools");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.storage.cache.root = Some(cache.clone());
            ws.storage.cache.bytes = 2_512_559_197;
            ws.storage.tools = Some(tools.clone());
            App::notify(cx, ws.settings.entity_id());
        });
    });
    advance_frame(&mut cx, 200);
    for (name, path) in [("cache", cache), ("tools", tools)] {
        cx.update(|window, cx| {
            let item = window.find(format!("storage-{name}-path"));
            assert!(item.label().unwrap().ends_with(path.to_str().unwrap()));
            assert!(
                item.bounds().right()
                    <= window
                        .find(format!("storage-{name}-choose"))
                        .bounds()
                        .left()
            );
            window.click(format!("storage-{name}-more"), cx);
        });
        advance_frame(&mut cx, 200);
        cx.simulate_keystrokes("down enter");
        advance_frame(&mut cx, 200);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            path.to_str()
        );
    }
}

#[gpui_kit::test]
fn settings_fit_minimum_window_and_apply_preferences(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    let scroll = ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Settings);
        ws.settings.read(cx).scroll_handle().clone()
    });
    assert_eq!(scroll.offset().y, px(0.));
    let bounds = scroll.bounds();
    assert!(scroll.bounds_for_item(0).unwrap().bottom() <= bounds.bottom());
    cx.update(|window, cx| {
        for id in ["pref-default-inspector", "pref-default-bottom"] {
            let checkbox = window.find(id);
            assert!(checkbox.visible() && checkbox.bounds().bottom() <= bounds.bottom());
            assert_eq!(checkbox.checked(), Some(true));
        }
        assert_eq!(
            window.find(("pref-fps", 4usize)).bounds().size.height,
            style::CONTROL
        );
        window.click(("pref-fps", 4usize), cx);
        window.click(("pref-unit", 2usize), cx);
        window.click(("pref-wheel", 1usize), cx);
        window.click("pref-default-inspector", cx);
        window.click("pref-default-bottom", cx);
    });
    cx.simulate_keystrokes("ctrl-, tab tab");
    cx.update(|window, cx| {
        assert_eq!(window.find(("pref-theme", 1usize)).focused(), Some(true));
        window.press("space", cx);
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.prefs.target_fps, 144);
        assert_eq!(ws.prefs.time_unit, crate::theme::TimeUnit::Us);
        assert!(!ws.prefs.wheel_zoom);
        assert!(!ws.prefs.default_inspector_open && !ws.prefs.default_bottom_open);
        assert_eq!(ws.prefs.theme, ThemePreference::Light);
        assert!(!cx.theme().is_dark());
        assert_eq!(cx.theme().radius, px(2.));
        assert_eq!(cx.theme().radius_lg, px(4.));
        assert!(!cx.theme().shadow);
    });
    cx.simulate_keystrokes("ctrl-1 ctrl-,");
    cx.update(|window, _| {
        assert_eq!(window.find("pref-default-inspector").checked(), Some(false));
        assert_eq!(window.find("pref-default-bottom").checked(), Some(false));
    });
}

#[gpui_kit::test]
fn settings_jump_to_component_and_manage_both_installations(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_tools::downloads::{Instance, PathState, Scope};
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.sidebar_expanded = true;
            let row = &mut ws.downloads[0];
            row.status.instances = Scope::ALL
                .into_iter()
                .map(|scope| Instance {
                    scope,
                    version: "v60.0".into(),
                    directory: "/example/tools/perfetto".into(),
                    healthy: false,
                    path: if scope == Scope::User {
                        PathState::On
                    } else {
                        PathState::Preexisting
                    },
                })
                .collect();
            row.components[0].source = PathSource::Saved;
            row.components[0].path = Some("/custom/trace_processor_shell".into());
            ws.open_settings(SettingsSection::Tool(ToolKind::Perfetto), window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert_eq!(window.find(("tool-expand", 0usize)).focused(), Some(true));
        // There is no ambiguous one-click action for a dual installation.
        assert!(window.try_find(("tool-primary", 0usize)).is_none());
        for scope in ["User", "System"] {
            for op in ["install", "folder", "remove"] {
                let button = window.find(format!("perfetto-{scope}-{op}"));
                assert!(button.visible() && button.bounds().right() <= px(700.));
            }
        }
        let undo = window.find("perfetto-User-terminal");
        assert_eq!(undo.checked(), Some(true));
        assert_ne!(undo.disabled(), Some(true));
        let existing = window.find("perfetto-System-terminal");
        assert_eq!(existing.checked(), Some(true));
        assert_eq!(existing.disabled(), Some(true));
        for id in ["choose-INSIGHTS_PERFETTO", "reset-INSIGHTS_TRACE_PROCESSOR"] {
            let button = window.find(id);
            assert!(button.visible() && button.bounds().right() <= px(720.));
        }
    });
}

#[gpui_kit::test]
fn managing_installed_tools_confirms_the_selected_scope_before_replacing_files(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt;
    use insights_tools::downloads::{Instance, PathState, Scope};
    let (ws, mut cx) = mount(cx, false);
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.downloads[0].status.instances = Scope::ALL
                .into_iter()
                .map(|scope| Instance {
                    scope,
                    version: "v60.0".into(),
                    directory: format!("/example/{scope:?}/perfetto").into(),
                    healthy: true,
                    path: PathState::Off,
                })
                .collect();
            ws.open_settings(SettingsSection::Tool(ToolKind::Perfetto), window, cx);
        });
    });
    advance_frame(&mut cx, 200);
    for (id, scope) in [
        ("perfetto-User-install", t!("ui.settings.current_user")),
        ("perfetto-System-remove", t!("ui.settings.all_users")),
    ] {
        cx.update(|window, cx| window.click(id, cx));
        let (question, _) = cx.pending_prompt().unwrap();
        assert!(
            question.contains("Perfetto") && question.contains(scope),
            "{question}"
        );
        cx.simulate_prompt_answer(t!("ui.load.cancel"));
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            assert!(ws.downloads[0].running.is_none());
            assert_eq!(ws.downloads[0].status.instances.len(), 2);
        });
    }
}

#[gpui_kit::test]
fn tool_disclosure_reverses_and_respects_reduced_motion(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-, right");
    cx.run_until_parked();
    let scroll = ws.read_with(&cx, |ws, cx| ws.settings.read(cx).scroll_handle().clone());
    let height = || scroll.bounds_for_item(0).unwrap().size.height;
    let closed = height();
    let button = ("tool-expand", 0usize);
    cx.update(|window, cx| {
        assert_eq!(window.find(button).expanded(), Some(false));
        // The empty area after the name is part of the disclosure trigger.
        window.click(button, cx);
    });
    advance_frame(&mut cx, 32);
    let partial = height();
    assert!(partial > closed);
    cx.update(|window, cx| {
        assert_eq!(window.find(button).expanded(), Some(true));
        assert_eq!(window.find(button).focused(), Some(true));
        window.press("space", cx);
    });
    assert_eq!(height(), partial);
    advance_frame(&mut cx, 200);
    assert_eq!(height(), closed);
    cx.update(|window, cx| {
        assert!(window.try_find("choose-INSIGHTS_PERFETTO").is_none());
        window.press("enter", cx);
    });
    advance_frame(&mut cx, 200);
    let expanded = height();
    assert!(expanded > partial);
    cx.update(|window, cx| {
        assert!(window.find("choose-INSIGHTS_PERFETTO").visible());
        cx.set_reduce_motion(true);
        window.click(button, cx);
    });
    assert_eq!(height(), closed);
    cx.update(|window, cx| window.click(button, cx));
    assert_eq!(height(), expanded);
}

#[gpui_kit::test]
fn tool_install_is_inline_and_disclosure_scroll_stops_on_focus_change(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_tools::{
        downloads::{Action, Scope},
        process::CancelToken,
    };
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.downloads[0].status.instances.clear();
            ws.downloads[0].components[0].path = Some("/opt/perfetto/trace_processor_shell".into());
            ws.downloads[0].components[1].path = None;
            // Only Perfetto could be checked. All other supported suites are busy.
            for row in &mut ws.downloads[1..] {
                if row.status.package.update_checkable() {
                    row.running = Some((
                        ToolAction::Manage(Scope::User, Action::Install),
                        CancelToken::new(),
                    ));
                }
            }
            ws.open_settings(SettingsSection::ExternalTools, window, cx);
        });
    });
    cx.run_until_parked();
    let (scroll, last, last_component) = ws.read_with(&cx, |ws, cx| {
        let suite = ws.downloads.last().unwrap().status.package;
        (
            ws.settings.read(cx).scroll_handle().clone(),
            ws.downloads.len() - 1,
            suite.components.last().unwrap().environment_variable(),
        )
    });
    let trigger = ("tool-expand", 0usize);
    cx.update(|window, cx| {
        let install = ("tool-primary", 0usize);
        assert!(window.find(trigger).bounds().right() < window.find(install).bounds().left());
        window.click(install, cx);
    });
    cx.run_until_parked();
    cx.update(|window, _| {
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(window.find(("scope-user", 0usize)).checked(), Some(true));
        assert_eq!(window.find(("scope-user", 0usize)).focused(), Some(true));
        assert_eq!(window.find(trigger).expanded(), Some(false));
    });
    cx.simulate_keystrokes("right");
    cx.update(|window, _| {
        assert_eq!(window.find(("scope-system", 0usize)).checked(), Some(true));
        assert_eq!(window.find(("scope-system", 0usize)).focused(), Some(true));
        assert_eq!(window.find("settings-check-updates").disabled(), Some(true));
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, _| {
        assert!(window.try_find(("scope-install", 0usize)).is_none());
        assert_ne!(window.find("settings-check-updates").disabled(), Some(true));
        assert_eq!(window.find(trigger).focused(), Some(true));
    });
    assert!(ws.read_with(&cx, |ws, _| ws.downloads[0].running.is_none()));
    cx.update(|window, cx| window.click(trigger, cx));
    advance_frame(&mut cx, 24);
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    cx.update(|window, _| {
        assert_eq!(window.find(("tool-primary", 0usize)).focused(), Some(true));
    });
    cx.update(|_, cx| {
        scroll.scroll_to_bottom();
        App::notify(cx, ws.read(cx).settings.entity_id());
    });
    cx.run_until_parked();
    let bottom = scroll.offset().y;
    advance_frame(&mut cx, 200);
    assert_eq!(scroll.offset().y, bottom);
    // Expansion changed the content height after focus moved. Scroll to the new end.
    cx.update(|_, cx| {
        scroll.scroll_to_bottom();
        App::notify(cx, ws.read(cx).settings.entity_id());
    });
    cx.run_until_parked();
    let next = ("tool-expand", last);
    cx.update(|window, cx| window.click(next, cx));
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        assert_eq!(window.find(trigger).expanded(), Some(false));
        assert_eq!(window.find(next).expanded(), Some(true));
        assert_eq!(window.find(next).focused(), Some(true));
        assert!(window.find(format!("choose-{last_component}")).visible());
    });
    let suite = scroll.bounds_for_item(last).unwrap();
    assert!(suite.bottom() + scroll.offset().y <= scroll.bounds().bottom());
}

#[gpui_kit::test]
fn settings_tool_links_scroll_once_and_follow_keyboard_focus(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    let anchors = ws.read_with(&cx, |ws, _| ws.pair.anchors);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.simulate_keystrokes("ctrl-shift-p e x t e r n a l enter");
    cx.run_until_parked();
    let scroll = ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Settings);
        assert!(!ws.commands_open);
        ws.settings.read(cx).scroll_handle().clone()
    });
    let jump = scroll.offset().y;
    assert_eq!(jump, px(0.));
    assert_eq!(
        scroll.bounds_for_item(0).unwrap().top() + jump,
        scroll.bounds().top()
    );
    cx.update(|window, _| {
        let button = window.find("settings-rescan-tools");
        assert_eq!(button.focused(), Some(true));
        assert!(button.visible());
    });
    cx.update(|window, cx| window.press("space", cx));
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| {
        ws.status_message
            .as_deref()
            .is_some_and(|message| message.starts_with("Tool scan complete"))
    }));
    let last_idx = ws.read_with(&cx, |ws, _| ws.downloads.len() - 1);
    cx.update(|window, cx| window.click(("tool-expand", 0usize), cx));
    advance_frame(&mut cx, 200);
    for _ in 0..(ToolKind::ALL.len() * 4) {
        if cx.update(|window, _| window.find(("tool-expand", last_idx)).focused() == Some(true)) {
            break;
        }
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
    }
    let bottom = scroll.offset().y;
    assert!(bottom < jump);
    cx.update(|window, _| {
        let last = window.find(("tool-expand", last_idx));
        assert!(last.visible() && last.bounds().right() <= scroll.bounds().right());
        assert_eq!(last.focused(), Some(true));
    });
    cx.dispatch_action(RescanTools);
    cx.dispatch_action(ToggleTheme);
    cx.run_until_parked();
    assert_eq!(scroll.offset().y, bottom);
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    assert_eq!(scroll.offset().y, bottom);
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert_eq!(scroll.offset().y, bottom);
    cx.update(|window, _| {
        assert_eq!(window.find(("tool-expand", 0usize)).expanded(), Some(true));
        assert_eq!(window.find("settings-tools").focused(), Some(true));
    });
    cx.simulate_keystrokes("ctrl-2");
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(ws.pair.anchors, anchors);
    });
}

#[gpui_kit::test]
fn open_capture_reveals_unbound_and_ambiguous_files_without_guessing(cx: &mut TestAppContext) {
    use insights_ingest::{
        binding::resolve,
        manifest::{LinkedAsset, ManifestAssetKind},
    };
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let frame = &ws.base.session.frames[0];
            ws.focus_debug_frame(None, (frame.start_ns, frame.end_ns), cx);
            ws.base.linked_assets = Arc::new(vec![LinkedAsset {
                path: "first.rdc".into(),
                columns: Default::default(),
                kind: ManifestAssetKind::RenderDoc,
                rdc_metadata: Some(Default::default()),
                label: None,
                binding: None,
            }]);
            ws.base.resolutions = Arc::new(vec![None]);
        })
    });
    cx.simulate_keystrokes("ctrl-i ctrl-enter");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.panel_visibility(cx).1);
        assert!(ws.status_message.as_deref().unwrap().contains("bind it"));
    });
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let ctx = ws.debug_context(None, cx);
            let binding = ctx.manual_binding(&ws.base.session).unwrap();
            let resolution = resolve(&ws.base.session, &binding);
            let mut first = ws.base.linked_assets[0].clone();
            first.binding = Some(binding);
            let mut second = first.clone();
            second.path = "second.rdc".into();
            ws.base.linked_assets = Arc::new(vec![first, second]);
            ws.base.resolutions = Arc::new(vec![Some(resolution.clone()), Some(resolution)]);
        })
    });
    cx.simulate_keystrokes("ctrl-i ctrl-enter");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.panel_visibility(cx).1);
        assert!(
            ws.status_message
                .as_deref()
                .unwrap()
                .contains("Several matching captures")
        );
    });
    cx.simulate_keystrokes("ctrl-shift-c");
    let text = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(text.contains("Frame #") && !text.contains(".rdc"));
}

#[gpui_kit::test]
fn debug_context_tracks_the_selected_side_and_does_not_move_viewports(cx: &mut TestAppContext) {
    use insights_ingest::{
        binding::resolve,
        manifest::{LinkedAsset, ManifestAssetKind},
    };
    let (ws, mut cx) = mount(cx, true);
    let axes = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            for i in 0..2 {
                let context = ws.debug_context(Some(i), cx);
                let mut binding = context.manual_binding(&ws.slot(Some(i)).session).unwrap();
                binding.event_id = Some(11 + i as u64);
                let slot = if i == 0 {
                    &mut ws.base
                } else {
                    ws.comparison.as_mut().unwrap()
                };
                slot.resolutions =
                    std::sync::Arc::new(vec![Some(resolve(&slot.session, &binding))]);
                slot.linked_assets = std::sync::Arc::new(vec![LinkedAsset {
                    path: format!("capture-{i}.rdc").into(),
                    columns: Default::default(),
                    kind: ManifestAssetKind::RenderDoc,
                    rdc_metadata: Some(Default::default()),
                    label: None,
                    binding: Some(binding),
                }]);
            }
            ws.pair
                .timelines
                .each_ref()
                .map(|t| t.read(cx).viewport.axis())
        })
    });
    for i in 0..2 {
        cx.update(|_, cx| ws.update(cx, |ws, _| ws.pair.active = i));
        cx.simulate_keystrokes("ctrl-shift-c");
        cx.run_until_parked();
        let text = cx.read_from_clipboard().unwrap().text().unwrap();
        assert!(text.contains(&format!("capture-{i}.rdc")), "{text}");
        assert!(text.contains(&format!("EID {}", 11 + i)), "{text}");
        assert!(!text.contains(&format!("capture-{}.rdc", 1 - i)));
        ws.read_with(&cx, |ws, cx| {
            assert_eq!(
                axes,
                ws.pair
                    .timelines
                    .each_ref()
                    .map(|t| t.read(cx).viewport.axis())
            )
        });
    }
    cx.simulate_keystrokes("ctrl-1");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let slice = ws.pair.instances[0].clone().unwrap();
            ws.select_slice_instance(slice, cx);
        })
    });
    cx.run_until_parked();
    cx.dispatch_action(WorkbenchCommand::CopyDebugContext);
    assert!(
        cx.read_from_clipboard()
            .unwrap()
            .text()
            .unwrap()
            .contains("EID 11")
    );
}

#[gpui_kit::test]
fn external_tool_navigation_preserves_the_current_comparison(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    cx.run_until_parked();
    let state = |ws: &Workspace| {
        assert!(!ws.pair.rows.is_empty());
        (
            ws.pair.anchors.unwrap(),
            ws.pair.selected.clone(),
            ws.pair
                .instances
                .each_ref()
                .map(|s| s.as_ref().map(|v| v.start_ns)),
        )
    };
    let before = ws.read_with(&cx, |ws, _| state(ws));
    cx.dispatch_action(WorkbenchCommand::ExternalToolsSettings);
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Settings);
        assert!(ws.settings.read(cx).showing_tools());
    });
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(state(ws), before);
    });
}

#[gpui_kit::test]
fn palette_accepts_navigation_letters_and_escape(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_keystrokes("f o c u s");
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.commands_open);
        assert_eq!(ws.command.read(cx).query(cx).as_ref(), "focus");
    });
    cx.simulate_keystrokes("escape");
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.command.read(cx).query(cx).is_empty())
    });
    cx.simulate_keystrokes("escape");
    assert!(!ws.read_with(&cx, |ws, _| ws.commands_open));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_keystrokes("f o c u s space l a y enter");
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.panel_visibility(cx), (false, false))
    });
    cx.dispatch_action(WorkbenchCommand::DefaultLayout);
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.panel_visibility(cx), (true, true))
    });
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_keystrokes("s h a d o w");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_query, "shadow");
        assert!(ws.search_count() > 0);
    });
    cx.simulate_keystrokes("enter");
    ws.read_with(&cx, |ws, _| assert!(ws.selected_slice.is_some()));
}

#[gpui_kit::test]
fn dock_state_roundtrip_keeps_panels_and_excludes_capture_state(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            let modes = &ws.layouts.as_ref().unwrap().modes;
            for (i, mode) in modes.iter().enumerate() {
                let names = if i == 0 { SINGLE } else { DUAL };
                let saved = mode.save(cx);
                let data = serde_json::to_string(&saved).unwrap();
                assert!(!data.contains("secret-"));
                let roundtrip: SavedLayout = serde_json::from_str(&data).unwrap();
                assert!(valid_tree(&roundtrip.tree, names));
                assert!(!valid_tree(
                    &roundtrip.tree,
                    if i == 0 { DUAL } else { SINGLE }
                ));
                let mut invalid = roundtrip.tree.clone();
                invalid.version = Some(VERSION + 1);
                assert!(!valid_tree(&invalid, names));
                let PanelInfo::Stack { sizes, .. } = &roundtrip.tree.center.info else {
                    panic!()
                };
                assert!(
                    sizes[0] > sizes[1],
                    "offscreen timeline must keep its space"
                );
                mode.area
                    .update(cx, |area, cx| area.load(roundtrip.tree, window, cx))
                    .unwrap();
                assert!((0..names.len()).all(|id| mode.present(id, cx)));
            }
        })
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn linked_views_swap_references_and_keep_workspace_selection_separate(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    let anchors = ws.read_with(&cx, |ws, _| {
        assert!(ws.pair.linked);
        assert_eq!(
            ws.pair.selected.as_ref().unwrap().path.last().unwrap(),
            "GBuffer"
        );
        ws.pair.anchors.unwrap()
    });
    cx.simulate_keystrokes("w d");
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let [a, b] = ws.pair.timelines.each_ref().map(|p| p.read(cx).viewport);
            assert_eq!(a.visible_duration(), b.visible_duration());
            assert_eq!(
                a.axis().0 - anchors[0] as i128,
                b.axis().0 - anchors[1] as i128
            );
            let guides =
                |ws: &Workspace| [0, 1].map(|i| ws.timeline_reference(TimelineTarget::Compare(i)));
            assert_eq!(guides(ws), [None, None]);
            ws.set_anchor(0, cx);
            assert_eq!(guides(ws), [Some(anchors[0].into()), None]);
            ws.set_anchor(1, cx);
            assert!(ws.pair.locked);
            assert_eq!(guides(ws), anchors.map(|ns| Some(ns.into())));
            assert_eq!(
                ws.timeline_reference(TimelineTarget::Source(SourceId::PRIMARY)),
                None
            );
            ws.swap_comparison(cx);
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.pair.anchors, Some([anchors[1], anchors[0]]));
            assert_eq!(ws.base.label(), "secret-head.pftrace");
            assert!(ws.selection.is_none());
            ws.align_slowest_frame(cx);
            assert!(ws.pair.linked);
            let base = &ws.base.session.frames;
            let head = &ws.comparison.as_ref().unwrap().session.frames;
            assert_eq!(
                ws.pair.anchors,
                Some([base[3].start_ns, head.last().unwrap().start_ns])
            );
            assert_eq!(base[3].frame_number, 303);
        })
    });
}

#[gpui_kit::test]
fn compare_reference_preserves_independent_zoom_and_measurements(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    let anchors = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let anchors = ws.pair.anchors.unwrap();
            ws.set_anchor(0, cx);
            ws.pair.active = 1;
            ws.pair.timelines[1].update(cx, |panel, _| {
                panel.viewport.set_axis(0, 1_000_000);
            });
            ws.set_anchor(1, cx);
            for (panel, anchor) in ws.pair.timelines.iter().zip(anchors) {
                let (lo, hi) = panel.read(cx).viewport.axis();
                assert_eq!(hi - lo, 1_000_000);
                assert_eq!((lo + hi) / 2, i128::from(anchor));
            }
            ws.toggle_link(cx);
            for (i, panel) in ws.pair.timelines.iter().enumerate() {
                panel.update(cx, |panel, _| {
                    panel.viewport.set_axis(0, (i as i128 + 1) * 1_000_000);
                    panel
                        .viewport
                        .set_measure_range(Some((anchors[i], anchors[i] + 100)));
                });
            }
            anchors
        })
    });
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("pair-reference", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(!ws.pair.linked && ws.pair.locked);
        assert_eq!(ws.pair.active, 1);
        for (i, panel) in ws.pair.timelines.iter().enumerate() {
            let view = panel.read(cx).viewport;
            let (lo, hi) = view.axis();
            assert_eq!((lo + hi) / 2, i128::from(anchors[i]));
            assert_eq!(hi - lo, (i as i128 + 1) * 1_000_000);
            assert_eq!(view.measure_range(), Some((anchors[i], anchors[i] + 100)));
        }
    });
}

#[gpui_kit::test]
fn slice_search_distinguishes_unvisited_matches_and_no_matches(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_keystrokes("ctrl-f g b u f f e r");
    advance_frame(&mut cx, 80);
    ws.read_with(&cx, |ws, _| {
        let count = ws.search_count();
        assert!(count > 1);
        assert_eq!(ws.search_cursor, None);
        assert_eq!(
            ws.search_labels(count, false).0,
            tf!("ui.toolbar.matches", count = count)
        );
    });
    cx.simulate_keystrokes("enter");
    ws.read_with(&cx, |ws, _| {
        let count = ws.search_count();
        assert_eq!(ws.search_labels(count, true).0, format!("1/{count}"));
    });
    cx.simulate_keystrokes("ctrl-f ctrl-a z z z z");
    advance_frame(&mut cx, 80);
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 0);
        assert_eq!(ws.search_labels(0, true).0, t!("ui.toolbar.no_matches"));
    });
    cx.update(|window, _| {
        assert_eq!(window.find("search-prev").disabled(), Some(true));
        assert_eq!(window.find("search-next").disabled(), Some(true));
    });
}

#[gpui_kit::test]
fn search_queues_enter_and_wraps_across_captures(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_keystrokes("g b u f f e r enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.search_matches.iter().all(|hits| !hits.is_empty()));
        assert_eq!(ws.search_cursor, Some(0));
        assert_eq!(ws.pair.active, 0);
    });
    cx.simulate_keystrokes("shift-f3");
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(ws.search_cursor, Some(ws.search_count() - 1));
        assert_eq!(ws.pair.active, 1);
        assert_eq!(ws.pair.instances[1].as_ref().unwrap().name, "GBuffer");
    });
    cx.simulate_keystrokes("f3");
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.pair.active, 0);
        assert!(ws.selected_slice.is_none());
    });
}

#[gpui_kit::test]
fn scoped_samples_keep_the_reference_and_auto_restores_full_capture_alignment(
    cx: &mut TestAppContext,
) {
    let (ws, mut cx) = mount(cx, true);
    let (anchors, axes) = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.set_anchor(0, cx);
            ws.set_anchor(1, cx);
            let anchors = ws.pair.anchors.unwrap();
            let axes = ws
                .pair
                .timelines
                .each_ref()
                .map(|p| p.read(cx).viewport.axis());
            let period = ws.base.session.frames[0].duration_ns();
            let offset = if anchors.iter().all(|&start| start > period) {
                -(period as i64)
            } else {
                period as i64
            };
            let t = anchors[0].saturating_add_signed(offset);
            ws.pair.timelines[0].update(cx, |p, _| {
                p.viewport.set_measure_range(Some((t, t + 500_000)))
            });
            ws.compare_selection(cx);
            assert!(ws.pair.loading);
            assert!(ws.pair.instances.iter().all(Option::is_none));
            (anchors, axes)
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.pair.anchors, Some(anchors));
            assert_eq!(
                ws.pair
                    .timelines
                    .each_ref()
                    .map(|p| p.read(cx).viewport.axis()),
                axes
            );
            let ranges = ws.pair.scope.unwrap();
            for (i, (lo, hi)) in ranges.into_iter().enumerate() {
                let slice = ws.pair.instances[i].as_ref().unwrap();
                assert!(slice.start_ns < hi && slice.end_ns() > lo);
                assert_ne!(slice.start_ns, anchors[i]);
            }
            assert!(!ws.pair.rows.is_empty());
            ws.reset_alignment(cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.pair.scope.is_none());
        assert!(!ws.pair.rows.is_empty());
        assert!(!ws.pair.locked && ws.pair.linked);
        assert_eq!(ws.pair.anchors, Some(anchors));
    });
}

#[gpui_kit::test]
fn failed_loads_keep_both_sessions_and_retry_only_the_requested_side(cx: &mut TestAppContext) {
    use super::super::load::{LoadRequest, LoadTarget};
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base.json");
    let head = dir.path().join("head.json");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(
                vec![crate::AdditionalSource {
                    path: Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../fixtures/tutorial/runtime.jfr.json"),
                    offset_ns: Some(0),
                }],
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-2");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.start_load(
                LoadRequest::new(LoadTarget::CompareBase, Some(base.clone()), true),
                cx,
            );
            ws.start_load(
                LoadRequest::new(LoadTarget::Comparison, Some(head), false),
                cx,
            );
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.base.label(), "secret-base.pftrace");
        assert_eq!(
            ws.comparison.as_ref().unwrap().label(),
            "secret-head.pftrace"
        );
        assert!(ws.load_failures.iter().all(Option::is_some));
        assert!(ws.load_failures[0].as_ref().unwrap().request.no_cache);
    });
    std::fs::write(
        &base,
        include_str!("../../../../fixtures/tutorial/base.json"),
    )
    .unwrap();
    cx.update(|window, cx| window.click(("load-retry", 0usize), cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.base.label(), "base.json");
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(ws.primary_slot().label(), "secret-base.pftrace");
        assert_eq!(
            ws.source_views().nth(1).unwrap().slot.label(),
            "runtime.jfr.json"
        );
        assert!(ws.load_failures[0].is_none());
        assert!(ws.load_failures[1].is_some());
    });
    cx.update(|window, cx| window.click(("load-dismiss", 1usize), cx));
    ws.read_with(&cx, |ws, _| {
        assert!(ws.load_failures.iter().all(Option::is_none));
        assert_eq!(
            ws.comparison.as_ref().unwrap().label(),
            "secret-head.pftrace"
        );
    });
}

#[gpui_kit::test]
fn missing_trace_processor_opens_its_settings_without_starting_an_install(cx: &mut TestAppContext) {
    use super::super::load::{LoadRequest, LoadTarget};
    use gpui_kit::test::TestWindowExt;
    let (ws, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.finish_load(
                LoadRequest::new(
                    LoadTarget::Comparison,
                    Some("capture.pftrace".into()),
                    false,
                ),
                Err(insights_tools::trace_processor::TraceProcessorMissing::current().into()),
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("configure-perfetto", cx));
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        assert!(window.try_find("configure-perfetto").is_none());
        assert_eq!(window.find(("tool-expand", 0usize)).focused(), Some(true));
        assert!(window.find("choose-INSIGHTS_TRACE_PROCESSOR").visible());
    });
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Settings);
        assert_eq!(ws.pending_tp_retries.len(), 1);
        assert_eq!(ws.pending_tp_retries[0].target, LoadTarget::Comparison);
        assert!(ws.downloads.iter().all(|row| row.running.is_none()));
    });
}

#[gpui_kit::test]
fn trace_processor_install_retries_both_comparison_sides(cx: &mut TestAppContext) {
    use super::super::load::{LoadRequest, LoadTarget};
    let (ws, mut cx) = mount(cx, true);
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial/base.json");
    let head = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tutorial/head.json");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            for request in [
                LoadRequest::new(LoadTarget::CompareBase, Some(base), true),
                LoadRequest::new(LoadTarget::Comparison, Some(head), false),
            ] {
                ws.finish_load(
                    request,
                    Err(insights_tools::trace_processor::TraceProcessorMissing::current().into()),
                    cx,
                );
            }
            ws.retry_loads(cx);
            assert!(ws.pending_tp_retries.is_empty());
            assert!(ws.active_loads[..2].iter().all(Option::is_some));
            assert!(ws.active_loads[super::super::load::SOURCE_LOAD].is_none());
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.base.label(), "base.json");
        assert_eq!(ws.comparison.as_ref().unwrap().label(), "head.json");
        assert!(ws.active_loads.iter().all(Option::is_none));
    });
}

#[gpui_kit::test]
fn stale_focus_and_load_results_do_not_override_the_latest_request(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    let anchors = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.set_anchor(0, cx);
            ws.set_anchor(1, cx);
            for pass in ["ShadowPass", "PostProcess"] {
                ws.focus_pair(
                    MarkerKey {
                        domain: TrackDomain::Gpu,
                        path: vec!["Frame".into(), pass.into()],
                    },
                    cx,
                );
            }
            ws.pair.anchors
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert!(ws.pair.locked);
            assert_eq!(ws.pair.anchors, anchors);
            for slice in ws.pair.instances.iter().flatten() {
                assert_eq!(slice.name, "PostProcess");
            }
            assert!(ws.pair.instances.iter().all(Option::is_some));
            ws.load_demo(1000, 5, cx);
            ws.load_demo(2000, 12, cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.base.session.frames.len(), 12);
        assert!(ws.active_loads.iter().all(Option::is_none));
        assert!(!ws.pair.loading && !ws.pair.locating);
    });
}

#[gpui_kit::test]
#[cfg(debug_assertions)]
fn clicking_a_summary_row_focuses_its_instance_and_copies_the_row(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    let target = cx.debug_bounds("marker-row-1").unwrap().center();
    cx.simulate_click(target, Default::default());
    cx.run_until_parked();
    let name = ws.read_with(&cx, |ws, _| {
        let selected = ws.selected_slice.as_ref().unwrap();
        assert_eq!(ws.selection, Some(selected.key()));
        selected.name.clone()
    });
    cx.simulate_keystrokes("ctrl-c");
    let text = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(text.contains(&name) && text.contains('\t'));
}

#[gpui_kit::test]
fn primary_rdc_slice_exposes_direct_eid_without_manual_binding(cx: &mut TestAppContext) {
    use insights_ingest::manifest::{LinkedAsset, ManifestAssetKind};
    use insights_ingest::rdc::{
        REPLAY_SCHEMA_VERSION, ReplayAction, ReplayCapture, scan_bytes, to_trace_session,
    };
    use std::collections::BTreeMap;

    let mut header_bytes = b"RDOC\0\0\0\0".to_vec();
    header_bytes.extend_from_slice(&0x0102_u32.to_le_bytes());
    header_bytes.extend_from_slice(&32_u32.to_le_bytes());
    let mut version = [0_u8; 16];
    version[..5].copy_from_slice(b"v1.34");
    header_bytes.extend_from_slice(&version);
    let meta = scan_bytes(&header_bytes).unwrap();

    let capture = ReplayCapture {
        schema_version: REPLAY_SCHEMA_VERSION,
        api: Some("Vulkan".into()),
        gpu: None,
        driver: Some("Vulkan".into()),
        resolution: Some("1920x1080".into()),
        timing_available: true,
        counters: Vec::new(),
        actions: vec![
            ReplayAction {
                event: 20,
                parent: None,
                name: "Lighting".into(),
                flags: "PushMarker".into(),
                category: "Marker".into(),
                draw_index_count: 0,
                instances: 0,
                dispatch: None,
                gpu_ns: None,
                counters: BTreeMap::new(),
            },
            ReplayAction {
                event: 42,
                parent: Some(20),
                name: "DrawLight".into(),
                flags: "Drawcall".into(),
                category: "Draw".into(),
                draw_index_count: 36,
                instances: 1,
                dispatch: None,
                gpu_ns: Some(500_000),
                counters: BTreeMap::new(),
            },
        ],
    };
    let session = to_trace_session(&capture, &meta);
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let loaded = crate::session::LoadedSession {
                session: std::sync::Arc::new(session),
                primary: Some(LinkedAsset {
                    path: "direct.rdc".into(),
                    columns: Default::default(),
                    kind: ManifestAssetKind::RenderDoc,
                    rdc_metadata: Some(meta),
                    label: None,
                    binding: None,
                }),
                manifest: None,
                linked_assets: std::sync::Arc::new(Vec::new()),
            };
            ws.base = crate::workspace::load::SessionSlot::new(loaded, Some("direct.rdc".into()));
            ws.has_loaded_session = true;
            ws.reset_primary(cx);
            ws.focus_slice(0, 1, 0, cx);
        });
    });
    cx.simulate_keystrokes("ctrl-shift-c");
    cx.run_until_parked();
    let text = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(text.contains("direct.rdc"), "{text}");
    assert!(text.contains("EID 42"), "{text}");
}

#[gpui_kit::test]
fn compare_hover_does_not_hijack_active_side_and_preset_clears_search_cursor(
    cx: &mut TestAppContext,
) {
    let (ws, mut cx) = mount(cx, true);
    assert_eq!(ws.read_with(&cx, |ws, _| ws.page), AppPage::Compare);

    // Pure hover event (`activate: false`) on side 1 must NOT hijack `ws.pair.active` from side 0.
    cx.update(|_, cx| {
        ws.update(cx, |ws, _| ws.pair.active = 0);
        let side1 = ws.read(cx).pair.timelines[1].clone();
        side1.update(cx, |_, cx| {
            cx.emit(crate::panels::ViewportChanged { activate: false });
        });
    });
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.pair.active), 0);

    // Explicit interaction (`activate: true`) on side 1 MUST activate side 1.
    cx.update(|_, cx| {
        let side1 = ws.read(cx).pair.timelines[1].clone();
        side1.update(cx, |_, cx| {
            cx.emit(crate::panels::ViewportChanged { activate: true });
        });
    });
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.pair.active), 1);

    // Switching page via set_preset must route through navigate() and clear stale search_cursor.
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.search_cursor = Some(0);
            ws.set_preset(Preset::Analysis, window, cx);
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Workspace);
        assert!(ws.search_cursor.is_none());
    });
}

#[gpui_kit::test]
fn toolbar_controls_stop_mouse_down_propagation_for_windows_titlebar(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, PlatformInput, test::TestWindowExt};

    let (ws, mut cx) = mount(cx, false);
    let dispatch_down = |cx: &mut VisualTestContext, pos: gpui_kit::Point<gpui_kit::Pixels>| {
        cx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: pos,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            )
        })
    };

    // Every interactive toolbar control in analysis mode must consume MouseDown
    // propagation so Win32 `WM_NCLBUTTONDOWN` does not enter the caption drag loop.
    for id in [
        "toggle-sidebar",
        "session-menu",
        "commands",
        "toggle-bottom-drawer",
        "toggle-inspector",
    ] {
        let pos = cx.update(|window, _| window.find(id).bounds().center());
        let res = dispatch_down(&mut cx, pos);
        assert!(
            !res.propagate,
            "toolbar control `{id}` must stop MouseDown propagation on TitleBar"
        );
    }

    // Empty drag space between search-center and right panel toggles remains draggable.
    let empty_pos = cx.update(|window, _| {
        let search = window.find("search-center").bounds();
        let right = window.find("toggle-bottom-drawer").bounds();
        gpui_kit::point((search.right() + right.left()) / 2., search.center().y)
    });
    assert!(
        dispatch_down(&mut cx, empty_pos).propagate,
        "empty toolbar spacer must stay draggable"
    );

    // Welcome/Settings wide command palette button must also stop propagation and open on click.
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    let wide_cmd = cx.update(|window, _| window.find("commands").bounds().center());
    assert!(
        !dispatch_down(&mut cx, wide_cmd).propagate,
        "wide commands button must stop MouseDown propagation on TitleBar"
    );
    cx.update(|window, cx| window.click("commands", cx));
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| ws.commands_open));
}

#[gpui_kit::test]
fn active_load_cancel_button_cancels_token_and_preserves_session(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use insights_tools::process::CancelToken;

    let (ws, mut cx) = mount(cx, false);
    let initial_frames = ws.read_with(&cx, |ws, _| ws.base.session.frames.len());
    assert!(initial_frames > 0);

    // Simulate an in-flight RDC replay on slot 0.
    let token1 = CancelToken::new();
    let token2 = CancelToken::new();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.active_loads[0] = Some(ActiveLoad::for_test("Replaying a.rdc…", token1.clone(), cx));
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(!token1.is_cancelled());

    // Replacing slot 0 (single-flight) must immediately cancel the previous token.
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.active_loads[0] = Some(ActiveLoad::for_test("Replaying b.rdc…", token2.clone(), cx));
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert!(token1.is_cancelled());
    assert!(!token2.is_cancelled());

    // Clicking the status-bar Cancel button cancels the active load, clears the
    // indicator, sets the cancelled message, and preserves the existing session.
    cx.update(|window, cx| window.click("cancel-load-btn", cx));
    cx.run_until_parked();
    assert!(token2.is_cancelled());
    ws.read_with(&cx, |ws, _| {
        assert!(ws.active_loads[0].is_none());
        assert_eq!(ws.base.session.frames.len(), initial_frames);
        assert_eq!(ws.status_message.as_deref(), Some(t!("ui.load.cancelled")));
    });
}

#[gpui_kit::test]
fn saved_folder_keeps_the_open_primary(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("frames.csv"), "FrameId,FrameTimeMs\n77,13\n").unwrap();
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.load_path(d.to_owned(), false, cx)));
    cx.run_until_parked();
    std::fs::write(
        d.join("later.json"),
        r#"[{"ph":"X","name":"Frame","ts":0,"dur":20}]"#,
    )
    .unwrap();
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.save_capture_directory(None, cx)));
    assert_eq!(
        insights_ingest::open(d).unwrap().primary.path,
        d.join("frames.csv")
    );
}

#[path = "live_tests.rs"]
mod live_tests;
#[path = "source_tests.rs"]
mod source_tests;
