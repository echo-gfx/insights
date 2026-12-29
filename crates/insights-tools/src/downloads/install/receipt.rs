//! Installation receipt serialization, inventory, and integrity checks.
use super::{Package, ToolKind, canonical_path, digest, is_executable};
use crate::process::CancelToken;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(super) const RECEIPT: &str = ".insights-install.json";

#[derive(Serialize, Deserialize)]
pub(super) struct FileRecord {
    pub(super) size: u64,
    pub(super) modified: SystemTime,
    pub(super) sha256: String,
    pub(super) executable: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    pub(super) package: String,
    pub(super) version: String,
    pub(super) files: BTreeMap<PathBuf, FileRecord>,
    pub(super) links: BTreeMap<PathBuf, PathBuf>,
    pub(super) directories: BTreeSet<PathBuf>,
}

pub(super) fn inventory(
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
    pub(super) fn write(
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

    pub(super) fn load(package: Package, dir: &Path) -> io::Result<Self> {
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

    pub(super) fn healthy(&self, package: Package, dir: &Path) -> bool {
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

    pub(super) fn unmanaged_path(&self, dir: &Path) -> io::Result<Option<PathBuf>> {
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

    pub(super) fn check_owned(package: Package, dir: &Path) -> io::Result<()> {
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
    if let Some(package) = super::super::package_for(kind)
        && let Some(name) = package.file(kind)
        && let Ok(target) = canonical_path(path)
        && let Some(dir) = target.ancestors().nth(Path::new(name).components().count())
        && dir.join(RECEIPT).is_file()
    {
        return Receipt::load(package, dir).is_ok_and(|receipt| receipt.healthy(package, dir));
    }
    true
}
