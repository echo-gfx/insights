//! Suite locking, crash recovery, atomic directory swap, and removal.
use super::{Package, Receipt};
use std::{
    fs::{self, File},
    io,
    path::Path,
};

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
pub(super) fn recover(package: Package, dest: &Path, backup: &Path) -> io::Result<()> {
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

pub(super) fn replace(
    package: Package,
    stage: &Path,
    dest: &Path,
    backup: &Path,
) -> io::Result<()> {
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

pub(super) fn uninstall(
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
