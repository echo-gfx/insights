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
use gpui_kit::component::theme::ThemeMode;
use gpui_kit::{WindowOptions, point, prelude::*, px, size};
use workspace::{build_synthetic_workspace, build_workspace};

/// Starts the desktop application with a trace loaded from the optional source,
/// or on the Welcome screen when `source` is `None`.
pub fn run(source: Option<PathBuf>, compare: Option<PathBuf>) {
    run_inner(source, compare, None);
}

/// Starts the desktop application preloaded with a generated synthetic trace.
pub fn run_synthetic(slices: usize, frames: usize) {
    run_inner(None, None, Some((slices, frames)));
}

fn run_inner(source: Option<PathBuf>, compare: Option<PathBuf>, synthetic: Option<(usize, usize)>) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let prefs = theme::load_preferences();
            apply_language(prefs.language);
            let mode = if prefs.is_light() {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            };
            theme::init(mode, cx);
            actions::bind_keys(cx);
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
                let workspace = match synthetic {
                    Some((slices, frames)) => {
                        build_synthetic_workspace(window, cx, slices, frames, prefs)
                    }
                    None => {
                        build_workspace(window, cx, source.as_deref(), compare.as_deref(), prefs)
                    }
                };
                cx.new(|cx| Root::new(workspace, window, cx))
            })
            .detach_and_log_err(cx);
        });
}

fn apply_language(language: insights_i18n::Language) {
    let locale = language.resolve();
    insights_i18n::set_locale(locale);
    gpui_kit::component::set_locale(locale.tag());
}
