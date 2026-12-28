//! Shared host configuration/cache directories and canonical path helpers.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

const APP_DIR: &str = "echo-insights";

pub(crate) fn non_empty_env(var: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn absolute_env_dir(var: &str) -> Option<PathBuf> {
    non_empty_env(var).filter(|path| path.is_absolute())
}

/// User configuration directory (`$XDG_CONFIG_HOME/echo-insights`, `%APPDATA%\echo-insights`,
/// or `$HOME/.config/echo-insights`). Empty or relative XDG values are ignored per spec.
pub fn config_dir() -> Option<PathBuf> {
    let base = absolute_env_dir("XDG_CONFIG_HOME")
        .or_else(|| non_empty_env("APPDATA"))
        .or_else(|| non_empty_env("HOME").map(|home| home.join(".config")))?;
    Some(base.join(APP_DIR))
}

/// User cache directory (`$XDG_CACHE_HOME/echo-insights`, `%LOCALAPPDATA%\echo-insights`,
/// or `$HOME/.cache/echo-insights`). Empty or relative XDG values are ignored per spec.
pub fn cache_dir() -> Option<PathBuf> {
    let base = absolute_env_dir("XDG_CACHE_HOME")
        .or_else(|| non_empty_env("LOCALAPPDATA"))
        .or_else(|| non_empty_env("HOME").map(|home| home.join(".cache")))?;
    Some(base.join(APP_DIR))
}

/// Canonicalize a path without emitting Windows verbatim `\\?\` prefixes that external
/// Win32/Qt viewers and RenderDoc may reject.
pub fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// Windows junctions are directory reparse points, not necessarily symlinks.
pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(crate) fn is_plain_dir(meta: &std::fs::Metadata) -> bool {
    meta.is_dir() && !is_link(meta)
}
