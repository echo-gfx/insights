//! Theme setup and persisted user preferences.
//!
//! The workbench palette is bundled from `themes/echo.json` at build time, so
//! the application looks identical no matter which directory it launches from.
//! Timeline colors are built once per mode and stay independent of interaction colors.

use insights_i18n::{Language, t};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeMode, ThemeSet};
use gpui_kit::{App, WindowAppearance};
use serde::{Deserialize, Serialize};

const ECHO_THEME: &str = include_str!("../../../themes/echo.json");

pub(crate) const ALLOWED_TARGET_FPS: [u32; 5] = insights_query::analysis::FPS_PRESETS;
pub(crate) const MAX_RECENT_FILES: usize = 8;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemePreference {
    System,
    Light,
    #[default]
    Dark,
}

impl ThemePreference {
    pub(crate) fn resolve(self, appearance: WindowAppearance) -> ThemeMode {
        match self {
            Self::System => appearance.into(),
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }
}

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

/// Persisted UI preferences stored in `$XDG_CONFIG_HOME/echo-insights/settings.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct UserPreferences {
    pub theme: ThemePreference,
    pub language: Language,
    pub target_fps: u32,
    pub time_unit: TimeUnit,
    pub default_inspector_open: bool,
    pub default_bottom_open: bool,
    pub wheel_zoom: bool,
    pub recent_files: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_open_dir: Option<PathBuf>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            theme: ThemePreference::default(),
            language: Language::System,
            target_fps: 60,
            time_unit: TimeUnit::Auto,
            default_inspector_open: true,
            default_bottom_open: true,
            wheel_zoom: true,
            recent_files: Vec::new(),
            last_open_dir: None,
        }
    }
}

impl UserPreferences {
    pub(crate) fn record_recent_file(&mut self, path: PathBuf) {
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    // A background load finishing later must not change the last folder
    // selected in either recording dialog. Older preferences have only recents.
    pub(crate) fn recording_directory(&self) -> Option<&Path> {
        self.last_open_dir
            .as_deref()
            .into_iter()
            .chain(self.recent_files.iter().filter_map(|path| path.parent()))
            .find(|path| path.is_absolute() && path.is_dir())
    }

    pub(crate) fn normalize(&mut self) {
        if !ALLOWED_TARGET_FPS.contains(&self.target_fps) {
            self.target_fps = 60;
        }
        self.recent_files.truncate(MAX_RECENT_FILES);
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

/// Loads persisted preferences, falling back gracefully on missing or invalid files.
pub(crate) fn load_preferences() -> UserPreferences {
    let mut prefs = std::fs::read_to_string(preference_path())
        .ok()
        .and_then(|text| serde_json::from_str::<UserPreferences>(&text).ok())
        .unwrap_or_default();
    prefs.normalize();
    prefs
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
        assert_eq!(prefs.theme, ThemePreference::Dark);
        assert_eq!(prefs.target_fps, 60);
        assert_eq!(prefs.time_unit, TimeUnit::Auto);
        assert!(prefs.default_inspector_open);
        assert!(prefs.default_bottom_open);
        assert!(prefs.wheel_zoom);
        assert_eq!(prefs.frame_budget_ns(), 16_666_667);
    }

    #[test]
    fn only_system_mode_follows_window_changes() {
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            assert_eq!(
                ThemePreference::System.resolve(appearance),
                ThemeMode::from(appearance)
            );
            assert_eq!(ThemePreference::Light.resolve(appearance), ThemeMode::Light);
            assert_eq!(ThemePreference::Dark.resolve(appearance), ThemeMode::Dark);
        }
    }

    #[test]
    fn display_preferences_round_trip() {
        let prefs = UserPreferences {
            theme: ThemePreference::System,
            language: Language::SimplifiedChinese,
            target_fps: 120,
            ..UserPreferences::default()
        };
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(saved.contains("zh-CN"));
        assert_eq!(
            serde_json::from_str::<UserPreferences>(&saved).unwrap(),
            prefs
        );
        let unknown: UserPreferences = serde_json::from_str(&saved.replace("zh-CN", "fr")).unwrap();
        assert_eq!(unknown.language, Language::System);
        assert_eq!(unknown.theme, ThemePreference::System);
        assert_eq!(unknown.target_fps, 120);
    }

    #[test]
    fn invalid_target_fps_normalizes_to_60() {
        let mut prefs = UserPreferences {
            target_fps: 17,
            ..UserPreferences::default()
        };
        prefs.normalize();
        assert_eq!(prefs.target_fps, 60);
    }

    #[test]
    fn recording_directory_persists_independently_of_load_order() {
        let temp = tempfile::tempdir().unwrap();
        let mut prefs = UserPreferences::default();
        assert_eq!(prefs.recording_directory(), None);
        prefs.record_recent_file(temp.path().join("recording.json"));
        prefs.record_recent_file(temp.path().join("missing/other.json"));
        assert_eq!(prefs.recording_directory(), Some(temp.path()));
        let picked = temp.path().join("picked");
        std::fs::create_dir(&picked).unwrap();
        prefs.last_open_dir = Some(picked.clone());
        let saved = serde_json::to_string(&prefs).unwrap();
        let restored: UserPreferences = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.recording_directory(), Some(picked.as_path()));
        std::fs::remove_dir(picked).unwrap();
        assert_eq!(restored.recording_directory(), Some(temp.path()));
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
