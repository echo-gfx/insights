//! Workbench regression tests for incremental analyzer snapshots.
use super::*;
use insights_model::SourceFormat;

#[gpui_kit::test]
fn live_session_refresh_preserves_a_manual_historical_view(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    let initial_range = cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.panels.timeline.update(cx, |panel, _| {
                panel.viewport.zoom_centered(0.5);
                panel.viewport.pan_to_start(panel.viewport.world_start());
            });
            ws.panels.timeline.read(cx).viewport.visible_range()
        })
    });
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let mut session = insights_model::TraceSession::empty();
            session.source_format = insights_model::SourceFormat::Tracy;
            session.end_ns = ws.base.session.end_ns.saturating_add(10_000_000_000);
            session.frames.push(insights_model::FrameRecord {
                frame_number: 1,
                start_ns: 0,
                end_ns: session.end_ns,
            });
            ws.update_live_primary(session, cx);
        });
    });
    let (range, frame_count) = cx.update(|_, cx| {
        workspace.read_with(cx, |ws, cx| {
            (
                ws.panels.timeline.read(cx).viewport.visible_range(),
                ws.base.frame_stats.frame_count,
            )
        })
    });
    assert_eq!(range, initial_range);
    assert_eq!(frame_count, 1);
}

#[gpui_kit::test]
fn rolling_live_primary_keeps_its_shared_time_axis_anchor(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    for (start_ns, end_ns) in [(1_000, 2_000), (2_000, 3_000)] {
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let mut session = insights_model::TraceSession::empty();
                session.source_format = insights_model::SourceFormat::Tracy;
                session.start_ns = start_ns;
                session.end_ns = end_ns;
                ws.update_live_primary(session, cx);
            });
        });
    }
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.primary_mapping().to_axis(2_000), 1_000);
    });
}

#[gpui_kit::test]
fn rolling_live_sources_keep_their_initial_relative_mapping(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let mut tracy = insights_model::TraceSession::empty();
            tracy.source_format = insights_model::SourceFormat::Tracy;
            tracy.end_ns = 100;
            ws.update_live_primary(tracy, cx);

            let mut jfr = insights_model::TraceSession::empty();
            jfr.source_format = insights_model::SourceFormat::Jfr;
            jfr.end_ns = 100;
            let id = ws.add_live_source(jfr, cx);

            let mut tracy = insights_model::TraceSession::empty();
            tracy.source_format = insights_model::SourceFormat::Tracy;
            tracy.start_ns = 100;
            tracy.end_ns = 200;
            ws.update_live_primary(tracy, cx);

            let mut jfr = insights_model::TraceSession::empty();
            jfr.source_format = insights_model::SourceFormat::Jfr;
            jfr.start_ns = 100;
            jfr.end_ns = 200;
            ws.update_live_source(id, jfr, cx);

            let mapping = ws
                .source_views()
                .find(|source| source.id == id)
                .unwrap()
                .mapping;
            assert_eq!(mapping.to_axis(100), 100);
            assert_eq!(ws.primary_mapping().to_axis(100), 100);
        });
    });
}

#[gpui_kit::test]
fn live_stop_updates_workspace_state(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.start_live(crate::LiveConfig::default(), cx);
            ws.stop_live(cx);
        });
    });
    workspace.read_with(&cx, |ws, _| {
        assert!(!ws.live_active());
        assert_eq!(ws.status_message.as_deref(), Some("Live capture stopped"));
    });
}

fn make_timed_live_session(
    format: insights_model::SourceFormat,
    track_names: &[&str],
    slice_name: &str,
    start_ns: u64,
    end_ns: u64,
) -> insights_model::TraceSession {
    use insights_model::{RawSlice, Track, TrackKind};
    let mut session = insights_model::TraceSession {
        source_format: format,
        start_ns,
        end_ns,
        ..insights_model::TraceSession::empty()
    };
    let cat = session.strings.intern("cpu");
    let slice = session.strings.intern(slice_name);
    for (idx, &tname) in track_names.iter().enumerate() {
        let name_id = session.strings.intern(tname);
        session.tracks.push(Track::from_raw_slices(
            idx as u32,
            name_id,
            TrackKind::Thread {
                tid: (idx + 1) as u64,
            },
            None,
            vec![RawSlice {
                start_ns,
                dur_ns: end_ns.saturating_sub(start_ns).max(1),
                depth: 0,
                name_id: slice,
                category_id: cat,
                correlation_key: None,
            }],
        ));
    }
    session
}

#[gpui_kit::test]
fn live_primary_updates_do_not_mutate_or_crash_compare_base(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, true);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.show_page(AppPage::Compare, cx);
            let two_tracks = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["Thread A", "Thread B"],
                "WorkA",
                0,
                100_000_000,
            );
            ws.update_live_primary(two_tracks, cx);
        });
    });
    advance_frame(&mut cx, 60);

    let frozen_base_tracks = workspace.read_with(&cx, |ws, _| ws.base.session.tracks.len());
    let frozen_base_ptr = workspace.read_with(&cx, |ws, _| Arc::as_ptr(&ws.base.session));

    // Shrink live snapshot to 1 track and switch Compare metric to P95 -> no panic.
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let one_track = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["Thread A"],
                "WorkA",
                10_000_000,
                120_000_000,
            );
            ws.update_live_primary(one_track, cx);
            ws.set_pair_metric(insights_query::comparison::Metric::P95, cx);
        });
    });
    advance_frame(&mut cx, 60);

    // Swap Base/Head, then push another live update -> user's chosen Base stays untouched.
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.swap_comparison(cx);
        });
    });
    let swapped_base_ptr = workspace.read_with(&cx, |ws, _| Arc::as_ptr(&ws.base.session));
    assert_ne!(swapped_base_ptr, frozen_base_ptr);

    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let later = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["LiveOnly"],
                "LiveSlice",
                20_000_000,
                140_000_000,
            );
            ws.update_live_primary(later, cx);
        });
    });
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(Arc::as_ptr(&ws.base.session), swapped_base_ptr);
        assert_eq!(ws.primary_slot().session.tracks.len(), 1);
        assert_eq!(
            ws.primary_slot()
                .session
                .strings
                .get(ws.primary_slot().session.tracks[0].name_id),
            Some("LiveOnly")
        );
        assert!(frozen_base_tracks > 0);
    });
}

#[gpui_kit::test]
fn opening_local_primary_invalidates_live_runtime_and_stale_snapshots(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    let stale_gen = cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.start_live(crate::LiveConfig::default(), cx);
            ws.live_generation
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("base.json");
    std::fs::write(
        &file,
        r#"[{"ph":"X","name":"LocalWork","ts":0,"dur":50000,"pid":1,"tid":1}]"#,
    )
    .unwrap();
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| ws.load_path(file.clone(), false, cx));
    });
    cx.run_until_parked();

    let local_ptr = workspace.read_with(&cx, |ws, _| {
        assert!(ws.live.is_none());
        Arc::as_ptr(&ws.base.session)
    });

    // Attempting to install a snapshot from the invalidated live generation is ignored.
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let stale = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["TracyMain"],
                "StaleFrame",
                0,
                500_000_000,
            );
            ws.install_live_snapshot(
                stale_gen,
                insights_ingest::live::LiveSource::Tracy,
                load::PreparedLiveSession::new(stale),
                cx,
            );
        });
    });
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(Arc::as_ptr(&ws.base.session), local_ptr);
    });
}

#[gpui_kit::test]
fn first_live_snapshot_on_empty_workspace_shows_full_range_not_one_ns(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::theme::init(ThemeMode::Dark, cx);
        crate::actions::bind_keys(cx);
    });
    let mut handle = None;
    let window = cx.open_window(size(px(1280.), px(760.)), |window, cx| {
        let workspace = cx.new(|cx| {
            Workspace::new(
                WorkspaceInit {
                    loaded: LoadedSession::from_session(insights_model::TraceSession::empty()),
                    has_loaded_session: false,
                    comparison: None,
                    session_path: None,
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
    let workspace = handle.unwrap();
    let mut vcx = VisualTestContext::from_window(window.into(), cx);

    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let mut session = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["Main"],
                "Frame",
                0,
                480_000_000,
            );
            for i in 0..30_u64 {
                session.frames.push(insights_model::FrameRecord {
                    frame_number: i + 1,
                    start_ns: i * 16_000_000,
                    end_ns: (i + 1) * 16_000_000,
                });
            }
            ws.update_live_primary(session, cx);
        });
    });

    let range = workspace.read_with(&vcx, |ws, cx| {
        ws.panels.timeline.read(cx).viewport.visible_range()
    });
    assert_eq!(range, (0, 480_000_000));
}

#[gpui_kit::test]
fn dual_live_sources_keep_shared_time_axis_synchronized(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let tracy = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["Main"],
                "Frame",
                0,
                500_000_000,
            );
            ws.update_live_primary(tracy, cx);
            ws.panels
                .timeline
                .update(cx, |panel, _| panel.viewport.set_axis(0, 500_000_000));

            let jfr = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["JVM"],
                "Tick",
                0,
                500_000_000,
            );
            let jfr_id = ws.add_live_source(jfr, cx);

            let tracy_next = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["Main"],
                "Frame",
                0,
                1_000_000_000,
            );
            ws.update_live_primary(tracy_next, cx);

            let jfr_next = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["JVM"],
                "Tick",
                0,
                900_000_000,
            );
            ws.update_live_source(jfr_id, jfr_next, cx);

            let views: Vec<_> = ws.source_views().collect();
            let primary_axis = {
                let (lo, hi) = views[0].timeline.read(cx).viewport.axis();
                (views[0].mapping.to_axis(lo), views[0].mapping.to_axis(hi))
            };
            let secondary_axis = {
                let (lo, hi) = views[1].timeline.read(cx).viewport.axis();
                (views[1].mapping.to_axis(lo), views[1].mapping.to_axis(hi))
            };
            assert_eq!(primary_axis, (500_000_000, 1_000_000_000));
            assert_eq!(secondary_axis, primary_axis);
        });
    });
}

#[gpui_kit::test]
fn rolling_live_eviction_clears_or_relocates_selected_slice(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            // Push snapshot where Work.before survives at a shifted index after an earlier event.
            let mut relocated = insights_model::TraceSession {
                source_format: insights_model::SourceFormat::Tracy,
                start_ns: 0,
                end_ns: 200_000,
                ..insights_model::TraceSession::empty()
            };
            relocated.metadata.clock_id = Some("unix_realtime".into());
            relocated.metadata.clock_origin_ns = Some(1_000_000);
            let mut initial = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["Main"],
                "Work.before",
                0,
                100_000,
            );
            initial.metadata.clock_id = Some("unix_realtime".into());
            initial.metadata.clock_origin_ns = Some(1_100_000);
            ws.update_live_primary(initial, cx);
            let slice = SelectedSlice::from_hit(
                &ws.base.session,
                Instance {
                    start_ns: 0,
                    track_id: 0,
                    depth: 0,
                    slice_index: 0,
                },
            )
            .unwrap();
            ws.select_slice_instance(slice, cx);

            let tname = relocated.strings.intern("Main");
            let cat = relocated.strings.intern("cpu");
            let early = relocated.strings.intern("Work.early");
            let before_name = relocated.strings.intern("Work.before");
            relocated
                .tracks
                .push(insights_model::Track::from_raw_slices(
                    0,
                    tname,
                    insights_model::TrackKind::Thread { tid: 1 },
                    None,
                    vec![
                        insights_model::RawSlice {
                            start_ns: 0,
                            dur_ns: 100_000,
                            depth: 0,
                            name_id: early,
                            category_id: cat,
                            correlation_key: None,
                        },
                        insights_model::RawSlice {
                            start_ns: 100_000,
                            dur_ns: 100_000,
                            depth: 0,
                            name_id: before_name,
                            category_id: cat,
                            correlation_key: None,
                        },
                    ],
                ));
            ws.update_live_primary(relocated, cx);
            let updated = ws.selected_slice.as_ref().unwrap();
            assert_eq!(updated.name, "Work.before");
            assert_eq!(updated.start_ns, 100_000);
            assert_eq!(updated.slice_index, 1);

            // Replace index 0/1 with an unrelated event at the same timestamp -> evicted.
            let mut same_time = make_timed_live_session(
                insights_model::SourceFormat::Tracy,
                &["Main"],
                "Work.after",
                100_000,
                200_000,
            );
            same_time.metadata.clock_id = Some("unix_realtime".into());
            same_time.metadata.clock_origin_ns = Some(1_000_000);
            ws.update_live_primary(same_time, cx);
            assert!(ws.selected_slice.is_none());
        });
    });
}

#[gpui_kit::test]
fn stopping_live_session_flushes_throttled_search_matches(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.start_live(crate::LiveConfig::default(), cx);
            ws.search_input.update(cx, |input, cx| {
                input.set_value("Needle", window, cx);
            });
            ws.recompute_search_matches(cx);
            let snapshot = make_timed_live_session(
                insights_model::SourceFormat::Jfr,
                &["Main"],
                "NeedleWork",
                0,
                200_000_000,
            );
            let generation = ws.live_generation;
            if let Some(live) = &mut ws.live {
                live.active = true;
                live.last_search_refresh = std::time::Instant::now();
            }
            ws.install_live_snapshot(
                generation,
                insights_ingest::live::LiveSource::Jfr,
                load::PreparedLiveSession::new(snapshot),
                cx,
            );
            // Still throttled while live is active.
            assert_eq!(ws.search_count(), 0);
            ws.stop_live(cx);
        });
    });
    advance_frame(&mut cx, 60);
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 1);
    });
}

#[gpui_kit::test]
fn live_jfr_before_tracy(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.base = SessionSlot::new(LoadedSession::from_session(TraceSession::empty()), None);
            ws.reset_primary(cx);
            let jfr = make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Tick", 0, 500_000_000);
            // JFR already has a usable duration when the first Tracy snapshot arrives.
            let id = ws.add_live_source(jfr, cx);
            let tracy =
                make_timed_live_session(SourceFormat::Tracy, &["Render"], "Frame", 0, 520_000_000);
            ws.update_live_primary(tracy, cx);
            ws.update_live_source(
                id,
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Tick", 0, 1_000_000_000),
                cx,
            );
            let views: Vec<_> = ws
                .source_views()
                .map(|v| v.timeline.read(cx).viewport.axis())
                .collect();
            assert_eq!(views.len(), 2);
            assert!(
                views.iter().all(|(a, b)| b - a > 1),
                "visible axes {views:?}"
            );
            assert_eq!(views[0], views[1]);
        })
    });
}

#[gpui_kit::test]
fn live_delayed_streams_keep_both_tails_visible_without_moving_their_clocks(
    cx: &mut TestAppContext,
) {
    const SECOND: u64 = 1_000_000_000;
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.base = SessionSlot::new(LoadedSession::from_session(TraceSession::empty()), None);
            ws.reset_primary(cx);
            let tracy =
                |end| make_timed_live_session(SourceFormat::Tracy, &["Render"], "Frame", 0, end);
            let jfr = |end| make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Sleep", 0, end);
            let id = ws.add_live_source(jfr(10 * SECOND), cx);
            ws.update_live_primary(tracy(4 * SECOND), cx);
            let check = |ws: &Workspace, cx: &App| {
                let primary = ws.panels.timeline.read(cx).viewport.axis();
                for source in ws.source_views() {
                    let view = source.timeline.read(cx).viewport;
                    assert_eq!(view.axis(), primary);
                    assert_eq!(source.mapping.to_axis(0), 0);
                    let (lo, hi) = view.visible_range();
                    assert!(
                        hi - lo >= SECOND,
                        "tail hidden for {:?}: {primary:?}",
                        source.id
                    );
                    assert_eq!(hi, source.slot.session.end_ns);
                }
            };
            check(ws, cx);
            ws.update_live_source(id, jfr(14 * SECOND), cx);
            ws.update_live_primary(tracy(8 * SECOND), cx);
            check(ws, cx);

            // The same condition occurs when the JVM attaches much later.
            ws.update_live_primary(tracy(21 * SECOND), cx);
            check(ws, cx);
            ws.panels
                .timeline
                .update(cx, |p, _| p.viewport.set_axis(10, 20));
            ws.update_live_source(id, jfr(15 * SECOND), cx);
            for source in ws.source_views() {
                assert_eq!(source.timeline.read(cx).viewport.axis(), (10, 20));
            }
        })
    });
}

#[gpui_kit::test]
fn live_follow_ignores_static_recordings_and_stalled_streams(cx: &mut TestAppContext) {
    const SECOND: u64 = 1_000_000_000;
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.base = SessionSlot::new(LoadedSession::from_session(TraceSession::empty()), None);
            ws.reset_primary(cx);
            let tracy =
                |end| make_timed_live_session(SourceFormat::Tracy, &["Render"], "Frame", 0, end);
            let jfr = |end| make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Sleep", 0, end);
            ws.update_live_primary(tracy(2 * SECOND), cx);
            let id = ws.add_live_source(jfr(12 * SECOND), cx);
            let file = SessionSlot::new(LoadedSession::from_session(jfr(60 * SECOND)), None);
            ws.install_source(file, None, None, cx);
            let expired = std::time::Instant::now() - std::time::Duration::from_secs(6);
            ws.base.last_live_progress = Some(expired);
            // A duplicate snapshot from a stalled connection is not progress.
            ws.update_live_primary(tracy(2 * SECOND), cx);
            ws.update_live_source(id, jfr(13 * SECOND), cx);
            assert_eq!(ws.primary_slot().last_live_progress, Some(expired));
            for source in ws.source_views() {
                assert_eq!(
                    source.timeline.read(cx).viewport.axis(),
                    (8_000_000_000, 13_000_000_000)
                );
            }
        })
    });
}

#[gpui_kit::test]
fn live_growing_tracy_zone(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let zone =
                |end| make_timed_live_session(SourceFormat::Tracy, &["Render"], "Waiting", 50, end);
            ws.update_live_primary(zone(500_000_000), cx);
            let slice = SelectedSlice::from_hit(
                &ws.base.session,
                Instance {
                    start_ns: 50,
                    track_id: 0,
                    depth: 0,
                    slice_index: 0,
                },
            )
            .unwrap();
            ws.select_slice_instance(slice, cx);
            ws.update_live_primary(zone(1_000_000_000), cx);
            assert_eq!(
                ws.selected_slice.as_ref().map(|s| s.end_ns()),
                Some(1_000_000_000)
            );
        })
    });
}

#[gpui_kit::test]
fn live_stale_focus_after_rolling_update(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let old =
                make_timed_live_session(SourceFormat::Tracy, &["Render"], "Old", 0, 500_000_000);
            ws.update_live_primary(old, cx);
            // Rotate the snapshot in the same UI turn, before the async result is applied.
            ws.focus_marker(TrackDomain::Cpu, vec!["Old".to_owned()], cx);
            let next = make_timed_live_session(
                SourceFormat::Tracy,
                &["Render"],
                "New",
                500_000_000,
                1_000_000_000,
            );
            ws.update_live_primary(next, cx);
        })
    });
    cx.run_until_parked();
    workspace.read_with(&cx, |ws, _| {
        assert!(
            ws.selected_slice.is_none(),
            "stale selection = {:?}",
            ws.selected_slice
        );
    });
}

#[gpui_kit::test]
fn live_jfr_clock_shift_moves_measurement_too(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let mut first =
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Wait", 0, 500_000_000);
            first.metadata.clock_id = Some("unix_realtime".into());
            first.metadata.clock_origin_ns = Some(1_000_000_000);
            ws.update_live_primary(first, cx);
            ws.focus_debug_frame(None, (100_000_000, 200_000_000), cx);
            let mut next =
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Wait", 0, 600_000_000);
            next.metadata.clock_id = Some("unix_realtime".into());
            next.metadata.clock_origin_ns = Some(900_000_000);
            ws.update_live_primary(next, cx);
            assert_eq!(ws.active_time_range, Some((200_000_000, 300_000_000)));
            assert_eq!(
                ws.panels.timeline.read(cx).viewport.measure_range(),
                ws.active_time_range
            );
        })
    });
}

#[gpui_kit::test]
fn live_unrelated_source_does_not_clear_scoped_result(cx: &mut TestAppContext) {
    let (workspace, mut cx) = mount(cx, false);
    let id = cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.update_live_primary(
                make_timed_live_session(
                    SourceFormat::Tracy,
                    &["Render"],
                    "Frame",
                    0,
                    1_000_000_000,
                ),
                cx,
            );
            let id = ws.add_live_source(
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Wait", 0, 500_000_000),
                cx,
            );
            ws.focus_debug_frame(None, (100_000_000, 200_000_000), cx);
            id
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let scoped = ws.scoped_analysis.clone().unwrap();
            assert_eq!(scoped.markers().len(), 1);
            ws.update_live_source(
                id,
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Wait", 0, 900_000_000),
                cx,
            );
            assert_eq!(
                ws.active_markers().len(),
                1,
                "unchanged primary analysis disappeared"
            );
            assert!(Arc::ptr_eq(&scoped, &ws.active_analysis()));
            assert_eq!(ws.sources.evidence.len(), 1);
            assert_eq!(ws.sources.evidence[0].id, SourceId::PRIMARY);
        })
    });
}

#[gpui_kit::test]
fn live_search_next_after_append(cx: &mut TestAppContext) {
    use insights_ingest::live::LiveSource;
    let (workspace, mut cx) = mount(cx, false);
    let append =
        |ws: &mut Workspace, end: u64, throttled: bool, cx: &mut gpui_kit::Context<Workspace>| {
            let mut snapshot = make_timed_live_session(
                SourceFormat::Jfr,
                &["Thread A", "Thread B"],
                "Needle",
                0,
                100_000_000,
            );
            snapshot.end_ns = end;
            if let Some(live) = &mut ws.live {
                live.active = true;
                live.last_search_refresh = std::time::Instant::now();
                if !throttled {
                    live.last_search_refresh -= std::time::Duration::from_secs(1);
                }
            }
            ws.install_live_snapshot(
                ws.live_generation,
                LiveSource::Jfr,
                load::PreparedLiveSession::new(snapshot),
                cx,
            );
        };
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.start_live(crate::LiveConfig::default(), cx);
            ws.search_input
                .update(cx, |input, cx| input.set_value("Needle", window, cx));
            ws.recompute_search_matches(cx);
            append(ws, 200_000_000, false, cx);
        });
    });
    advance_frame(&mut cx, 55);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(ws.search_count(), 2);
            ws.step_search(1, cx);
            assert_eq!(ws.selected_slice.as_ref().unwrap().track_name, "Thread A");
            append(ws, 600_000_000, false, cx);
        });
    });
    advance_frame(&mut cx, 55);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(ws.search_count(), 2);
            ws.step_search(1, cx);
            assert_eq!(ws.selected_slice.as_ref().unwrap().track_name, "Thread B");
            append(ws, 1_000_000_000, true, cx);
            assert!(ws.search_pending());
            ws.step_search(-1, cx);
        });
    });
    advance_frame(&mut cx, 55);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(!ws.search_pending());
            assert_eq!(ws.selected_slice.as_ref().unwrap().track_name, "Thread A");
            let snapshot = make_timed_live_session(
                SourceFormat::Jfr,
                &["Thread C"],
                "Needle",
                1_000_000_000,
                1_100_000_000,
            );
            ws.install_live_snapshot(
                ws.live_generation,
                LiveSource::Jfr,
                load::PreparedLiveSession::new(snapshot),
                cx,
            );
            assert!(ws.selected_slice.is_none());
            ws.step_search(1, cx);
        });
    });
    advance_frame(&mut cx, 55);
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 1);
        assert_eq!(ws.selected_slice.as_ref().unwrap().track_name, "Thread C");
    });
}

#[gpui_kit::test]
fn live_jfr_only_expands_after_a_single_point_and_respects_one_ns_manual_zoom(
    cx: &mut TestAppContext,
) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.base = SessionSlot::new(LoadedSession::from_session(TraceSession::empty()), None);
            ws.reset_primary(cx);
            let sample =
                |end| make_timed_live_session(SourceFormat::Jfr, &["Main"], "Sleep", 0, end);
            let id = ws.add_live_source(sample(1), cx);
            let axes = |ws: &Workspace, cx: &gpui_kit::App| {
                ws.source_views()
                    .map(|s| s.timeline.read(cx).viewport.axis())
                    .collect::<Vec<_>>()
            };
            ws.update_live_source(id, sample(120_000), cx);
            assert_eq!(axes(ws, cx), [(0, 120_000); 2]);
            ws.update_live_source(id, sample(8_000_000_000), cx);
            assert_eq!(axes(ws, cx), [(3_000_000_000, 8_000_000_000); 2]);
            ws.panels
                .timeline
                .update(cx, |p, _| p.viewport.set_axis(555, 556));
            ws.update_live_source(id, sample(9_000_000_000), cx);
            assert_eq!(axes(ws, cx), [(555, 556); 2]);
        })
    });
}

#[gpui_kit::test]
fn live_rebase_keeps_the_same_absolute_reference_and_measurement_on_both_sources(
    cx: &mut TestAppContext,
) {
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let session = |format, origin| {
                let mut s = make_timed_live_session(format, &["Main"], "Wait", 0, 1_000_000_000);
                s.metadata.clock_id = Some("unix_realtime".into());
                s.metadata.clock_origin_ns = Some(origin);
                s
            };
            ws.update_live_primary(session(SourceFormat::Jfr, 1_000_000_000), cx);
            let id = ws.add_live_source(session(SourceFormat::Tracy, 1_000_000_000), cx);
            ws.focus_debug_frame(None, (100_000_000, 200_000_000), cx);
            ws.sources.reference = Some(150_000_000);
            ws.panels
                .timeline
                .update(cx, |p, _| p.viewport.set_axis(50_000_000, 250_000_000));
            ws.update_live_primary(session(SourceFormat::Jfr, 900_000_000), cx);
            assert_eq!(ws.sources.reference, Some(250_000_000));
            assert_eq!(
                ws.timeline_reference(TimelineTarget::Source(id)),
                Some(150_000_000)
            );
            ws.update_live_source(id, session(SourceFormat::Tracy, 975_000_000), cx);
            assert_eq!(
                ws.timeline_reference(TimelineTarget::Source(id)),
                Some(175_000_000)
            );
            for source in ws.source_views() {
                let viewport = source.timeline.read(cx).viewport;
                let (a, b) = viewport.axis();
                let (x, y) = viewport.measured_axis().unwrap();
                assert_eq!(
                    (source.mapping.to_axis(a), source.mapping.to_axis(b)),
                    (50_000_000, 250_000_000)
                );
                assert_eq!(
                    (source.mapping.to_axis(x), source.mapping.to_axis(y)),
                    (100_000_000, 200_000_000)
                );
            }
        })
    });
}

#[test]
fn live_relocation_checks_thread_identity_and_closed_native_zones() {
    use insights_model::{AnnotationValue, SliceAnnotation, TrackKind, TrackPayload};
    let mut trace = make_timed_live_session(SourceFormat::Tracy, &["Render"], "Frame", 0, 100);
    let mut next = make_timed_live_session(SourceFormat::Tracy, &["Render"], "Frame", 0, 200);
    let hit = Instance {
        start_ns: 0,
        track_id: 0,
        depth: 0,
        slice_index: 0,
    };
    let before = SelectedSlice::from_hit(&trace, hit).unwrap();
    next.tracks[0].kind = TrackKind::Thread { tid: 42 };
    assert!(SelectedSlice::relocate(&next, &before, 0).is_none());
    next.tracks[0].kind = TrackKind::Thread { tid: 1 };
    let name_id = trace.strings.intern("Frame");
    let category_id = trace.strings.intern("tracy.cpu");
    let key_id = trace.strings.intern("tracy.open");
    let TrackPayload::Timed(timed) = &mut trace.tracks[0].payload else {
        unreachable!()
    };
    timed.lanes[0] = insights_model::DepthLane::new(vec![insights_model::Slice {
        start_ns: 0,
        dur_ns: 100,
        name_id,
        category_id,
    }]);
    let closed = SelectedSlice::from_hit(&trace, hit).unwrap();
    assert!(SelectedSlice::relocate(&next, &closed, 0).is_none());
    let TrackPayload::Timed(timed) = &mut trace.tracks[0].payload else {
        unreachable!()
    };
    timed.annotations.push(SliceAnnotation {
        depth: 0,
        slice_index: 0,
        key_id,
        value: AnnotationValue::Bool(true),
    });
    trace.end_ns = 101;
    let open = SelectedSlice::from_hit(&trace, hit).unwrap();
    assert_eq!(
        SelectedSlice::relocate(&next, &open, 0).unwrap().end_ns(),
        200
    );
}

#[gpui_kit::test]
fn live_same_scope_survives_refresh_until_replaced_but_never_crosses_sources(
    cx: &mut TestAppContext,
) {
    let (workspace, mut cx) = mount(cx, false);
    let primary =
        |name| make_timed_live_session(SourceFormat::Tracy, &["Main"], name, 0, 1_000_000_000);
    let id = cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.update_live_primary(primary("Before"), cx);
            let id = ws.add_live_source(
                make_timed_live_session(SourceFormat::Jfr, &["JVM"], "Sleep", 0, 500_000_000),
                cx,
            );
            ws.focus_debug_frame(None, (100_000_000, 200_000_000), cx);
            id
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.update_live_primary(primary("After"), cx);
            assert_eq!(ws.active_markers()[0].path, ["Before"]);
            assert_eq!(ws.sources.evidence.len(), 1);
            assert_eq!(ws.sources.evidence[0].id, id);
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(ws.active_markers()[0].path, ["After"]);
            assert_eq!(ws.sources.evidence.len(), 2);
            assert_eq!(ws.sources.evidence[0].id, SourceId::PRIMARY);
            ws.update_live_primary(primary("Stale"), cx);
            assert!(ws.activate_source(id, cx));
            assert!(ws.scoped_analysis.is_none());
        })
    });
    cx.run_until_parked();
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.active_markers()[0].path, ["Sleep"]);
    });
}

#[test]
fn live_crossing_parent_keeps_identity_but_only_charges_retained_time() {
    let mut session = make_timed_live_session(SourceFormat::Tracy, &["Render"], "Long", 10, 150);
    session.start_ns = 90;
    let slot = load::PreparedLiveSession::new(session).into_slot();
    assert_eq!(slot.session.tracks[0].slice(0, 0).unwrap().start_ns, 10);
    assert_eq!(slot.analysis.markers()[0].inclusive_time_ns, 60);
}

#[gpui_kit::test]
fn live_unfiltered_query_is_published_with_each_prepared_snapshot(cx: &mut TestAppContext) {
    use insights_ingest::live::LiveSource;
    let (workspace, mut cx) = mount(cx, false);
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.start_live(crate::LiveConfig::default(), cx);
            ws.live.as_mut().unwrap().active = true;
            ws.search_input
                .update(cx, |input, cx| input.set_value("Needle", window, cx));
            ws.recompute_search_matches(cx);
        });
    });
    advance_frame(&mut cx, 60);
    for i in 1..=3 {
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.live.as_mut().unwrap().last_search_refresh = std::time::Instant::now();
                let snapshot = make_timed_live_session(
                    SourceFormat::Jfr,
                    &["A", "B", "C"][..i],
                    "Needle",
                    0,
                    100,
                );
                ws.prepare_live_snapshot(LiveSource::Jfr, Arc::new(snapshot), cx);
            });
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.search_count(), i);
            assert!(!ws.search_pending());
            assert_eq!(ws.search_matches.len(), 1);
        });
    }
    cx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let snapshot = make_timed_live_session(SourceFormat::Jfr, &["D"], "Needle", 0, 100);
            ws.prepare_live_snapshot(LiveSource::Jfr, Arc::new(snapshot), cx);
            ws.search_input
                .update(cx, |input, cx| input.set_value("Other", window, cx));
            ws.recompute_search_matches(cx);
        });
    });
    advance_frame(&mut cx, 60);
    workspace.read_with(&cx, |ws, _| {
        assert_eq!(ws.search_count(), 0);
        assert_eq!(ws.search_query, "other");
    });
}
