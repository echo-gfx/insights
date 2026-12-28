pub(crate) mod relocate;
use super::{Instance, Package, PathState, archive, packages, platform};
use crate::{ToolKind, canonical_path, is_executable, process::CancelToken};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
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

const RECEIPT: &str = ".insights-install.json";
const STAGING_RECEIPT: &str = ".insights-staging";

struct InstallStage(PathBuf);

fn is_owned_stage(path: &Path, package: Package) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if !meta.file_type().is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let invalid_permissions = meta.permissions().mode() & 0o777 != 0o711;
        if invalid_permissions {
            return false;
        }
    }
    let marker = path.join(STAGING_RECEIPT);
    if !marker
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_file())
    {
        return false;
    }
    let Ok(contents) = fs::read_to_string(marker) else {
        return false;
    };
    let mut lines = contents.lines();
    lines.next() == Some("echo-insights-staging-v1")
        && lines.next() == Some(package.folder)
        && lines.next().is_some_and(|size| size.parse::<u64>().is_ok())
        && lines.next().is_none()
}

impl InstallStage {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for InstallStage {
    fn drop(&mut self) {
        if let Some(folder) = self.0.file_name().and_then(|name| name.to_str())
            && let Some(package) = packages().find(|package| package.folder == folder)
            && is_owned_stage(&self.0, package)
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct FileRecord {
    size: u64,
    modified: SystemTime,
    sha256: String,
    executable: bool,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    package: String,
    version: String,
    files: BTreeMap<PathBuf, FileRecord>,
    links: BTreeMap<PathBuf, PathBuf>,
    directories: BTreeSet<PathBuf>,
}

fn inventory(
    root: &Path,
    dir: &Path,
    files: &mut BTreeMap<PathBuf, u64>,
    links: &mut BTreeMap<PathBuf, PathBuf>,
    directories: &mut BTreeSet<PathBuf>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap();
        let meta = entry.metadata()?;
        if crate::paths::is_plain_dir(&meta) {
            directories.insert(relative.to_path_buf());
            inventory(root, &path, files, links, directories)?;
        } else if meta.is_symlink() {
            links.insert(relative.to_path_buf(), fs::read_link(path)?);
        } else if !meta.is_file() || crate::paths::is_link(&meta) {
            return Err(io::Error::other(format!(
                "Invalid tool file: {}",
                path.display()
            )));
        } else if relative != Path::new(RECEIPT) {
            files.insert(relative.to_path_buf(), meta.len());
        }
    }
    Ok(())
}

impl Receipt {
    fn write(
        package: Package,
        dir: &Path,
        version: String,
        cancel: &CancelToken,
    ) -> io::Result<()> {
        let mut files = BTreeMap::new();
        let mut links = BTreeMap::new();
        let mut directories = BTreeSet::new();
        inventory(dir, dir, &mut files, &mut links, &mut directories)?;
        let executable_paths = package
            .files()
            .map(|(_, name)| PathBuf::from(name))
            .collect::<BTreeSet<_>>();
        for name in executable_paths.iter() {
            let path = dir.join(name);
            if !is_executable(&path) || path.is_symlink() || path.metadata()?.len() == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Missing or invalid {}", name.display()),
                ));
            }
        }
        let files = files
            .into_iter()
            .map(|(path, size)| {
                let full_path = dir.join(&path);
                let metadata = full_path.metadata()?;
                Ok((
                    path.clone(),
                    FileRecord {
                        size,
                        modified: metadata.modified()?,
                        sha256: digest(&full_path, cancel)?,
                        executable: executable_paths.contains(&path),
                    },
                ))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        let receipt = Self {
            package: package.folder.into(),
            version,
            files,
            links,
            directories,
        };
        serde_json::to_writer(File::create_new(dir.join(RECEIPT))?, &receipt)?;
        Ok(())
    }

    fn load(package: Package, dir: &Path) -> io::Result<Self> {
        if dir
            .symlink_metadata()
            .is_ok_and(|m| crate::paths::is_plain_dir(&m))
            && dir
                .join(RECEIPT)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && !crate::paths::is_link(&m))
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
        self.files.iter().all(|(path, record)| {
            let file = dir.join(path);
            let Ok(metadata) = file.symlink_metadata() else {
                return false;
            };
            metadata.file_type().is_file()
                && metadata.len() == record.size
                && (!record.executable || is_executable(&file))
                && (metadata.modified().ok() == Some(record.modified)
                    || digest(&file, &CancelToken::new())
                        .is_ok_and(|actual| actual == record.sha256))
        }) && self.links.iter().all(|(path, target)| {
            let path = dir.join(path);
            path.symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_symlink())
                && fs::read_link(path).is_ok_and(|actual| actual == *target)
        }) && self.directories.iter().all(|path| {
            dir.join(path)
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_dir())
        }) && package.files().all(|(_, name)| {
            self.files
                .get(Path::new(name))
                .is_some_and(|record| record.executable)
        })
    }

    fn unmanaged_path(&self, dir: &Path) -> io::Result<Option<PathBuf>> {
        let mut files = BTreeMap::new();
        let mut links = BTreeMap::new();
        let mut directories = BTreeSet::new();
        inventory(dir, dir, &mut files, &mut links, &mut directories)?;
        if let Some(extra) = files
            .keys()
            .chain(links.keys())
            .find(|path| !self.files.contains_key(*path) && !self.links.contains_key(*path))
        {
            return Ok(Some(dir.join(extra)));
        }
        if let Some(extra) = directories
            .iter()
            .find(|path| !self.directories.contains(*path))
        {
            return Ok(Some(dir.join(extra)));
        }
        Ok(None)
    }

    fn check_owned(package: Package, dir: &Path) -> io::Result<()> {
        let receipt = Self::load(package, dir)?;
        if let Some(path) = receipt.unmanaged_path(dir)? {
            return Err(io::Error::other(format!(
                "Unmanaged content: {}",
                path.display()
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
    // Stage inside the destination filesystem. The fixed suite directory is
    // protected by the install lock and exposes archive length for UI progress.
    fn staging_dir(self, root: &Path, size: u64) -> io::Result<InstallStage> {
        let stage_root = root.join(".insights-staging");
        match fs::create_dir(&stage_root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let meta = fs::symlink_metadata(&stage_root)?;
        if !meta.file_type().is_dir() {
            return Err(io::Error::other("Invalid staging directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o022 != 0 {
                return Err(io::Error::other(
                    "Staging directory is writable by other users",
                ));
            }
            fs::set_permissions(&stage_root, fs::Permissions::from_mode(0o711))?;
        }

        let stage = InstallStage(stage_root.join(self.folder));
        fs::create_dir(stage.path())?;
        let marker = format!("echo-insights-staging-v1\n{}\n{size}\n", self.folder);
        if let Err(error) = fs::write(stage.path().join(STAGING_RECEIPT), marker) {
            let _ = fs::remove_dir_all(stage.path());
            return Err(error);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(error) = fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o711))
            {
                let _ = fs::remove_dir_all(stage.path());
                return Err(error);
            }
        }
        Ok(stage)
    }

    pub fn progress(self, scope: Scope) -> Option<InstallProgress> {
        self.progress_in(&scope.root().ok()?)
    }

    fn progress_in(self, root: &Path) -> Option<InstallProgress> {
        let dir = root.join(".insights-staging").join(self.folder);
        if !dir
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_dir())
        {
            return None;
        }
        let marker = fs::read_to_string(dir.join(STAGING_RECEIPT)).ok()?;
        let mut lines = marker.lines();
        if lines.next()? != "echo-insights-staging-v1" || lines.next()? != self.folder {
            return None;
        }
        let total = lines.next()?.parse::<u64>().ok()?;
        if dir.join("content").is_dir() {
            return Some(InstallProgress::Installing);
        }
        let bytes = dir.join("download").metadata().ok()?.len();
        Some(if bytes >= total {
            InstallProgress::Verifying
        } else {
            InstallProgress::Downloading((bytes.saturating_mul(100) / total) as u8)
        })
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
                let stage_root = self.staging_dir(&root, release.size)?;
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

pub(crate) struct InstallLock(File);

impl Drop for InstallLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly share the open file description.
        // Release the lock here instead of waiting for the last copy to close.
        let _ = fs2::FileExt::unlock(&self.0);
    }
}

pub(crate) fn lock(root: &Path, id: &str) -> io::Result<InstallLock> {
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

// Recover an interrupted swap before starting a new operation. Keep an
// unhealthy destination aside instead of discarding a healthy backup.
fn recover(package: Package, dest: &Path, backup: &Path) -> io::Result<()> {
    if backup.try_exists()? {
        Receipt::check_owned(package, backup)?;
        let backup_receipt = Receipt::load(package, backup)?;
        if !backup_receipt.healthy(package, backup) {
            return Err(io::Error::other(format!(
                "Unhealthy recovery backup: {}",
                backup.display()
            )));
        }
        if dest.try_exists()? {
            let dest_receipt = Receipt::load(package, dest).map_err(|_| {
                io::Error::other(format!(
                    "Refusing to replace unmanaged tool directory: {}",
                    dest.display()
                ))
            })?;
            if dest_receipt.healthy(package, dest) {
                if let Some(path) = dest_receipt.unmanaged_path(dest)? {
                    return Err(io::Error::other(format!(
                        "Unmanaged content: {}",
                        path.display()
                    )));
                }
                fs::remove_dir_all(backup)?;
            } else {
                let preserve_destination = dest_receipt.unmanaged_path(dest)?.is_some();
                let quarantine = tempfile::Builder::new()
                    .prefix(&format!(".{}-recovery-", package.folder))
                    .tempdir_in(dest.parent().unwrap())?;
                let quarantined = quarantine.path().join(package.folder);
                fs::rename(dest, &quarantined)?;
                if let Err(error) = fs::rename(backup, dest) {
                    if let Err(rollback) = fs::rename(&quarantined, dest) {
                        let saved = quarantine.keep();
                        return Err(io::Error::other(format!(
                            "{error}. Preserve {}: {rollback}",
                            saved.join(package.folder).display()
                        )));
                    }
                    return Err(error);
                }
                if preserve_destination {
                    let _ = quarantine.keep();
                }
            }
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

fn cleanup_staging(root: &Path, package: Package) -> io::Result<()> {
    let stage_root = root.join(".insights-staging");
    let meta = match fs::symlink_metadata(&stage_root) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !meta.file_type().is_dir() {
        return Err(io::Error::other("Invalid staging directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let writable_by_others = meta.permissions().mode() & 0o022 != 0;
        if writable_by_others {
            return Err(io::Error::other(
                "Staging directory is writable by other users",
            ));
        }
    }
    let stage = stage_root.join(package.folder);
    match stage.symlink_metadata() {
        Ok(meta) if meta.file_type().is_dir() => {
            if is_owned_stage(&stage, package) {
                fs::remove_dir_all(stage)?;
            } else {
                return Err(io::Error::other(format!(
                    "Unmanaged staging directory: {}",
                    stage.display()
                )));
            }
        }
        Ok(_) => return Err(io::Error::other("Invalid staging directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(())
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
    use crate::{
        ToolKind::Tracy,
        downloads::{package_for, release::Release},
    };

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
        drop(stage);
        assert_eq!(progress(), None);
        Ok(())
    }

    #[test]
    fn cleanup_only_removes_receipted_staging_directories() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let package = package_for(Tracy).unwrap();
        let managed = package.staging_dir(root.path(), 100)?;
        let managed_path = managed.path().to_owned();
        std::mem::forget(managed);
        let user = root
            .path()
            .join(".insights-staging/.tracy-install-local-notes.100");
        fs::create_dir(&user)?;
        fs::write(user.join("notes.txt"), "Keep this file")?;
        cleanup_staging(root.path(), package)?;
        assert!(!managed_path.exists());
        assert_eq!(fs::read(user.join("notes.txt"))?, b"Keep this file");
        assert!(user.exists());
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
        fs::create_dir(dest.join("managed"))?;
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
        Receipt::write(package, dest, info.version, &CancelToken::new())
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

    #[cfg(unix)]
    #[test]
    fn receipts_preserve_and_validate_archive_symlinks() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join(package.folder);
        stage_suite(package, &dir, "v1")?;
        fs::remove_file(dir.join(RECEIPT))?;
        std::os::unix::fs::symlink("runtime", dir.join("runtime-link"))?;
        Receipt::write(package, &dir, release().version, &CancelToken::new())?;
        let receipt = Receipt::load(package, &dir)?;
        assert!(receipt.healthy(package, &dir));
        let executable = receipt
            .files
            .get(Path::new(package.file(Tracy).unwrap()))
            .unwrap();
        assert!(executable.executable);
        assert_eq!(
            executable.size,
            fs::metadata(dir.join(package.file(Tracy).unwrap()))?.len()
        );
        assert_eq!(
            receipt.links.get(Path::new("runtime-link")),
            Some(&PathBuf::from("runtime"))
        );
        fs::remove_file(dir.join("runtime-link"))?;
        std::os::unix::fs::symlink("other-runtime", dir.join("runtime-link"))?;
        assert!(!receipt.healthy(package, &dir));
        Ok(())
    }

    #[test]
    fn recovery_discards_an_unhealthy_destination_without_user_content() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dest = root.join(package.folder);
        let backup = root.join(format!(".{}.previous", package.folder));
        stage_suite(package, &dest, "broken")?;
        stage_suite(package, &backup, "v1")?;
        fs::remove_file(dest.join("runtime"))?;
        recover(package, &dest, &backup)?;
        assert_eq!(Receipt::load(package, &dest)?.version, "v1");
        assert!(!root.read_dir()?.flatten().any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".tracy-recovery-")
        }));
        Ok(())
    }

    #[test]
    fn recovery_preserves_unmanaged_content_from_an_unhealthy_destination() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dest = root.join(package.folder);
        let backup = root.join(format!(".{}.previous", package.folder));
        stage_suite(package, &dest, "broken")?;
        stage_suite(package, &backup, "v1")?;
        fs::remove_file(dest.join("runtime"))?;
        fs::write(dest.join("user-notes.txt"), "keep me")?;

        recover(package, &dest, &backup)?;

        assert_eq!(Receipt::load(package, &dest)?.version, "v1");
        let recovery = root
            .read_dir()?
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".tracy-recovery-")
            })
            .ok_or_else(|| io::Error::other("Missing preserved recovery directory"))?;
        assert_eq!(
            fs::read(recovery.path().join(package.folder).join("user-notes.txt"))?,
            b"keep me"
        );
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
        assert!(Receipt::write(package, &stage, release().version, &cancel).is_err());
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
        fs::write(dest.join("runtime"), "changed")?;
        assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
        fs::write(dest.join("runtime"), "library")?;
        assert!(Receipt::load(package, &dest)?.healthy(package, &dest));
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
        fs::create_dir(dest.join("user-empty"))?;
        assert!(Receipt::check_owned(package, &dest).is_err());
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

    #[test]
    fn relocation_only_publishes_verified_packages_after_a_successful_save() -> io::Result<()> {
        let package = package_for(Tracy).unwrap();
        let temp = tempfile::tempdir()?;
        let from = temp.path().join("current");
        let to = temp.path().join("chosen");
        let src = from.join(package.folder);
        let dst = to.join(package.folder);
        stage_suite(package, &src, "v1")?;
        fs::create_dir_all(&dst)?;
        fs::write(dst.join("private"), b"mine")?;
        let migrate = || relocate::move_packages(&from, &to, vec![package], || Ok(()));
        assert!(migrate().is_err());
        assert_eq!(fs::read(dst.join("private"))?, b"mine");
        fs::remove_file(dst.join("private"))?;
        fs::remove_dir(&dst)?;
        fs::write(src.join("private"), b"keep")?;
        assert!(migrate().is_err());
        assert_eq!(fs::read(src.join("private"))?, b"keep");
        fs::remove_file(src.join("private"))?;
        fs::write(src.join("runtime"), b"edited!")?;
        assert!(migrate().is_err());
        assert!(!dst.exists());
        fs::write(src.join("runtime"), b"library")?;
        let error = relocate::move_packages(&from, &to, vec![package], || {
            Err(io::ErrorKind::PermissionDenied.into())
        });
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!dst.exists());
        assert!(Receipt::load(package, &src)?.healthy(package, &src));
        fs::write(from.join("unrelated"), b"keep")?;
        assert_eq!(migrate()?, crate::storage::Change::Applied);
        assert!(Receipt::load(package, &dst)?.healthy(package, &dst));
        assert!(!src.exists());
        assert_eq!(fs::read(from.join("unrelated"))?, b"keep");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn user_tool_location_tracks_owned_links_and_restore_default() -> io::Result<()> {
        // Use the real path discovery code without changing HOME for parallel tests.
        const CHILD: &str = "INSIGHTS_TEST_STORAGE_HOME";
        let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) else {
            let home = tempfile::tempdir()?;
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "downloads::install::tests::user_tool_location_tracks_owned_links_and_restore_default", "--nocapture"])
                .env(CHILD, home.path()).env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path().join(".config"))
                .env("XDG_DATA_HOME", home.path().join(".local/share"))
                .env("XDG_CACHE_HOME", home.path().join(".cache"))
                .env_remove("INSIGHTS_TRACY")
                .output()?;
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return Ok(());
        };
        use crate::storage::{Change, Existing, Location::UserTools};
        let package = package_for(Tracy).unwrap();
        let system = Scope::System.root()?;
        let from = Scope::User.root()?;
        let to = home.join("custom");
        let original = from.join(package.folder);
        stage_suite(package, &original, "v1")?;
        fs::remove_file(original.join(RECEIPT))?;
        std::os::unix::fs::symlink("runtime", original.join("runtime-link"))?;
        Receipt::write(package, &original, "v1".into(), &CancelToken::new())?;
        platform::set_path(package, Scope::User, &from, true)?;
        let link = home.join(".local/bin/tracy-profiler");
        let target = |root: &Path| root.join(package.folder).join(package.file(Tracy).unwrap());
        assert_eq!(fs::read_link(&link)?, target(&from));
        crate::set_path(Tracy, Some(&target(&from)))?;
        let external = home.join("external-export");
        fs::copy(target(&from), &external)?;
        crate::set_path(ToolKind::TracyExport, Some(&external))?;
        let change = |mode| UserTools.change(Some(&from), Some(&to), mode);
        assert_eq!(change(Existing::Ask)?, Change::NeedsChoice);
        assert_eq!(fs::read_link(&link)?, target(&from));
        assert!(
            relocate::move_packages(&from, &to, vec![package], || Err(
                io::ErrorKind::PermissionDenied.into()
            ))
            .is_err()
        );
        assert_eq!(fs::read_link(&link)?, target(&from));
        assert_eq!(crate::saved_path(Tracy), Some(target(&from)));
        assert_eq!(change(Existing::Move)?, Change::Applied);
        assert_eq!(fs::read_link(&link)?, target(&to));
        assert_eq!(crate::saved_path(Tracy), Some(target(&to)));
        assert_eq!(crate::saved_path(ToolKind::TracyExport), Some(external));
        assert_eq!(crate::discover(Tracy).unwrap().executable, target(&to));
        assert_eq!(Scope::System.root()?, system);
        assert_eq!(
            UserTools.change(Some(&to), None, Existing::Move)?,
            Change::Applied
        );
        assert_eq!(UserTools.custom(), None);
        assert_eq!(crate::saved_path(Tracy), Some(target(&from)));
        assert_eq!(fs::read_link(&link)?, target(&from));
        assert_eq!(fs::read(original.join("runtime-link"))?, b"library");
        assert_eq!(package.instance(Scope::User).unwrap().path, PathState::On);
        Ok(())
    }
}
