//! Staging directory ownership, creation, progress reporting, and cleanup.
use super::{InstallProgress, Package, packages};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const STAGING_RECEIPT: &str = ".insights-staging";

pub(super) struct InstallStage(PathBuf);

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
    pub(super) fn path(&self) -> &Path {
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

// Stage inside the destination filesystem. The fixed suite directory is
// protected by the install lock and exposes archive length for UI progress.
pub(super) fn staging_dir(package: Package, root: &Path, size: u64) -> io::Result<InstallStage> {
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

    let stage = InstallStage(stage_root.join(package.folder));
    fs::create_dir(stage.path())?;
    let marker = format!("echo-insights-staging-v1\n{}\n{size}\n", package.folder);
    if let Err(error) = fs::write(stage.path().join(STAGING_RECEIPT), marker) {
        let _ = fs::remove_dir_all(stage.path());
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o711)) {
            let _ = fs::remove_dir_all(stage.path());
            return Err(error);
        }
    }
    Ok(stage)
}

pub(super) fn progress_in(package: Package, root: &Path) -> Option<InstallProgress> {
    let dir = root.join(".insights-staging").join(package.folder);
    if !dir
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_dir())
    {
        return None;
    }
    let marker = fs::read_to_string(dir.join(STAGING_RECEIPT)).ok()?;
    let mut lines = marker.lines();
    if lines.next()? != "echo-insights-staging-v1" || lines.next()? != package.folder {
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

pub(super) fn cleanup_staging(root: &Path, package: Package) -> io::Result<()> {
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
