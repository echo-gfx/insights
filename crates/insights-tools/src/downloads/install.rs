use super::{Instance, Package, PathState, archive, packages, platform, release::Release};
use crate::{ToolKind, canonical_path, is_executable, process::CancelToken};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    User,
    System,
}

impl Scope {
    pub const ALL: [Self; 2] = [Self::User, Self::System];

    pub(super) fn root(self) -> io::Result<PathBuf> {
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

const RECEIPT: &str = ".insights-install.json";

#[derive(Serialize, Deserialize)]
struct Receipt {
    package: String,
    version: String,
    source: String,
    sha256: String,
    files: BTreeMap<PathBuf, u64>,
    executables: BTreeMap<PathBuf, (SystemTime, String)>,
}

fn inventory(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, u64>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap();
        if entry.file_type()?.is_dir() {
            inventory(root, &path, files)?;
        } else if relative != Path::new(RECEIPT) {
            files.insert(relative.to_path_buf(), entry.metadata()?.len());
        }
    }
    Ok(())
}

impl Receipt {
    fn write(
        package: Package,
        dir: &Path,
        release: Release,
        cancel: &CancelToken,
    ) -> io::Result<()> {
        let mut files = BTreeMap::new();
        inventory(dir, dir, &mut files)?;
        let mut executables = BTreeMap::new();
        for (_, name) in package.files() {
            let path = dir.join(name);
            if !is_executable(&path) || path.is_symlink() || path.metadata()?.len() == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Missing or invalid {name}"),
                ));
            }
            executables.insert(
                PathBuf::from(name),
                (path.metadata()?.modified()?, digest(&path, cancel)?),
            );
        }
        let receipt = Self {
            package: package.folder.into(),
            version: release.version,
            source: release.url,
            sha256: release.sha256,
            files,
            executables,
        };
        serde_json::to_writer(File::create_new(dir.join(RECEIPT))?, &receipt)?;
        Ok(())
    }

    fn load(package: Package, dir: &Path) -> io::Result<Self> {
        if !dir.is_symlink()
            && !dir.join(RECEIPT).is_symlink()
            && let Ok(bytes) = fs::read(dir.join(RECEIPT))
            && let Ok(receipt) = serde_json::from_slice::<Self>(&bytes)
            && receipt.package == package.folder
        {
            return Ok(receipt);
        }
        Err(io::Error::other(format!(
            "Unmanaged tool directory: {}",
            dir.display()
        )))
    }

    fn healthy(&self, package: Package, dir: &Path) -> bool {
        // A missing runtime invalidates the suite for both discovery and settings.
        if !self.files.iter().all(|(path, &len)| {
            dir.join(path)
                .symlink_metadata()
                .is_ok_and(|meta| meta.len() == len)
        }) {
            return false;
        }
        package.files().all(|(_, name)| {
            let path = dir.join(name);
            let Some((time, sha256)) = self.executables.get(Path::new(name)) else {
                return false;
            };
            let Ok(meta) = path.symlink_metadata() else {
                return false;
            };
            // Ordinary discovery is metadata-only. Recheck the digest if a
            // binary has been modified since installation.
            meta.is_file()
                && is_executable(&path)
                && self.files.contains_key(Path::new(name))
                && (meta.modified().ok() == Some(*time)
                    || digest(&path, &CancelToken::new()).is_ok_and(|hash| hash == *sha256))
        })
    }

    fn check_owned(package: Package, dir: &Path) -> io::Result<()> {
        let receipt = Self::load(package, dir)?;
        let mut files = BTreeMap::new();
        inventory(dir, dir, &mut files)?;
        if let Some(extra) = files.keys().find(|p| !receipt.files.contains_key(*p)) {
            return Err(io::Error::other(format!(
                "Unmanaged file: {}",
                dir.join(extra).display()
            )));
        }
        Ok(())
    }
}

// PATH and portable directories may link back to an incomplete installation.
// Apply the same health check to the real target as to direct discovery.
pub(crate) fn fallback_executable(kind: ToolKind, path: &Path) -> bool {
    if !is_executable(path) {
        return false;
    }
    if let Some(package) = super::package_for(kind)
        && let Some(name) = package.file(kind)
        && let Ok(target) = canonical_path(path)
        && let Some(dir) = target.ancestors().nth(Path::new(name).components().count())
        && dir.join(RECEIPT).is_file()
    {
        return Receipt::load(package, dir).is_ok_and(|receipt| receipt.healthy(package, dir));
    }
    true
}

impl Package {
    // Both local and elevated installers stage in the destination filesystem.
    // Include the expected byte count in the temporary directory name so the
    // UI can observe curl's output without passing writable paths to a worker.
    fn staging_dir(self, root: &Path, size: u64) -> io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix(&format!(".{}-install-", self.folder))
            .suffix(&format!(".{size}"))
            .tempdir_in(root)
    }

    pub fn progress(self, scope: Scope) -> Option<InstallProgress> {
        self.progress_in(&scope.root().ok()?)
    }

    fn progress_in(self, root: &Path) -> Option<InstallProgress> {
        let prefix = format!(".{}-install-", self.folder);
        let dir = fs::read_dir(root)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .filter(|e| e.file_type().is_ok_and(|ty| ty.is_dir()))
            .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())?
            .path();
        if dir.join("content").is_dir() {
            return Some(InstallProgress::Installing);
        }
        let total = dir.extension()?.to_str()?.parse::<u64>().ok()?;
        let bytes = dir.join("download").metadata().ok()?.len();
        Some(if bytes >= total {
            InstallProgress::Verifying
        } else {
            InstallProgress::Downloading((bytes.saturating_mul(100) / total) as u8)
        })
    }

    pub fn instance(self, scope: Scope) -> Option<Instance> {
        let directory = self.directory(scope).ok()?;
        let receipt = Receipt::load(self, &directory).ok()?;
        let healthy = receipt.healthy(self, &directory);
        Some(Instance {
            scope,
            directory,
            healthy,
            version: receipt.version,
            path: platform::path_state(self, scope).unwrap_or(PathState::Unavailable),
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
        let dest = root.join(self.folder);
        let backup = root.join(format!(".{}.previous", self.folder));
        recover(self, &dest, &backup)?;
        match action {
            Action::Terminal(enable) => {
                if enable && !self.instance(scope).is_some_and(|i| i.healthy) {
                    return Err(io::Error::other("Repair this installation first"));
                }
                platform::set_path(self, scope, enable)
            }
            Action::Uninstall => uninstall(self, &root, || platform::set_path(self, scope, false)),
            Action::Install => {
                if dest.try_exists()? {
                    Receipt::check_owned(self, &dest)?;
                }
                let release = self.release(cancel)?;
                let temp = self.staging_dir(&root, release.size)?;
                let file = temp.path().join("download");
                release.download(&file, cancel)?;
                let stage = temp.path().join("content");
                archive::unpack(self, &release, &file, &stage, cancel)?;
                Receipt::write(self, &stage, release, cancel)?;
                check_cancel(cancel)?;
                replace(self, &stage, &dest, &backup)
            }
        }
    }
}

pub(super) struct InstallLock(File);

impl Drop for InstallLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly share the open file description.
        // Release the lock here instead of waiting for the last copy to close.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub(super) fn lock(root: &Path, id: &str) -> io::Result<InstallLock> {
    fs::create_dir_all(root)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(format!(".{id}.lock")))?;
    fs2::FileExt::try_lock_exclusive(&file)
        .map_err(|err| io::Error::other(format!("Cannot lock {id}: {err}")))?;
    Ok(InstallLock(file))
}

// Recover an interrupted swap before starting a new operation. Never delete
// a backup unless the current directory also belongs to this suite.
fn recover(package: Package, dest: &Path, backup: &Path) -> io::Result<()> {
    if backup.try_exists()? {
        Receipt::check_owned(package, backup)?;
        if dest.try_exists()? {
            Receipt::load(package, dest)?;
            fs::remove_dir_all(backup)?;
        } else {
            fs::rename(backup, dest)?;
        }
    }
    Ok(())
}

fn replace(package: Package, stage: &Path, dest: &Path, backup: &Path) -> io::Result<()> {
    if !dest.try_exists()? {
        return fs::rename(stage, dest);
    }
    Receipt::check_owned(package, dest)?;
    fs::rename(dest, backup)?;
    if let Err(err) = fs::rename(stage, dest) {
        fs::rename(backup, dest)?;
        return Err(err);
    }
    fs::remove_dir_all(backup)
}

fn uninstall(
    package: Package,
    root: &Path,
    remove_from_terminal: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let dest = root.join(package.folder);
    Receipt::check_owned(package, &dest)?;
    let trash = tempfile::tempdir_in(root)?;
    let removed = trash.path().join(package.folder);
    fs::rename(&dest, &removed)?;
    if let Err(err) = remove_from_terminal() {
        if let Err(rollback) = fs::rename(&removed, &dest) {
            let saved = trash.keep();
            return Err(io::Error::other(format!(
                "{err}. Restore {}: {rollback}",
                saved.display()
            )));
        }
        return Err(err);
    }
    trash.close()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolKind::Tracy, downloads::package_for};

    fn release() -> Release {
        Release {
            version: "v1".into(),
            url: "https://example.invalid/test.zip".into(),
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            prefix: String::new(),
        }
    }

    #[test]
    fn progress_follows_staged_bytes_verification_and_cleanup() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let package = package_for(Tracy).unwrap();
        let progress = || package.progress_in(root.path());
        let stage = package.staging_dir(root.path(), 200)?;
        let file = File::create(stage.path().join("download"))?;
        file.set_len(125)?;
        assert_eq!(progress(), Some(InstallProgress::Downloading(62)));
        file.set_len(200)?;
        assert_eq!(progress(), Some(InstallProgress::Verifying));
        fs::create_dir(stage.path().join("content"))?;
        assert_eq!(progress(), Some(InstallProgress::Installing));
        drop(file);
        stage.close()?;
        assert_eq!(progress(), None);
        Ok(())
    }

    #[test]
    fn verification_requires_exact_length_hash_and_no_cancellation() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("archive");
        let cancel = CancelToken::new();
        for bad in [b"".as_slice(), b"ab", b"bad", b"abcd", b"<html>404</html>"] {
            fs::write(&file, bad)?;
            assert_eq!(
                release().verify(&file, &cancel).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        fs::write(&file, "abc")?;
        release().verify(&file, &cancel)?;
        cancel.cancel();
        assert_eq!(
            release().verify(&file, &cancel).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        Ok(())
    }

    fn stage_suite(package: Package, dest: &Path, version: &str) -> io::Result<()> {
        fs::create_dir_all(dest)?;
        for (_, name) in package.files() {
            let path = dest.join(name);
            fs::write(&path, version)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
            }
        }
        fs::write(dest.join("runtime"), "library")?;
        let mut info = release();
        info.version = version.into();
        Receipt::write(package, dest, info, &CancelToken::new())
    }

    #[test]
    fn user_and_system_updates_repairs_and_removals_are_independent() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let [user, system] = Scope::ALL.map(|scope| temp.path().join(format!("{scope:?}")));
        let install = |root: &Path, version: &str| -> io::Result<()> {
            let stage = root.join("stage");
            stage_suite(package, &stage, version)?;
            replace(
                package,
                &stage,
                &root.join(package.folder),
                &root.join(".tracy.previous"),
            )
        };
        let personal = user.join(package.folder);
        let shared = system.join(package.folder);
        install(&system, "v1")?;
        install(&user, "v1")?;
        install(&user, "v2")?;
        fs::remove_file(personal.join("runtime"))?;
        assert!(!Receipt::load(package, &personal)?.healthy(package, &personal));
        install(&user, "v2")?;
        assert!(Receipt::load(package, &personal)?.healthy(package, &personal));
        assert_eq!(Receipt::load(package, &personal)?.version, "v2");
        assert!(
            uninstall(package, &system, || Err(
                io::ErrorKind::PermissionDenied.into()
            ))
            .is_err()
        );
        assert_eq!(Receipt::load(package, &shared)?.version, "v1");
        uninstall(package, &user, || Ok(()))?;
        assert!(!personal.exists());
        assert!(Receipt::load(package, &shared)?.healthy(package, &shared));
        uninstall(package, &system, || Ok(()))?;
        assert!(!shared.exists());
        Ok(())
    }

    #[test]
    fn incomplete_suite_and_failed_swap_preserve_the_previous_installation() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dest = root.join("tracy");
        let stage = root.join("stage");
        let backup = root.join(".tracy.previous");
        let cancel = CancelToken::new();
        fs::create_dir(&dest)?;
        assert!(Receipt::check_owned(package, &dest).is_err());
        stage_suite(package, &dest, "old")?;
        fs::create_dir(&stage)?;
        let first = package.file(Tracy).unwrap();
        fs::copy(dest.join(first), stage.join(first))?;
        assert!(Receipt::write(package, &stage, release(), &cancel).is_err());
        assert!(!stage.join(RECEIPT).exists());

        // Fail the second rename after the original directory was moved.
        assert!(replace(package, &root.join("gone"), &dest, &backup).is_err());
        assert!(!backup.exists());
        fs::rename(&dest, &backup)?;
        recover(package, &dest, &backup)?;
        assert!(Receipt::load(package, &dest)?.healthy(package, &dest));
        for (_, name) in package.files() {
            assert_eq!(fs::read(dest.join(name))?, b"old");
        }
        fs::remove_file(dest.join("runtime"))?;
        assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
        assert!(!fallback_executable(Tracy, &dest.join(first)));
        #[cfg(unix)]
        {
            let link = root.join("tracy-profiler");
            std::os::unix::fs::symlink(dest.join(first), &link)?;
            assert!(!fallback_executable(Tracy, &link));
        }
        fs::write(dest.join("runtime"), "library")?;
        assert!(fallback_executable(Tracy, &dest.join(first)));
        fs::write(dest.join(first), "truncated")?;
        assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
        fs::write(dest.join("mine"), "custom")?;
        assert!(Receipt::check_owned(package, &dest).is_err());
        Ok(())
    }

    #[test]
    fn lock_serializes_mutations_of_one_suite_only() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let guard = lock(temp.path(), "tracy")?;
        assert!(lock(temp.path(), "tracy").is_err());
        lock(temp.path(), "perfetto")?;
        drop(guard);
        lock(temp.path(), "tracy")?;
        Ok(())
    }

    #[test]
    fn worker_rejects_external_sources_paths_and_unknown_actions() {
        for args in [
            vec!["install", "tracy", "some-directory"],
            vec!["install", "../tracy"],
            vec!["install", "unreal"],
            vec!["unknown", "perfetto"],
        ] {
            assert_eq!(
                run_worker(args.into_iter().map(OsString::from))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }
}
