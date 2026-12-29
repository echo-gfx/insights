mod receipt;
pub(crate) mod relocate;
mod stage;
mod swap;
#[cfg(test)]
mod tests;

use super::{Instance, Package, PathState, archive, packages, platform};
use crate::{ToolKind, canonical_path, is_executable, process::CancelToken};
#[cfg(test)]
use receipt::RECEIPT;
use receipt::Receipt;
pub(crate) use receipt::fallback_executable;
use sha2::{Digest, Sha256};
use stage::cleanup_staging;
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
pub(crate) use swap::lock;
use swap::{recover, replace, uninstall};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    User,
    System,
}

impl Scope {
    pub const ALL: [Self; 2] = [Self::User, Self::System];

    pub(super) fn root(self) -> io::Result<PathBuf> {
        if self == Self::User
            && let Some(path) = crate::storage::Location::UserTools.custom()
        {
            return Ok(path);
        }
        self.default_root()
    }

    pub(crate) fn default_root(self) -> io::Result<PathBuf> {
        platform::root(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Install,
    Uninstall,
    Terminal(bool),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallProgress {
    Downloading(u8),
    Verifying,
    Installing,
}

impl Action {
    pub(super) fn argument(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Uninstall => "uninstall",
            Self::Terminal(true) => "enable",
            Self::Terminal(false) => "disable",
        }
    }
}

pub(super) fn check_cancel(cancel: &CancelToken) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Cancelled"));
    }
    Ok(())
}

pub(crate) fn digest(path: &Path, cancel: &CancelToken) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        check_cancel(cancel)?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl Package {
    pub fn progress(self, scope: Scope) -> Option<InstallProgress> {
        stage::progress_in(self, &scope.root().ok()?)
    }

    pub fn instance(self, scope: Scope) -> Option<Instance> {
        let root = scope.root().ok()?;
        let directory = root.join(self.folder);
        let receipt = Receipt::load(self, &directory).ok()?;
        let healthy = receipt.healthy(self, &directory);
        Some(Instance {
            scope,
            directory,
            healthy,
            version: receipt.version,
            path: platform::path_state(self, scope, &root).unwrap_or(PathState::Unavailable),
        })
    }

    pub(super) fn healthy_directory(self, scope: Scope) -> Option<PathBuf> {
        let dir = self.directory(scope).ok()?;
        Receipt::load(self, &dir)
            .ok()?
            .healthy(self, &dir)
            .then_some(dir)
    }

    pub fn apply(self, scope: Scope, action: Action, cancel: &CancelToken) -> io::Result<()> {
        check_cancel(cancel)?;
        if !self.downloadable() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        match scope {
            Scope::User => self.apply_local(scope, action, cancel),
            Scope::System => platform::elevate(self, action, cancel),
        }
    }

    fn apply_local(self, scope: Scope, action: Action, cancel: &CancelToken) -> io::Result<()> {
        let root = scope.root()?;
        let _lock = lock(&root, self.folder)?;
        if scope == Scope::User && scope.root()? != root {
            return Err(io::Error::other("Tool location changed. Try again."));
        }
        let dest = root.join(self.folder);
        let backup = root.join(format!(".{}.previous", self.folder));
        match action {
            Action::Terminal(enable) => {
                if enable && !self.instance(scope).is_some_and(|i| i.healthy) {
                    return Err(io::Error::other("Repair this installation first"));
                }
                platform::set_path(self, scope, &root, enable)
            }
            Action::Uninstall => {
                recover(self, &dest, &backup)?;
                uninstall(self, &root, || {
                    platform::set_path(self, scope, &root, false)
                })
            }
            Action::Install => {
                cleanup_staging(&root, self)?;
                recover(self, &dest, &backup)?;
                if dest.try_exists()? {
                    Receipt::check_owned(self, &dest)?;
                }
                let release = self.release(cancel)?;
                let stage_root = stage::staging_dir(self, &root, release.size)?;
                let file = stage_root.path().join("download");
                release.download(&file, cancel)?;
                let stage = stage_root.path().join("content");
                archive::unpack(self, &release, &file, &stage, cancel)?;
                Receipt::write(self, &stage, release.version, cancel)?;
                check_cancel(cancel)?;
                replace(self, &stage, &dest, &backup)
            }
        }
    }
}

/// The elevated process accepts only catalog identifiers. It resolves the
/// release, verifies it and derives the system destination itself.
pub fn run_worker(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let args = args.collect::<Vec<_>>();
    let [action, id, options @ ..] = args.as_slice() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let package = packages()
        .find(|p| p.downloadable() && id == p.folder)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let action = match action.to_str() {
        Some("install") => Action::Install,
        Some("uninstall") => Action::Uninstall,
        Some("enable") => Action::Terminal(true),
        Some("disable") => Action::Terminal(false),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let cancel = CancelToken::new();
    match options {
        [] => {}
        [signal] if action == Action::Install => {
            platform::watch_cancel(package, signal, cancel.clone())?
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    // Only the dedicated worker creates shared installations. Keep the
    // directories traversable and runtimes readable even with a private umask.
    #[cfg(unix)]
    let mask = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let result = package.apply_local(Scope::System, action, &cancel);
    #[cfg(unix)]
    rustix::process::umask(mask);
    result
}
