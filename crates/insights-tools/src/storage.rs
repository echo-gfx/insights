//! Per-user storage preferences shared by the GUI, decoders and CLI.
//! The default cache also contains legacy binaries. Only decode data moves.
use crate::{
    cache, cache_dir, canonical_path, config_dir,
    downloads::{self, Scope},
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Location {
    DecodeCache,
    UserTools,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Existing {
    Ask,
    Move,
    Keep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    NeedsChoice,
    Applied,
    /// The new location is active, but some originals could not be removed.
    OriginalsRemain,
}

#[derive(Default, Deserialize, Serialize)]
struct Preferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    cache: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<PathBuf>,
}

impl Preferences {
    fn load(config: &Path) -> io::Result<Self> {
        match fs::read(config.join("storage.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    fn custom(&self, location: Location) -> Option<&Path> {
        match location {
            Location::DecodeCache => &self.cache,
            Location::UserTools => &self.tools,
        }
        .as_deref()
        .filter(|p| p.is_absolute())
    }

    fn directory(&self, location: Location) -> Option<PathBuf> {
        self.custom(location)
            .map(Path::to_owned)
            .or_else(|| location.default_dir())
    }

    fn save(&self, config: &Path) -> io::Result<()> {
        cache::atomic_write_bytes(&config.join("storage.json"), &serde_json::to_vec(self)?)
    }
}

impl Location {
    pub fn default_dir(self) -> Option<PathBuf> {
        match self {
            Self::DecodeCache => cache_dir(),
            Self::UserTools => Scope::User.default_root().ok(),
        }
    }

    pub fn custom(self) -> Option<PathBuf> {
        Preferences::load(&config_dir()?)
            .ok()?
            .custom(self)
            .map(Path::to_owned)
    }

    pub fn directory(self) -> Option<PathBuf> {
        self.custom().or_else(|| self.default_dir())
    }

    /// Pass None to restore the platform default. Recheck the previous location
    /// after a prompt in case a second window changed it in the meantime.
    pub fn change(
        self,
        previous: Option<&Path>,
        selected: Option<&Path>,
        existing: Existing,
    ) -> io::Result<Change> {
        let config = config_dir().ok_or_else(|| io::Error::other("No configuration directory"))?;
        self.change_in(&config, previous, selected, existing)
    }

    fn change_in(
        self,
        config: &Path,
        previous: Option<&Path>,
        selected: Option<&Path>,
        existing: Existing,
    ) -> io::Result<Change> {
        let _lock = downloads::lock(config, "storage")?;
        let mut prefs = Preferences::load(config)?;
        if previous != prefs.directory(self).as_deref() {
            return Err(io::Error::other("Storage location changed. Try again."));
        }
        let default = self.default_dir();
        let target = selected
            .or(default.as_deref())
            .filter(|p| p.is_absolute() && p.to_str().is_some())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let other = match self {
            Self::DecodeCache => Self::UserTools,
            Self::UserTools => Self::DecodeCache,
        };
        let same = previous.is_some_and(|p| same_dir(p, target));
        if !same {
            for protected in [
                previous.map(Path::to_owned),
                prefs.directory(other),
                other.default_dir(),
                Scope::System.default_root().ok(),
                Some(config.to_owned()),
            ]
            .into_iter()
            .flatten()
            {
                if overlaps(&protected, target) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Choose a directory separate from {}", protected.display()),
                    ));
                }
            }
        }
        let source = previous.filter(|_| !same && existing != Existing::Keep);
        if existing == Existing::Ask
            && let Some(from) = source
        {
            let has_data = match self {
                Self::DecodeCache => !cache::movable_files(from)?.is_empty(),
                Self::UserTools => !downloads::relocate::installed(from)?.is_empty(),
            };
            if has_data {
                return Ok(Change::NeedsChoice);
            }
        }

        fs::create_dir_all(target)?;
        let target = canonical_path(target)?;
        tempfile::NamedTempFile::new_in(&target)?.close()?;

        let custom = (!default.is_some_and(|p| same_dir(&p, &target))).then(|| target.clone());
        match self {
            Self::DecodeCache => prefs.cache = custom,
            Self::UserTools => prefs.tools = custom,
        }
        let save = || prefs.save(config);
        if existing == Existing::Move
            && let Some(from) = source
        {
            return match self {
                Self::DecodeCache => move_cache(from, &target, cache::movable_files(from)?, save),
                Self::UserTools => downloads::relocate::move_packages(
                    from,
                    &target,
                    downloads::relocate::installed(from)?,
                    save,
                ),
            };
        }
        save()?;
        Ok(Change::Applied)
    }
}

// Also resolve an existing parent of a not-yet-created default directory.
fn resolved(path: &Path) -> PathBuf {
    for parent in path.ancestors() {
        if let Ok(base) = canonical_path(parent) {
            let suffix = path.strip_prefix(parent).unwrap();
            return if suffix.as_os_str().is_empty() {
                base
            } else {
                base.join(suffix)
            };
        }
    }
    path.to_owned()
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    #[cfg(windows)]
    return a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    #[cfg(not(windows))]
    return a == b;
}

fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    #[cfg(windows)]
    let (a, b) = (
        PathBuf::from(a.to_string_lossy().to_lowercase()),
        PathBuf::from(b.to_string_lossy().to_lowercase()),
    );
    a.starts_with(&b) || b.starts_with(&a)
}

fn move_cache(
    from: &Path,
    to: &Path,
    files: Vec<PathBuf>,
    save: impl FnOnce() -> io::Result<()>,
) -> io::Result<Change> {
    // Across volumes, publish complete entries only. Never replace a file
    // someone else already has in a selected folder.
    let mut created = Vec::new();
    let copy = || -> io::Result<()> {
        for relative in &files {
            let dst = to.join(relative);
            let dir = dst.parent().unwrap();
            fs::create_dir_all(dir)?;
            if !crate::paths::is_plain_dir(&dir.symlink_metadata()?) {
                return Err(io::Error::other(format!(
                    "Invalid cache directory: {}",
                    dir.display()
                )));
            }
            let source = from.join(relative);
            // Linking on one volume avoids duplicating multi-GiB entries and
            // leaves the source available until the preference is committed.
            if let Err(e) = fs::hard_link(&source, &dst) {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    return Err(io::Error::new(
                        e.kind(),
                        format!("{} already exists", dst.display()),
                    ));
                }
                let mut file = tempfile::NamedTempFile::new_in(dir)?;
                io::copy(&mut fs::File::open(source)?, &mut file)?;
                file.as_file().sync_all()?;
                file.persist_noclobber(&dst).map_err(|e| e.error)?;
            }
            created.push(dst);
        }
        save()
    };
    if let Err(e) = copy() {
        for path in created {
            let _ = fs::remove_file(path);
        }
        return Err(e);
    }
    let mut result = Change::Applied;
    for relative in files {
        if fs::remove_file(from.join(relative)).is_err() {
            result = Change::OriginalsRemain;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Location::{DecodeCache, UserTools};

    const KEY: &str = "perfetto/v1-0123456789abcdef0123456789abcdef.sqlite";

    #[test]
    fn changing_one_location_preserves_the_other_and_never_adopts_relative_paths() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("config");
        let cache = temp.path().join("cache");
        let tools = temp.path().join("tools");
        let prefs = Preferences {
            cache: Some("relative".into()),
            tools: Some(tools.clone()),
        };
        prefs.save(&config)?;
        let current = prefs.directory(DecodeCache);
        assert_eq!(current, DecodeCache.default_dir());
        let change = |target: &Path| {
            DecodeCache.change_in(&config, current.as_deref(), Some(target), Existing::Keep)
        };
        assert!(change(Path::new("relative")).is_err());
        assert!(change(&tools).is_err());
        assert!(change(&tools.join("nested")).is_err());
        assert!(change(&config).is_err());
        assert_eq!(change(&cache)?, Change::Applied);
        assert!(change(&temp.path().join("stale")).is_err());
        let prefs = Preferences::load(&config)?;
        assert_eq!(
            prefs.custom(DecodeCache),
            Some(canonical_path(&cache)?.as_path())
        );
        assert_eq!(prefs.custom(UserTools), Some(tools.as_path()));
        Ok(())
    }

    #[test]
    fn cache_switch_can_cancel_move_or_reuse_previous_files() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("config");
        let from = temp.path().join("old");
        let to = temp.path().join("new");
        let prefs = Preferences {
            cache: Some(from.clone()),
            tools: None,
        };
        prefs.save(&config)?;
        cache::atomic_write_bytes(&from.join(KEY), b"cache")?;
        cache::atomic_write_bytes(&from.join("perfetto/other.sqlite"), b"keep")?;
        cache::atomic_write_bytes(&from.join("tools/trace_processor_shell"), b"binary")?;
        let change = |mode| DecodeCache.change_in(&config, Some(&from), Some(&to), mode);
        assert_eq!(change(Existing::Ask)?, Change::NeedsChoice);
        assert_eq!(Preferences::load(&config)?.cache, Some(from.clone()));
        assert!(!to.exists());
        assert!(from.join(KEY).exists());
        assert!(!to.join(KEY).exists());
        assert_eq!(change(Existing::Keep)?, Change::Applied);
        assert!(from.join(KEY).exists());
        assert!(!to.join(KEY).exists());
        let current = Preferences::load(&config)?.cache;
        DecodeCache.change_in(&config, current.as_deref(), Some(&from), Existing::Keep)?;
        let current = Preferences::load(&config)?.cache;
        let change = |mode| DecodeCache.change_in(&config, current.as_deref(), Some(&to), mode);
        cache::atomic_write_bytes(&to.join(KEY), b"unrelated")?;
        assert!(change(Existing::Move).is_err());
        assert_eq!(fs::read(to.join(KEY))?, b"unrelated");
        assert_eq!(Preferences::load(&config)?.cache, current);
        fs::remove_file(to.join(KEY))?;
        assert_eq!(change(Existing::Move)?, Change::Applied);
        assert_eq!(fs::read(to.join(KEY))?, b"cache");
        assert!(!from.join(KEY).exists());
        assert_eq!(fs::read(from.join("perfetto/other.sqlite"))?, b"keep");
        assert_eq!(
            fs::read(from.join("tools/trace_processor_shell"))?,
            b"binary"
        );
        Ok(())
    }

    #[test]
    fn failed_cache_save_keeps_originals_and_rolls_back_copies() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let from = temp.path().join("old");
        let to = temp.path().join("new");
        cache::atomic_write_bytes(&from.join(KEY), b"cache")?;
        let failure = || Err(io::ErrorKind::PermissionDenied.into());
        assert!(move_cache(&from, &to, vec![KEY.into()], failure).is_err());
        assert_eq!(fs::read(from.join(KEY))?, b"cache");
        assert!(!to.join(KEY).exists());
        Ok(())
    }
}
