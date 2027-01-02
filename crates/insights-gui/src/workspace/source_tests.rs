use super::*;
use crate::AdditionalSource;
use crate::panels::ViewportChanged;
use crate::workspace::sources::Alignment;
use gpui_kit::test::TestWindowExt;
use insights_model::SourceFormat;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/tutorial")
        .join(name)
}

fn related(path: &str, offset_ns: Option<i64>) -> AdditionalSource {
    AdditionalSource {
        path: fixture(path),
        offset_ns,
    }
}

fn load_tutorial(ws: &Entity<Workspace>, cx: &mut VisualTestContext, offset_ns: Option<i64>) {
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(
                fixture("base.json"),
                vec![related("runtime.jfr.json", offset_ns)],
                cx,
            );
        });
    });
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.source_views().count(), 2, "{:?}", ws.status_message);
        assert_eq!(ws.primary_slot().label(), "base.json");
        assert_eq!(ws.primary_slot().jfr_counts(), None);
        assert_eq!(
            ws.source_views().nth(1).unwrap().slot.jfr_counts(),
            Some((4, 1))
        );
        assert_eq!(
            ws.source_views().nth(1).unwrap().slot.session.source_format,
            SourceFormat::Jfr
        );
    });
}

#[gpui_kit::test]
fn session_menu_tracks_the_active_jfr_source_with_a_loaded_comparison(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(vec![related("runtime.jfr.json", Some(0))], cx)
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let id = ws.source_views().nth(1).unwrap().id;
            ws.activate_source(id, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let label = window.find("session-menu").label().unwrap().to_owned();
        assert!(label.contains("runtime.jfr.json"), "{label}");
        window.click("session-menu", cx);
    });
    advance_frame(&mut cx, 200);
    cx.update(|window, cx| {
        assert!(window.find("session-add-source").visible());
        assert!(window.find("session-compare").visible());
        window.click("session-info", cx);
    });
    advance_frame(&mut cx, 200);
    cx.update(|window, _| {
        let details = window.within("session-details");
        assert!(
            details
                .find_by_label(t!("ui.session_menu.file"))
                .value()
                .unwrap()
                .ends_with("runtime.jfr.json")
        );
        assert_eq!(
            details.find_by_label(t!("ui.sources.events")).value(),
            Some("4")
        );
        assert_eq!(
            details.find_by_label(t!("ui.sources.samples")).value(),
            Some("1")
        );
        assert!(details.try_find_by_label(t!("ui.common.frames")).is_none());
    });
}

#[gpui_kit::test]
fn linked_recording_keeps_stream_selection_on_reload(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    std::fs::write(d.join("game.csv"), "FrameTimeMs\n13\n").unwrap();
    std::fs::write(d.join("pm.csv"), "Application,ProcessID,SwapChainAddress,MsBetweenPresents\ngame.exe,100,0x1,10\ndwm.exe,200,0x2,40\ndwm.exe,200,0x2,60\n").unwrap();
    let file = d.join("test.manifest.json");
    std::fs::write(
        &file,
        r#"{"schema_version":1,"name":"overlay","assets":[
        {"kind":"csv","path":"game.csv","primary":true},
        {"kind":"presentmon","path":"pm.csv","columns":{"process":"100","swapchain":"0x1"}}]}"#,
    )
    .unwrap();
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.load_primary(file, vec![], cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("capture-2-0-add", cx));
    cx.run_until_parked();
    let check = |ws: &Workspace| {
        let view = ws.source_views().nth(1).unwrap();
        assert_eq!(
            view.slot.session.metadata.application.as_deref(),
            Some("game.exe")
        );
        assert_eq!(view.slot.frame_stats.avg_ns, 10_000_000.);
        view.id
    };
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let id = check(ws);
            ws.activate_source(id, cx);
            ws.reload_without_cache(None, cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| check(ws));
}

#[gpui_kit::test]
fn saved_folder_keeps_the_open_primary_and_updates_retained_views(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::write(d.join("frames.csv"), "FrameId,FrameTimeMs\n77,13\n").unwrap();
    std::fs::write(d.join("other.jfr"), "placeholder").unwrap();
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(d.to_owned(), vec![related("runtime.jfr.json", None)], cx)
        })
    });
    cx.run_until_parked();
    std::fs::copy(fixture("base.json"), d.join("later.json")).unwrap();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.save_capture_directory(None, cx);
            ws.load_path(fixture("head.json"), true, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.swap_comparison(cx);
            ws.navigate(AppPage::Workspace, window, cx);
            ws.focus_debug_frame(None, (0, 13_000_000), cx);
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click(("more-captures", 2usize), cx));
    cx.run_until_parked();
    // The selection summary and expanded capture list share the Inspector.
    cx.update(|window, cx| {
        window.scroll(
            ("more-captures", 2usize),
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-360.))),
            cx,
        );
    });
    cx.run_until_parked();
    for id in ["capture-2-0-bind", "capture-2-0-save"] {
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
    }
    let saved = insights_ingest::open(d).unwrap();
    assert_eq!(saved.primary.path, d.join("frames.csv"));
    ws.read_with(&cx, |ws, _| {
        for slot in [ws.primary_slot(), ws.slot(Some(1))] {
            assert_eq!(
                slot.linked_assets[0].binding.as_ref().unwrap().frame_id,
                Some(77)
            );
            assert_eq!(slot.resolutions[0].as_ref().unwrap().total, 1);
        }
        assert!(ws.base.linked_assets.is_empty());
    });
}

#[gpui_kit::test]
fn copy_frame_summary_includes_all_sources_and_excludes_uncovered_events(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("copy-source-evidence", cx));
    let summary = cx.read_from_clipboard().unwrap().text().unwrap();
    for expected in [
        "[18000000, 38000000) ns · base.json #71",
        "runtime.jfr.json",
        "GC pause",
        "[24000000, 30000000) ns",
        "3.000 ms · Thread park · Render/9 · [35000000, 43000000) ns",
        "1 / 1 · demo.Renderer.buildDraws",
        "19000000 ns",
        t!("ui.sources.relative"),
    ] {
        assert!(
            summary.contains(expected),
            "missing {expected:?} in {summary}"
        );
    }
    assert!(!summary.contains("fixtures") && !summary.contains("Monitor wait"));
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let id = ws.source_views().nth(1).unwrap().id;
            ws.set_source_mapping(id, TimeMapping::new(0, 50_000_000), Alignment::Manual, cx);
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("copy-source-evidence", cx));
    let summary = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(summary.contains("runtime.jfr.json") && summary.contains("+50000000 ns"));
    assert!(summary.contains(t!("ui.sources.no_coverage")));
    assert!(!summary.contains("Thread park"));
    assert!(!summary.contains("demo.Renderer.buildDraws"));
}

#[gpui_kit::test]
fn frame_scope_reaches_jfr_and_keeps_local_ids_and_interval_statistics(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(0));
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.active_time_range, Some((18_000_000, 38_000_000)));
        let views: Vec<_> = ws.source_views().collect();
        let a = views[0].slot;
        let b = views[1].slot;
        // Both sessions use track zero and string zero with unrelated meanings.
        assert_eq!(a.session.tracks[0].id, b.session.tracks[0].id);
        assert_ne!(a.session.strings.get(0), b.session.strings.get(0));
        assert_eq!(
            views[0].timeline.read(cx).viewport.axis(),
            views[1].timeline.read(cx).viewport.axis()
        );
        assert_eq!(
            views[1].timeline.read(cx).viewport.measure_range(),
            ws.active_time_range
        );
        let evidence = ws.sources.evidence[1].window.as_ref().unwrap();
        assert_eq!(
            (evidence.spans, evidence.samples(), evidence.counter_samples),
            (3, 1, 3)
        );
        assert_eq!(evidence.gc_pause.unwrap().duration_ns, 6_000_000);
        assert_eq!(evidence.wait.unwrap().duration_ns, 3_000_000);
        assert_eq!(ws.debug_context(None, cx).location.frame_id, Some(71));
    });
    cx.update(|window, cx| window.click("source-hit-1-gc", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.active_slot().label(), "runtime.jfr.json");
        assert!(
            ws.selected_slice
                .as_ref()
                .unwrap()
                .name
                .starts_with("GC pause")
        );
        assert_eq!(ws.debug_context(None, cx).location.frame_id, None);
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
        let markers = ws.active_markers();
        assert_eq!(markers.len(), 3);
        let park = markers
            .iter()
            .find(|m| m.path.last().unwrap() == "Thread park")
            .unwrap();
        assert_eq!(park.inclusive_time_ns, 3_000_000);
        assert!(markers.iter().all(|m| !m.path[0].contains("buildDraws")));
    });
    cx.update(|window, cx| window.click("source-hit-1-wait", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        let park = ws.selected_slice.as_ref().unwrap();
        assert_eq!(park.name, "Thread park");
        assert_eq!(park.dur_ns, 8_000_000);
        assert_eq!(ws.clipped_duration(), Some(3_000_000));
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
    });
    cx.update(|window, cx| window.click("source-hit-1-cpu", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        let sample = ws.selected_slice.as_ref().unwrap();
        assert!(sample.sample);
        assert_eq!(ws.clipped_duration(), None);
        assert_eq!(sample.name, "demo.Renderer.buildDraws");
        assert!(ws.source_timeline().read(cx).viewport.visible_duration() >= 20_000_000);
    });
    cx.simulate_keystrokes("ctrl-shift-c");
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(copied.contains("sample at 19000000 ns"), "{copied}");
    assert!(copied.contains("base.json · Frame #71"), "{copied}");
    assert!(!copied.contains("19000001"));
    assert!(!copied.contains("Occurrence"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.sources.evidence.is_empty());
        assert!(
            ws.source_views()
                .all(|s| !s.timeline.read(cx).has_measure())
        );
        assert_eq!(ws.active_markers().len(), 4);
    });
    cx.update(|window, cx| window.click("inspector-copy-stack", cx));
    let stack = cx.read_from_clipboard().unwrap().text().unwrap();
    assert_eq!(stack, "demo.Renderer.buildDraws\ndemo.Scene.render");
}

#[gpui_kit::test]
fn standalone_jfr_measurement_distinguishes_samples_and_intervals(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_path(fixture("runtime.jfr.json"), false, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert!(!ws.has_sources());
            ws.focus_debug_frame(None, (18_000_000, 38_000_000), cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("source-hit-0-cpu", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.selected_slice.as_ref().unwrap().sample);
        assert_eq!(ws.active_markers().len(), 3);
        assert_eq!(ws.sources.evidence[0].window.as_ref().unwrap().samples(), 1);
        assert_eq!(
            ws.source_timeline().read(cx).viewport.axis(),
            (14_000_000, 42_000_000)
        );
        assert!(!ws.debug_context(None, cx).can_bind());
        assert!(ws.scope_frame().is_none());
    });
    cx.simulate_keystrokes("escape escape");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.sources.scope.is_none() && ws.selected_slice.is_none());
        assert!(ws.sources.evidence.is_empty());
    });
}

#[gpui_kit::test]
fn compare_samples_are_dismissible_without_a_marker_or_diff_row(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_path(fixture("runtime.jfr.json"), true, cx)
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f b u i l d d r a w s enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(ws.pair.active, 1);
        assert!(ws.pair.instances[1].as_ref().unwrap().sample);
        assert!(ws.pair.selected.is_none());
        assert!(ws.pair.row().is_none());
        assert_eq!(
            ws.pair.timelines[1].read(cx).viewport.visible_duration(),
            10_000_000
        );
        assert!(ws.selected_slice.is_none());
    });
    // Move from the docked Inspector to a narrow window with a sheet.
    cx.simulate_resize(size(px(1080.), px(760.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.click("toggle-inspector", cx));
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    cx.update(|window, cx| assert!(window.has_active_sheet(cx)));
    cx.update(|window, cx| window.click("inspector-copy-stack", cx));
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().unwrap(),
        "demo.Renderer.buildDraws\ndemo.Scene.render"
    );
    cx.update(|window, cx| window.click(("jfr-stack-frame", 1usize), cx));
    cx.run_until_parked();
    cx.update(|window, cx| assert!(!window.has_active_sheet(cx)));
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_query, "demo.scene.render");
        assert_eq!(ws.search_count(), 1);
        assert_eq!(ws.pair.active, 1);
        assert!(ws.pair.instances[1].as_ref().unwrap().sample);
        assert!(ws.pair.row().is_none());
        assert!(ws.selected_slice.is_none());
    });
    cx.simulate_keystrokes("escape escape");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.search_query.is_empty());
        assert!(ws.pair.instances.iter().all(Option::is_none));
    });
}

#[gpui_kit::test]
fn changing_pages_dismisses_the_previous_inspector_sheet(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt;
    let (ws, mut cx) = mount(cx, true);
    cx.simulate_resize(size(px(880.), px(580.)));
    cx.run_until_parked();
    for page in [AppPage::Workspace, AppPage::Compare, AppPage::Settings] {
        cx.update(|window, cx| window.click("toggle-inspector", cx));
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        cx.update(|window, cx| assert!(window.has_active_sheet(cx)));
        // A capture or settings action can change pages while the sheet
        // still owns keyboard focus. These transitions also cover async loads.
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| match page {
                AppPage::Workspace => ws.add_sources(vec![related("runtime.jfr.json", None)], cx),
                AppPage::Compare => ws.load_path(fixture("head.json"), true, cx),
                AppPage::Home | AppPage::Settings => ws.navigate(page, window, cx),
            })
        });
        cx.run_until_parked();
        assert_eq!(ws.read_with(&cx, |ws, _| ws.page), page);
        cx.update(|window, cx| assert!(!window.has_active_sheet(cx)));
    }
}

#[gpui_kit::test]
fn empty_jfr_explains_the_failure_and_keeps_loading_counter_only_sources(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("custom.jfr.json");
    let counters = tmp.path().join("load.jfr.json");
    std::fs::write(
        &empty,
        r#"{"recording":{"events":[{"type":"app.Custom","values":{}}]}}"#,
    )
    .unwrap();
    std::fs::write(
        &counters,
        r#"{"recording":{"events":[{"type":"jdk.CPULoad","values":{"startTime":"2026-01-01T00:00:00Z","jvmUser":0.5}}]}}"#,
    ).unwrap();
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let additional = [empty, counters]
                .into_iter()
                .map(|path| AdditionalSource {
                    path,
                    offset_ns: Some(18_000_000),
                })
                .collect();
            ws.load_primary(fixture("base.json"), additional, cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        let message = ws.status_message.as_deref().unwrap();
        assert!(
            message.contains("custom.jfr.json") && message.contains("jdk.CPULoad"),
            "{message}"
        );
        assert_eq!(ws.source_views().count(), 2);
        let view = ws.source_views().nth(1).unwrap();
        assert_eq!(view.slot.label(), "load.jfr.json");
        assert!(!view.timeline.read(cx).counters_collapsed);
        assert_eq!(view.slot.jfr_counts(), Some((0, 0)));
        assert!(view.slot.viewer_warning().is_none());
    });
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        let evidence = ws.sources.evidence[1].window.as_ref().unwrap();
        assert_eq!(evidence.counter_samples, 1);
        assert_eq!((evidence.spans, evidence.samples()), (0, 0));
    });
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_path(tmp.path().join("load.jfr.json"), true, cx)
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Compare);
        assert!(!ws.pair.timelines[1].read(cx).counters_collapsed);
    });
}

#[gpui_kit::test]
fn jfr_viewer_warning_and_failed_reload_clear_on_success_or_removal(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(-15));
    let (id, viewer) = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            // Model the viewer-only result while pointing the retry at the
            // checked-in export, independent of a developer's installed JDK.
            let source = ws.source_views().nth(1).unwrap();
            let id = source.id;
            let mut slot = source.slot.clone();
            slot.primary.as_mut().unwrap().path = fixture("runtime.jfr");
            let mut session = TraceSession::empty();
            session.source_format = SourceFormat::Jfr;
            session.warnings.push("missing jfr".to_owned());
            slot.session = Arc::new(session);
            ws.install_source(slot.clone(), None, Some(id), cx);
            assert!(ws.active_slot().viewer_warning().is_none());
            ws.activate_source(id, cx);
            assert_eq!(ws.active_slot().viewer_warning(), Some("missing jfr"));
            ws.active_slot_mut().session_path = Some(fixture("missing.jfr.json"));
            ws.reload_without_cache(None, cx);
            (id, slot)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        ws.update(cx, |ws, _| {
            assert!(
                ws.status_message
                    .as_deref()
                    .unwrap()
                    .contains("missing.jfr.json")
            );
            ws.active_slot_mut().session_path = viewer.session_path.clone();
        });
        window.click("capture-2-source-configure-jfr", cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.page, AppPage::Settings);
            let index = ws
                .downloads
                .iter()
                .position(|row| row.status.package.kind == ToolKind::Jfr)
                .unwrap();
            let tool = window.find(("tool-expand", index));
            assert!(tool.visible() && tool.focused() == Some(true));
            ws.navigate(AppPage::Workspace, window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.click("capture-2-source-retry-jfr", cx);
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert!(ws.status_message.is_none(), "{:?}", ws.status_message);
            assert!(ws.active_slot().viewer_warning().is_none());
            assert!(!ws.active_slot().session.tracks.is_empty());
            assert_eq!(ws.active_source().mapping.to_axis(0), -15);
            ws.install_source(viewer, None, Some(id), cx);
            assert!(ws.active_slot().viewer_warning().is_some());
            ws.remove_source(id, cx);
            assert!(ws.status_message.is_none() && ws.active_slot().viewer_warning().is_none());
        })
    });
}

#[gpui_kit::test]
fn manual_points_and_signed_offsets_reproject_the_existing_frame(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    assert_eq!(
        ws.read_with(&cx, |ws, _| ws.source_views().nth(1).unwrap().alignment),
        Alignment::Relative
    );
    for id in [
        "inspector-slow-frame-0",
        "source-anchor-0",
        "source-activate-1",
    ] {
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
    }
    ws.read_with(&cx, |ws, _| {
        assert_ne!(ws.sources.active, SourceId::PRIMARY);
        // A range mirrored from the primary is not a local observation.
        assert_eq!(ws.source_anchor(ws.sources.active), None);
    });
    for id in ["source-hit-1-gc", "source-anchor-1"] {
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
    }
    ws.read_with(&cx, |ws, cx| {
        let source = ws.active_source();
        assert_eq!(source.alignment, Alignment::Manual);
        assert_eq!(source.mapping.to_axis(24_000_000), 18_000_000);
        assert_eq!(ws.sources.scope, Some((18_000_000, 38_000_000)));
        assert_eq!(ws.active_time_range, Some((24_000_000, 44_000_000)));
        assert_eq!(
            source.timeline.read(cx).viewport.measure_range(),
            ws.active_time_range
        );
        assert_eq!(ws.sources.evidence[1].window.as_ref().unwrap().samples(), 0);
    });
    cx.update(|window, cx| window.click("source-offset-1", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-a 5 0 . 1 2 3 4 5 6 enter");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.sources.editor.is_none());
        assert_eq!(ws.active_source().mapping.to_axis(0), 50_123_456);
        assert!(ws.scope_uncovered());
        assert!(ws.active_markers().is_empty());
        assert!(ws.sources.evidence[1].window.is_none());
        assert!(!ws.source_timeline().read(cx).has_measure());
        assert!(ws.panels.timeline.read(cx).has_measure());
    });
    cx.update(|window, cx| window.click("source-reset-1", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.active_source().alignment, Alignment::Relative);
        assert_eq!(ws.active_time_range, Some((18_000_000, 38_000_000)));
    });
}

#[gpui_kit::test]
fn aligning_offscreen_events_returns_to_the_pin_and_keeps_the_frame(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    for id in [
        "inspector-slow-frame-0",
        "source-anchor-0",
        "source-hit-1-gc",
    ] {
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
    }
    let timeline = ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.sources.reference, Some(18_000_000));
        assert_eq!(ws.timeline_reference(TimelineTarget::Compare(0)), None);
        assert_eq!(ws.source_anchor(ws.sources.active), Some(24_000_000));
        ws.source_timeline()
    });
    let pan = |cx: &mut VisualTestContext, start| {
        cx.update(|_, cx| {
            timeline.update(cx, |p, cx| {
                p.viewport.set_axis(start, start + 4_000_000);
                cx.emit(ViewportChanged { activate: true });
            })
        });
        cx.run_until_parked();
    };
    let check_alignment = |cx: &VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let primary = ws.panels.timeline.read(cx);
            let jfr = timeline.read(cx);
            assert_eq!(ws.source_timeline(), timeline);
            assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
            assert_eq!(ws.timeline_reference(primary.target), Some(18_000_000));
            assert_eq!(ws.timeline_reference(jfr.target), Some(24_000_000));
            assert_eq!(primary.viewport.axis(), (16_000_000, 20_000_000));
            assert_eq!(jfr.viewport.axis(), (22_000_000, 26_000_000));
            assert_eq!(
                primary.viewport.x_at(18_000_000),
                jfr.viewport.x_at(24_000_000)
            );
        });
    };
    pan(&mut cx, 22_000_000);
    cx.update(|window, cx| window.click("source-anchor-1", cx));
    cx.run_until_parked();
    check_alignment(&cx);
    cx.simulate_resize(size(px(720.), px(460.)));
    pan(&mut cx, 35_000_000);
    cx.update(|window, cx| window.click("source-reference-0", cx));
    cx.run_until_parked();
    check_alignment(&cx);
    cx.update(|window, cx| window.click("source-reset-0", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(
            ws.timeline_reference(ws.panels.timeline.read(cx).target),
            None
        );
        assert_eq!(ws.timeline_reference(timeline.read(cx).target), None);
        assert_eq!(ws.active_source().start_offset(), -6_000_000);
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
    });
}

#[gpui_kit::test]
fn source_changes_keep_viewports_linked_without_changing_compare(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    let before = ws.read_with(&cx, |ws, cx| {
        (
            ws.pair.anchors,
            ws.pair.timelines.each_ref().map(|p| p.read(cx).viewport),
        )
    });
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(
                vec![
                    related("runtime.jfr.json", Some(-10_000_000)),
                    related("base.json", Some(20_000_000)),
                ],
                cx,
            );
        })
    });
    cx.run_until_parked();
    // The lane canvas reports its measured width during prepaint.
    cx.update(|window, cx| window.render_frame(cx));
    let (id, last) = ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.page, AppPage::Workspace);
        let sources: Vec<_> = ws.source_views().collect();
        assert_eq!(sources.len(), 3);
        assert_eq!(sources[1].slot.label(), "runtime.jfr.json");
        assert_eq!(sources[2].slot.label(), "base.json");
        let widths: Vec<_> = sources
            .iter()
            .map(|s| s.timeline.read(cx).viewport.width_px())
            .collect();
        assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
        (sources[2].id, sources[2].timeline.clone())
    });
    cx.update(|_, cx| {
        last.update(cx, |p, cx| {
            p.viewport.set_crosshair(Some(p.viewport.width_px() * 0.4));
            cx.emit(ViewportChanged { activate: false });
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert!(ws.source_active(SourceId::PRIMARY));
        for s in ws.source_views() {
            let v = s.timeline.read(cx).viewport;
            assert!((v.crosshair().unwrap() / v.width_px() - 0.4).abs() < 0.001);
        }
    });
    cx.update(|_, cx| {
        last.update(cx, |p, cx| {
            p.gutter = Some(220.);
            p.focus_range(2_000_000, 32_000_000, cx);
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("w d");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.sources.active, id);
        let axis = ws.panels.timeline.read(cx).viewport.axis();
        for s in ws.source_views() {
            let panel = s.timeline.read(cx);
            let (a, b) = panel.viewport.axis();
            assert_eq!((s.mapping.to_axis(a), s.mapping.to_axis(b)), axis);
            assert_eq!(panel.gutter, Some(220.));
        }
        assert_eq!(
            before,
            (
                ws.pair.anchors,
                ws.pair.timelines.each_ref().map(|p| p.read(cx).viewport)
            )
        );
    });
    cx.update(|window, cx| window.click("source-remove-1", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.sources.active, id);
        assert_eq!(ws.source_views().count(), 2);
        assert_eq!(ws.active_slot().label(), "base.json");
    });
    cx.simulate_keystrokes("ctrl-2");
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.swap_comparison(cx)));
    cx.simulate_keystrokes("ctrl-1");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.primary_slot().label(), "secret-base.pftrace");
        assert_eq!(ws.base.label(), "secret-head.pftrace");
        assert_eq!(ws.sources.active, id);
    });
    cx.update(|window, cx| window.click("source-remove-1", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.source_active(SourceId::PRIMARY));
        assert!(!ws.has_sources());
        assert_eq!(ws.active_slot().label(), "secret-base.pftrace");
    });
}

#[gpui_kit::test]
fn selecting_a_jfr_caller_searches_the_stack_and_keeps_the_frame_filter(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(0));
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f");
    cx.run_until_parked();
    cx.update(|window, cx| window.click("search-in-selection", cx));
    cx.update(|window, cx| window.click("source-hit-1-cpu", cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.click(("jfr-stack-frame", 1usize), cx));
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(
            ws.search_input.read(cx).value().as_str(),
            "demo.Scene.render"
        );
        assert_eq!(ws.search_cursor, Some(0));
        assert_eq!(ws.search_count(), 1);
        assert_eq!(
            ws.selected_slice.as_ref().unwrap().name,
            "demo.Renderer.buildDraws"
        );
        assert_eq!(ws.search_filter(), Some(true));
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| ws.search_query.is_empty()));
}

#[gpui_kit::test]
fn search_in_selection_projects_the_frame_and_keeps_it_while_stepping(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(0));
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f b u i l d d r a w s");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_count()), 4);
    cx.update(|window, cx| window.click("search-in-selection", cx));
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 2);
        assert_eq!(ws.selected_slice.as_ref().unwrap().start_ns, 18_000_000);
        assert!(ws.source_active(SourceId::PRIMARY));
    });
    cx.simulate_keystrokes("f3");
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let hit = ws.selected_slice.as_ref().unwrap();
            assert!(hit.sample);
            assert_eq!(hit.start_ns, 19_000_000);
            assert_eq!(ws.sources.scope, Some((18_000_000, 38_000_000)));
            assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
            assert_eq!(
                ws.source_timeline().read(cx).viewport.axis(),
                (14_000_000, 42_000_000)
            );
            ws.set_source_mapping(
                ws.sources.active,
                TimeMapping::new(0, 50_000_000),
                Alignment::Manual,
                cx,
            );
        });
    });
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.scope_uncovered());
        assert_eq!(ws.search_count(), 1);
        assert_eq!(ws.search_hit(0).unwrap().1.start_ns, 18_000_000);
        assert!(ws.search_cursor.is_none());
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.search_query.is_empty());
        assert_eq!(ws.search_filter(), Some(false));
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(ws.read_with(&cx, |ws, _| ws.sources.scope.is_none()));
}

#[gpui_kit::test]
fn search_in_selection_keeps_compare_windows_separate_from_the_workspace(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(0));
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    cx.update(|_, cx| ws.update(cx, |ws, cx| ws.load_path(fixture("head.json"), true, cx)));
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.align_slowest_frame(cx);
            assert_eq!(ws.pair.anchors, Some([18_000_000, 14_000_000]));
            ws.pair.active = 0;
            ws.pair.timelines[0].update(cx, |p, _| {
                p.viewport.set_measure_range(Some((18_000_000, 34_000_000)));
            });
            assert!(ws.search_filter().is_none());
            ws.compare_selection(cx);
            assert_eq!(
                ws.pair.scope,
                Some([(18_000_000, 34_000_000), (14_000_000, 30_000_000)])
            );
        });
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f g b u f f e r");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.page, AppPage::Compare);
        assert_eq!(ws.search_query, "gbuffer");
        assert_eq!(ws.search_count(), 6);
        // No full scan of the workspace-only JFR while in Compare.
        assert_eq!(ws.search_matches.len(), 2);
    });
    cx.update(|window, cx| window.click("search-in-selection", cx));
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            assert_eq!(ws.search_count(), 2);
            assert_eq!(ws.pair.instances[0].as_ref().unwrap().start_ns, 23_200_000);
            assert_eq!(ws.search_hit(1).unwrap().1.start_ns, 19_200_000);
            ws.swap_comparison(cx);
        });
    });
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 2);
        assert_eq!(ws.search_hit(0).unwrap().1.start_ns, 19_200_000);
        assert_eq!(ws.search_hit(1).unwrap().1.start_ns, 23_200_000);
        assert_eq!(ws.search_filter(), Some(true));
    });
    cx.simulate_keystrokes("ctrl-1");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 3);
        assert_eq!(ws.search_filter(), Some(false));
        assert_eq!(ws.scope_frame(), Some((SourceId::PRIMARY, 71)));
    });
    cx.update(|window, cx| window.click("search-in-selection", cx));
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_count()), 1);
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_count()), 2);
    cx.simulate_keystrokes("escape ctrl-1");
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.search_query.is_empty());
        assert_eq!(ws.search_filter(), Some(true));
        assert!(!ws.pair.filter_search);
    });
}

#[gpui_kit::test]
fn search_in_selection_can_start_before_typing_in_a_small_window(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(0));
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f");
    cx.run_until_parked();
    cx.update(|window, cx| {
        ws.read_with(cx, |ws, cx| {
            assert_eq!(ws.search_filter(), Some(false));
            assert!(ws.search_input.read(cx).focus_handle(cx).is_focused(window));
        })
    });
    cx.update(|window, cx| window.click("search-in-selection", cx));
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_filter()), Some(true));
    cx.simulate_keystrokes("p a r k enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 1);
        assert_eq!(ws.selected_slice.as_ref().unwrap().dur_ns, 8_000_000);
        assert_eq!(ws.clipped_duration(), Some(3_000_000));
    });
}

#[gpui_kit::test]
fn search_reveals_a_folded_fourth_source_in_a_small_window(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.simulate_resize(size(px(720.), px(460.)));
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(
                fixture("base.json"),
                vec![
                    related("head.json", None),
                    related("../pacing.manifest.json", None),
                    related("runtime.jfr.json", Some(-2_000_000)),
                ],
                cx,
            );
        });
    });
    cx.run_until_parked();
    let last = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let id = ws.source_views().nth(3).unwrap().id;
            ws.sources.collapsed.insert(id);
            App::notify(cx, ws.panels.stack.entity_id());
            id
        })
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f d e m o enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.search_count(), 1);
        assert!(ws.source_active(last));
        assert!(!ws.sources.collapsed.contains(&last));
        let scroll = &ws.sources.scroll;
        let row = scroll.bounds_for_item(3).unwrap();
        assert!(row.top() + scroll.offset().y >= scroll.bounds().top());
        assert!(row.bottom() + scroll.offset().y <= scroll.bounds().bottom());
        let primary = ws.panels.timeline.read(cx).viewport;
        let sample = ws.source_timeline().read(cx).viewport;
        assert_eq!(primary.x_at(17_000_000), sample.x_at(19_000_000));
        assert!(sample.x_at(19_000_000).is_some());
    });
}

#[gpui_kit::test]
fn workspace_search_skips_compare_and_a_removed_source(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(vec![related("runtime.jfr.json", None)], cx);
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("source-fold-1", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-f b u i l d d r a w s enter");
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.search_count(), 1);
        let view = ws.source_timeline().read(cx).viewport;
        assert_eq!(view.visible_duration(), 10_000_000);
        assert!(view.x_at(19_000_000).is_some());
        assert!(
            ws.debug_context(None, cx)
                .describe(&ws.active_slot().session)
                .contains("Sample at 19000000 ns")
        );
        assert!(ws.sources.collapsed.is_empty());
        assert_eq!(ws.active_slot().label(), "runtime.jfr.json");
        assert_eq!(
            ws.selected_slice.as_ref().unwrap().name,
            "demo.Renderer.buildDraws"
        );
    });
    cx.simulate_keystrokes("ctrl-2");
    assert_eq!(ws.read_with(&cx, |ws, _| ws.search_count()), 0);
    cx.simulate_keystrokes("ctrl-1");
    cx.update(|window, cx| window.click("source-remove-1", cx));
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 0);
        assert!(ws.selected_slice.is_none());
    });
}

#[gpui_kit::test]
fn failed_and_cancelled_sources_do_not_replace_existing_recordings(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(
                vec![
                    related("missing.json", None),
                    related("runtime.jfr.json", None),
                    related("head.json", None),
                ],
                cx,
            );
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.source_views().count(), 3);
        assert_eq!(ws.active_slot().label(), "secret-base.pftrace");
        assert!(ws.status_message.as_ref().unwrap().contains("missing.json"));
    });
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.add_sources(
                vec![related("base.json", None), related("head.json", None)],
                cx,
            );
            ws.cancel_load(crate::workspace::load::SOURCE_LOAD, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(ws.read_with(&cx, |ws, _| ws.source_views().count()), 3);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(fixture("base.json"), vec![related("head.json", None)], cx);
            ws.load_path(fixture("head.json"), false, cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(!ws.has_sources());
        assert_eq!(ws.active_slot().label(), "head.json");
    });
}

#[gpui_kit::test]
fn measuring_through_a_blank_margin_preserves_coverage_on_the_other_timeline(
    cx: &mut TestAppContext,
) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, Some(30_000_000));
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let source = ws.source_views().nth(1).unwrap();
            let id = source.id;
            let range = source.timeline.update(cx, |p, cx| {
                // Gesture starts inside JFR and ends in the empty space to its left.
                p.viewport.measure_axis(8_000_000, -12_000_000);
                cx.emit(ViewportChanged { activate: true });
                p.viewport.measured_axis()
            });
            ws.commit_measure(id, range, cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(ws.sources.scope, Some((18_000_000, 38_000_000)));
        assert_eq!(ws.active_time_range, Some((0, 8_000_000)));
        let primary = ws.panels.timeline.read(cx).viewport;
        assert_eq!(primary.measure_range(), Some((18_000_000, 38_000_000)));
        assert_eq!(ws.sources.evidence[1].window.as_ref().unwrap().spans, 1);
        assert_eq!(
            ws.sources.evidence[1]
                .window
                .as_ref()
                .unwrap()
                .counter_samples,
            3
        );
        assert_eq!(ws.source_anchor(ws.sources.active), None);
        assert_eq!(ws.scope_frame(), None);
    });
    cx.update(|window, cx| window.click("source-hit-1-wait", cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, cx| {
        assert_eq!(
            ws.panels.timeline.read(cx).viewport.axis(),
            (14_000_000, 42_000_000)
        );
        assert_eq!(
            ws.source_timeline().read(cx).viewport.axis(),
            (-16_000_000, 12_000_000)
        );
        assert_eq!(ws.selected_slice.as_ref().unwrap().name, "Monitor wait");
    });
}

#[gpui_kit::test]
fn retrying_a_missing_file_restores_its_sources_and_offsets(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("frame.json");
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(
                path.clone(),
                vec![related("runtime.jfr.json", Some(-8))],
                cx,
            );
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.primary_slot().label(), "secret-base.pftrace");
        assert!(!ws.has_sources());
    });
    std::fs::copy(fixture("base.json"), path).unwrap();
    cx.update(|window, cx| window.click(("load-retry", 0usize), cx));
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.primary_slot().label(), "frame.json");
        let added = ws.source_views().nth(1).unwrap();
        assert_eq!(added.slot.label(), "runtime.jfr.json");
        assert_eq!(added.mapping.to_axis(0), -8);
        assert!(ws.load_failures[0].is_none());
    });
}

#[gpui_kit::test]
fn retry_keeps_the_dependent_sources_of_the_correct_primary(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.load_primary(
                fixture("base.json"),
                vec![related("runtime.jfr.json", Some(-8))],
                cx,
            );
            ws.add_sources(vec![related("head.json", Some(245))], cx);
            // Emulate the missing tool result, then its installation. Neither
            // a network download nor the system tool path is needed for this test.
            let request = ws.active_loads[0].take().unwrap().finish();
            ws.finish_load(
                request,
                Err(insights_tools::trace_processor::TraceProcessorMissing::current().into()),
                cx,
            );
            assert_eq!(ws.pending_tp_retries.len(), 1);
            assert!(!ws.has_sources());
            ws.retry_loads(cx);
        })
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.primary_slot().label(), "base.json");
        assert!(ws.pending_tp_retries.is_empty());
        let added = ws
            .source_views()
            .skip(1)
            .map(|s| (s.slot.label(), s.mapping.to_axis(0)))
            .collect::<Vec<_>>();
        assert_eq!(
            added,
            [
                ("runtime.jfr.json".to_string(), -8),
                ("head.json".to_string(), 245)
            ]
        );
    });
}

fn calibrate_tutorial(ws: &mut Workspace, cx: &mut Context<Workspace>) -> (SourceId, SessionSlot) {
    let source = ws.source_views().nth(1).unwrap();
    let (id, mut slot) = (source.id, source.slot.clone());
    let m = &mut Arc::make_mut(&mut slot.session).metadata;
    m.run_id = Some("tutorial-base".into());
    m.clock_error_ns = Some(5);
    let origin = m.clock_origin_ns.unwrap();
    let primary = &mut Arc::make_mut(&mut ws.base.session).metadata;
    primary.clock_id = Some("unix_realtime".into());
    primary.clock_error_ns = Some(7);
    primary.clock_origin_ns = Some(origin + 1_000_000);
    ws.install_source(slot.clone(), None, Some(id), cx);
    (id, slot)
}

#[gpui_kit::test]
fn clock_error_marks_boundary_samples_without_changing_the_frame_counts(cx: &mut TestAppContext) {
    use insights_query::window::BoundaryCounts;
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    let id = cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let (id, mut slot) = calibrate_tutorial(ws, cx);
            // Same sample in an independent recording, 10 ns before the frame.
            let m = &mut Arc::make_mut(&mut slot.session).metadata;
            *m.clock_origin_ns.as_mut().unwrap() -= 10;
            m.clock_error_ns = Some(10);
            ws.install_source(slot, None, None, cx);
            id
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.click("inspector-slow-frame-0", cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(window.try_find("source-clock-edges-0").is_none());
        assert!(window.find("source-clock-edges-1").visible());
        window.click("copy-source-evidence", cx);
    });
    let summary = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(
        summary.contains(&tf!("ui.sources.edge_samples", inside = 1, outside = 0)),
        "{summary}"
    );
    assert!(
        summary.contains(&tf!("ui.sources.edge_samples", inside = 0, outside = 1)),
        "{summary}"
    );
    assert!(summary.contains("±12 ns"));
    cx.update(|window, cx| window.click("source-hit-1-cpu", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-c");
    let context = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(
        context.contains("selected event may fall outside"),
        "{context}"
    );
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let ev = &ws.sources.evidence;
            assert!(ev[0].sensitivity.is_none());
            assert_eq!(ev[1].window.as_ref().unwrap().samples(), 1);
            let first = ev[1].sensitivity.unwrap();
            assert_eq!(first.error_ns, 12);
            assert_eq!(
                first.samples,
                BoundaryCounts {
                    inside: 1,
                    outside: 0
                }
            );
            assert_eq!(ev[2].window.as_ref().unwrap().samples(), 0);
            assert_eq!(ev[2].sensitivity.unwrap().error_ns, 17);
            ws.commit_measure(id, Some((19_000_000, 39_000_000)), cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let ev = &ws.sources.evidence;
            assert!(ev[1].sensitivity.is_none());
            assert_eq!(ev[2].sensitivity.unwrap().error_ns, 15);
            // A manual mapping has no measured uncertainty, even for the
            // same chosen offset as the old calibration.
            let other = ev[2].id;
            ws.set_source_mapping(
                other,
                TimeMapping::new(0, -1_000_010),
                Alignment::Manual,
                cx,
            );
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert!(ws.sources.evidence[2].sensitivity.is_none());
    });
}

#[gpui_kit::test]
fn calibrated_sources_recheck_clocks_on_reload_and_keep_explicit_offsets(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let (id, mut slot) = calibrate_tutorial(ws, cx);
            ws.activate_source(id, cx);
            assert_eq!(ws.active_source().alignment, Alignment::Calibrated(12));
            assert_eq!(ws.active_source().mapping.to_axis(0), -1_000_000);
            Arc::make_mut(&mut slot.session).metadata.run_id = Some("other".into());
            ws.install_source(slot.clone(), None, Some(id), cx);
            assert_eq!(ws.active_source().alignment, Alignment::Relative);
            ws.set_source_mapping(
                id,
                TimeMapping::new(2_000_000, 1_999_980),
                Alignment::Manual,
                cx,
            );
            ws.reload_without_cache(None, cx);
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        assert_eq!(ws.active_source().alignment, Alignment::Manual);
        assert_eq!(ws.active_source().mapping.to_axis(0), -20);
    });
}

#[gpui_kit::test]
fn removing_a_source_cancels_its_reload_and_continues_other_additions(cx: &mut TestAppContext) {
    let (ws, mut cx) = mount(cx, false);
    load_tutorial(&ws, &mut cx, None);
    cx.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let id = ws.source_views().nth(1).unwrap().id;
            ws.activate_source(id, cx);
            ws.reload_without_cache(None, cx);
            let token = ws.active_loads[crate::workspace::load::SOURCE_LOAD]
                .as_ref()
                .unwrap()
                .cancel
                .clone();
            ws.add_sources(vec![related("head.json", None)], cx);
            assert!(!token.is_cancelled());
            ws.remove_source(id, cx);
            assert!(token.is_cancelled());
        });
    });
    cx.run_until_parked();
    ws.read_with(&cx, |ws, _| {
        let names = ws
            .workspace_slots()
            .map(SessionSlot::label)
            .collect::<Vec<_>>();
        assert_eq!(names, ["base.json", "head.json"]);
        assert!(ws.source_active(SourceId::PRIMARY));
        assert!(ws.active_load().is_none());
    });
}
