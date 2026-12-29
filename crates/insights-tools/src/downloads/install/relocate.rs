//! Move complete, receipted user installations. Never treat the selected
//! directory as a package, or copy paths supplied by an untrusted receipt.
use super::receipt::{RECEIPT, inventory};
use super::*;
use crate::storage::Change;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

pub(crate) fn installed(root: &Path) -> io::Result<Vec<Package>> {
    let mut found = Vec::new();
    for package in packages().filter(|p| p.downloadable()) {
        let dir = root.join(package.folder);
        match dir.symlink_metadata() {
            Ok(meta) if crate::paths::is_plain_dir(&meta) => {
                if dir.join(RECEIPT).try_exists()? {
                    found.push(package);
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(found)
}

fn stage_package(package: Package, src: &Path, dst: &Path) -> io::Result<()> {
    let receipt = Receipt::load(package, src)?;
    let mut files = BTreeMap::new();
    let mut links = BTreeMap::new();
    let mut dirs = BTreeSet::new();
    inventory(src, src, &mut files, &mut links, &mut dirs)?;
    if dirs != receipt.directories
        || links != receipt.links
        || !files.keys().eq(receipt.files.keys())
    {
        return Err(io::Error::other(format!(
            "Unexpected content in {}",
            src.display()
        )));
    }
    fs::create_dir(dst)?;
    for dir in dirs {
        fs::create_dir(dst.join(dir))?;
    }
    for file in files.keys() {
        fs::copy(src.join(file), dst.join(file))?;
    }
    #[cfg(windows)]
    if !links.is_empty() {
        return Err(io::Error::other("Unsupported tool link"));
    }
    // AMD SDK archives use relative links to sibling libraries on Linux.
    #[cfg(unix)]
    for (name, target) in links {
        if target.file_name().is_none_or(|n| Path::new(n) != target) {
            return Err(io::Error::other("Unsupported tool link"));
        }
        std::os::unix::fs::symlink(target, dst.join(name))?;
    }
    // A copy may have different mtimes. Rebuild the receipt and verify the
    // bytes against the original before publishing any package.
    Receipt::write(package, dst, receipt.version, &CancelToken::new())?;
    let copied = Receipt::load(package, dst)?;
    if copied
        .files
        .iter()
        .any(|(name, file)| receipt.files[name].sha256 != file.sha256)
    {
        return Err(io::Error::other(format!(
            "Modified tool files in {}",
            src.display()
        )));
    }
    Ok(())
}

pub(crate) fn move_packages(
    from: &Path,
    to: &Path,
    packages: Vec<Package>,
    save: impl FnOnce() -> io::Result<()>,
) -> io::Result<Change> {
    let staging = tempfile::tempdir_in(to)?;
    let mut locks = Vec::new();
    let mut terminal = Vec::new();
    for &package in &packages {
        locks.push(lock(from, package.folder)?);
        locks.push(lock(to, package.folder)?);
        let dest = to.join(package.folder);
        if dest.symlink_metadata().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", dest.display()),
            ));
        }
        match platform::path_state(package, Scope::User, from)? {
            PathState::On => {
                #[cfg(unix)]
                if to
                    .join(format!(".{}-links.json", package.folder))
                    .symlink_metadata()
                    .is_ok()
                {
                    return Err(io::Error::other(format!(
                        "Terminal entries for {} already exist",
                        package.name
                    )));
                }
                terminal.push(package);
            }
            PathState::Partial => {
                return Err(io::Error::other(format!(
                    "Resolve conflicting terminal links for {} first",
                    package.name
                )));
            }
            _ => {}
        }
        stage_package(
            package,
            &from.join(package.folder),
            &staging.path().join(package.folder),
        )?;
    }

    let mut published = Vec::new();
    let mut relinked = Vec::new();
    let mut overrides = Vec::new();
    let commit = || -> io::Result<()> {
        for &package in &packages {
            fs::rename(staging.path().join(package.folder), to.join(package.folder))?;
            published.push(package);
        }
        // An explicitly selected executable can itself be part of a managed
        // suite. Follow only exact matches, leaving external choices alone.
        for package in &packages {
            for (kind, file) in package.files() {
                let old = from.join(package.folder).join(file);
                if crate::saved_path(kind).as_ref() == Some(&old) {
                    crate::set_path(kind, Some(&to.join(package.folder).join(file)))?;
                    overrides.push((kind, old));
                }
            }
        }
        for package in terminal {
            relinked.push(package);
            platform::set_path(package, Scope::User, from, false)?;
            platform::set_path(package, Scope::User, to, true)?;
        }
        save()
    };
    if let Err(error) = commit() {
        for package in relinked.into_iter().rev() {
            platform::set_path(package, Scope::User, to, false)?;
            platform::set_path(package, Scope::User, from, true)?;
        }
        for (kind, old) in overrides {
            crate::set_path(kind, Some(&old))?;
        }
        for package in published {
            uninstall(package, to, || Ok(()))?;
        }
        return Err(error);
    }

    // Only retire the originals after the new configuration is durable.
    let mut result = Change::Applied;
    for package in packages {
        if uninstall(package, from, || Ok(())).is_err() {
            result = Change::OriginalsRemain;
        }
    }
    Ok(result)
}
