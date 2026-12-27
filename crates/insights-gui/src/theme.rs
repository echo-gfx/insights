//! Theme setup and persisted user preferences.
//!
//! The workbench palette is bundled from `themes/echo.json` at build time, so
//! the application looks identical no matter which directory it launches from.
//! Timeline colors are built once per mode and stay independent of interaction colors.

use insights_i18n::{Language, t};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::App;
use gpui_kit::component::theme::{Theme, ThemeMode, ThemeSet};
use serde::{Deserialize, Serialize};

const ECHO_THEME: &str = include_str!("../../../themes/echo.json");

pub(crate) const ALLOWED_TARGET_FPS: [u32; 5] = insights_query::analysis::FPS_PRESETS;
pub(crate) const MAX_RECENT_FILES: usize = 8;

/// Preferred display unit for durations and ruler ticks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TimeUnit {
    #[default]
    Auto,
    Ms,
    Us,
}

impl TimeUnit {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => t!("ui.common.auto"),
            Self::Ms => "ms",
            Self::Us => "µs",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ColorScale {
    #[default]
    Viridis,
    Cividis,
    Inferno,
    Magma,
    Plasma,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TimelineColoring {
    #[default]
    Name,
    Duration,
}

/// Persisted UI preferences stored in `$XDG_CONFIG_HOME/echo-insights/settings.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct UserPreferences {
    pub theme: String,
    pub language: Language,
    pub color_scale: ColorScale,
    pub timeline_coloring: TimelineColoring,
    pub target_fps: u32,
    pub time_unit: TimeUnit,
    pub default_inspector_open: bool,
    pub default_bottom_open: bool,
    pub wheel_zoom: bool,
    pub recent_files: Vec<PathBuf>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            theme: "dark".to_owned(),
            language: Language::System,
            color_scale: ColorScale::default(),
            timeline_coloring: TimelineColoring::default(),
            target_fps: 60,
            time_unit: TimeUnit::Auto,
            default_inspector_open: true,
            default_bottom_open: true,
            wheel_zoom: true,
            recent_files: Vec::new(),
        }
    }
}

impl UserPreferences {
    pub(crate) fn is_light(&self) -> bool {
        self.theme.eq_ignore_ascii_case("light")
    }

    pub(crate) fn set_light(&mut self, light: bool) {
        self.theme = if light { "light" } else { "dark" }.to_owned();
    }

    pub(crate) fn record_recent_file(&mut self, path: PathBuf) {
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    pub(crate) fn normalized(mut self) -> Self {
        if !ALLOWED_TARGET_FPS.contains(&self.target_fps) {
            self.target_fps = 60;
        }
        self.theme = if self.is_light() { "light" } else { "dark" }.to_owned();
        self.recent_files.truncate(MAX_RECENT_FILES);
        self
    }

    pub(crate) fn frame_budget_ns(&self) -> u64 {
        1_000_000_000_u64.div_ceil(self.target_fps.max(1) as u64)
    }
}

/// Installs the bundled Echo Insights palette as the registered light/dark
/// pair and applies `mode`.
pub(crate) fn init(mode: ThemeMode, cx: &mut App) {
    // `change` creates the global `Theme` on first call.
    Theme::change(mode, None, cx);
    let theme_set: ThemeSet =
        serde_json::from_str(ECHO_THEME).expect("bundled themes/echo.json is valid");
    let mut light = None;
    let mut dark = None;
    for config in theme_set.themes {
        if config.mode.is_dark() {
            dark = Some(config);
        } else {
            light = Some(config);
        }
    }
    // Registration only: the mode is unchanged, so no theme is applied yet.
    Theme::update(cx, |theme| {
        if let Some(config) = light {
            theme.light_theme = Rc::new(config);
        }
        if let Some(config) = dark {
            theme.dark_theme = Rc::new(config);
        }
    });
    Theme::change(mode, None, cx);
}

/// Loads persisted preferences, falling back gracefully on missing or legacy files.
pub(crate) fn load_preferences() -> UserPreferences {
    std::fs::read_to_string(preference_path())
        .ok()
        .and_then(|text| serde_json::from_str::<UserPreferences>(&text).ok())
        .map(UserPreferences::normalized)
        .unwrap_or_default()
}

/// Persists preferences so the next launch restores them.
pub(crate) fn save_preferences(prefs: &UserPreferences) -> anyhow::Result<()> {
    let path = preference_path();
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let contents = serde_json::to_vec_pretty(prefs)?;
    std::fs::write(path, contents)?;
    Ok(())
}

pub(crate) fn preference_path() -> PathBuf {
    insights_tools::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("settings.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preferences_are_sane() {
        let prefs = UserPreferences::default();
        assert!(!prefs.is_light());
        assert_eq!(prefs.target_fps, 60);
        assert_eq!(prefs.time_unit, TimeUnit::Auto);
        assert!(prefs.default_inspector_open);
        assert!(prefs.default_bottom_open);
        assert!(prefs.wheel_zoom);
        assert_eq!(prefs.frame_budget_ns(), 16_666_667);
        assert_eq!(prefs.color_scale, ColorScale::Viridis);
        assert_eq!(prefs.timeline_coloring, TimelineColoring::Name);
    }

    #[test]
    fn legacy_theme_only_json_deserializes() {
        let prefs: UserPreferences =
            serde_json::from_str(r#"{"theme":"light"}"#).expect("legacy json parses");
        let prefs = prefs.normalized();
        assert!(prefs.is_light());
        assert_eq!(prefs.target_fps, 60);
        assert_eq!(prefs.time_unit, TimeUnit::Auto);
        assert!(prefs.default_inspector_open);
        assert!(prefs.default_bottom_open);
        assert!(prefs.wheel_zoom);
    }

    #[test]
    fn language_round_trips_without_losing_legacy_preferences() {
        let mut prefs: UserPreferences =
            serde_json::from_str(r#"{"theme":"light","target_fps":120}"#).unwrap();
        assert_eq!(prefs.language, Language::System);
        prefs.language = Language::SimplifiedChinese;
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(saved.contains("zh-CN"));
        assert_eq!(
            serde_json::from_str::<UserPreferences>(&saved).unwrap(),
            prefs
        );
        let unknown: UserPreferences = serde_json::from_str(&saved.replace("zh-CN", "fr")).unwrap();
        assert_eq!(unknown.language, Language::System);
        assert!(unknown.is_light());
        assert_eq!(unknown.target_fps, 120);
    }

    #[test]
    fn invalid_target_fps_normalizes_to_60() {
        let prefs = UserPreferences {
            target_fps: 17,
            ..UserPreferences::default()
        }
        .normalized();
        assert_eq!(prefs.target_fps, 60);
    }

    #[test]
    fn color_preferences_round_trip() {
        let prefs = UserPreferences {
            color_scale: ColorScale::Cividis,
            timeline_coloring: TimelineColoring::Duration,
            ..UserPreferences::default()
        };
        let saved = serde_json::to_string(&prefs).unwrap();
        assert_eq!(
            serde_json::from_str::<UserPreferences>(&saved).unwrap(),
            prefs
        );
    }

    #[test]
    fn recent_files_deduplicates_and_caps() {
        let mut prefs = UserPreferences::default();
        for i in 0..10 {
            prefs.record_recent_file(PathBuf::from(format!("/tmp/trace_{i}.pftrace")));
        }
        assert_eq!(prefs.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(prefs.recent_files[0], PathBuf::from("/tmp/trace_9.pftrace"));
        prefs.record_recent_file(PathBuf::from("/tmp/trace_5.pftrace"));
        assert_eq!(prefs.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(prefs.recent_files[0], PathBuf::from("/tmp/trace_5.pftrace"));
    }
}
