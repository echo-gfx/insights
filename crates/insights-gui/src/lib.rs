//! Resizable desktop workbench for inspecting GPU trace sessions.

extern crate gpui_kit as gpui;
mod actions;
mod palette;
mod panels;
mod session;
mod style;
mod theme;
pub mod viewport;
mod views;
mod workspace;

use std::path::PathBuf;

use gpui_kit::component::Root;
use gpui_kit::{WindowOptions, point, prelude::*, px, size};
use workspace::build_workspace;

/// One additional timeline. A signed offset explicitly locates its first
/// timestamp relative to the primary recording's start.
#[derive(Clone, Debug)]
pub struct AdditionalSource {
    pub path: PathBuf,
    pub offset_ns: Option<i64>,
}

/// Real-time analyzer sources opened in the desktop workbench.
#[derive(Clone, Debug, Default)]
pub struct LiveConfig {
    pub tracy: Option<(String, u16)>,
    pub jfr_pid: Option<u32>,
    pub launch: Option<LiveTarget>,
    pub attach_launched_jfr: bool,
}

/// Target process Echo launches and attaches to with JFR.
#[derive(Clone, Debug)]
pub struct LiveTarget {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// Starts the desktop application with a trace loaded from the optional source,
/// or on the Welcome screen when `source` is `None`.
pub fn run(source: Option<PathBuf>, compare: Option<PathBuf>) {
    run_with_sources(source, compare, Vec::new())
}

pub fn run_with_sources(
    source: Option<PathBuf>,
    compare: Option<PathBuf>,
    additional: Vec<AdditionalSource>,
) {
    run_with_live_sources(source, compare, additional, None)
}

pub fn run_with_live_sources(
    source: Option<PathBuf>,
    compare: Option<PathBuf>,
    additional: Vec<AdditionalSource>,
    live: Option<LiveConfig>,
) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let prefs = theme::load_preferences();
            apply_language(prefs.language);
            theme::init(prefs.theme.resolve(cx.window_appearance()), cx);
            actions::bind_keys(cx);
            open_workspace_window(source, compare, additional, live, prefs, cx);
        });
}

fn open_workspace_window(
    source: Option<PathBuf>,
    compare: Option<PathBuf>,
    additional: Vec<AdditionalSource>,
    live: Option<LiveConfig>,
    prefs: theme::UserPreferences,
    cx: &mut gpui_kit::App,
) {
    let window_options = WindowOptions {
        window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
            origin: point(px(20.), px(20.)),
            size: size(px(1280.), px(760.)),
        })),
        app_id: Some("echo-insights".to_owned()),
        window_min_size: Some(size(px(720.), px(460.))),
        window_decorations: Some(gpui_kit::WindowDecorations::Server),
        ..gpui_kit::component::TitleBar::window_options()
    };
    gpui_kit::open_window(window_options, cx, move |window, cx| {
        window.set_window_title("Echo Insights");
        let workspace = build_workspace(
            window,
            cx,
            source.as_deref(),
            compare.as_deref(),
            additional,
            live,
            prefs,
        );
        cx.new(|cx| Root::new(workspace, window, cx))
    })
    .detach_and_log_err(cx);
}

fn apply_language(language: insights_i18n::Language) {
    let locale = language.resolve();
    insights_i18n::set_locale(locale);
    gpui_kit::component::set_locale(locale.tag());
}
