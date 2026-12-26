//! Pinned desktop tool downloads. Only files from the built-in catalog can be installed.
use crate::{ToolKind, is_executable, trace_processor as tp};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub mod windows;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathState {
    Off,
    On,
    Preexisting,
    Unavailable,
}

#[derive(Clone, Copy, Debug)]
pub struct DownloadStatus {
    pub package: Package,
    pub installed: bool,
    pub path: PathState,
}

pub fn scan() -> Vec<DownloadStatus> {
    packages()
        .map(|package| DownloadStatus {
            package,
            installed: package.is_installed(),
            #[cfg(windows)]
            path: package.path_state().unwrap_or(PathState::Unavailable),
            #[cfg(not(windows))]
            path: PathState::Unavailable,
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub struct Package {
    pub kind: ToolKind,
    pub version: &'static str,
    pub url: &'static str,
    pub folder: &'static str,
    files: &'static [(ToolKind, &'static str, &'static str)],
}

pub fn packages() -> impl Iterator<Item = Package> {
    let trace = tp::current_prebuilt().map(|spec| Package {
        kind: ToolKind::TraceProcessor,
        version: spec.version,
        url: spec.url,
        folder: "perfetto",
        files: &[],
    });
    trace.into_iter().chain([
        #[cfg(all(windows, target_arch = "x86_64"))]
        Package {
            kind: ToolKind::PresentMon,
            version: "v2.6.1",
            url: "https://github.com/GameTechDev/PresentMon/releases/download/v2.6.1/PresentMon-2.6.1-x64.exe",
            folder: "presentmon",
            files: &[(ToolKind::PresentMon, "PresentMon.exe", "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a")],
        },
        #[cfg(all(windows, target_arch = "x86_64"))]
        Package {
            kind: ToolKind::Tracy,
            version: "v0.15.1",
            url: "https://github.com/wolfpld/tracy/releases/download/v0.15.1/windows-0.15.1.zip",
            folder: "tracy",
            files: &[
                (ToolKind::Tracy, "tracy-profiler.exe", "6d385df12b11c2e6ee28033aa2b9a1eae6b631d3afffc7a12f86988cde47962f"),
                (ToolKind::TracyCapture, "tracy-capture.exe", "55e149623f497911cc5f9d3f6c7ec4d03fbd4be87cd2d9a600aa7f3bf3866d6c"),
                (ToolKind::TracyExport, "tracy-csvexport.exe", "1c24b96bfab585c9aedb7311075a6922e3cb06f7604f5a379cfa8537eadbb6b8"),
            ],
        },
    ])
}

pub fn bin_dir() -> io::Result<PathBuf> {
    Ok(dunce::simplified(&std::env::current_exe()?).with_file_name("bin"))
}

pub(crate) fn installed(kind: ToolKind) -> Option<PathBuf> {
    packages().find_map(|package| {
        let (_, name, _) = package.files().find(|file| file.0 == kind)?;
        let path = package.directory().ok()?.join(name);
        is_executable(&path).then_some(path)
    })
}

impl Package {
    fn files(self) -> impl Iterator<Item = (ToolKind, &'static str, &'static str)> {
        self.files.iter().copied().chain(
            tp::current_prebuilt()
                .filter(|_| self.kind == ToolKind::TraceProcessor)
                .map(|spec| (self.kind, spec.file_name, spec.sha256)),
        )
    }

    pub fn directory(self) -> io::Result<PathBuf> {
        Ok(bin_dir()?.join(self.folder))
    }

    pub fn is_installed(self) -> bool {
        self.directory().is_ok_and(|dir| {
            self.files()
                .all(|(_, name, _)| is_executable(&dir.join(name)))
        })
    }

    pub fn download(self) -> io::Result<PathBuf> {
        let dest = self.directory()?;
        let staging = tempfile::tempdir()?;
        let dir = staging.path();
        if self.kind == ToolKind::Tracy {
            let zip = dir.join("tracy.zip");
            tp::fetch(self.url, &zip)?;
            if tp::sha256_file_hex(&zip)?
                != "1fd17683dc6b3abe9fab5c61fb9a65d1b752ba642eab4c47fa4096bac9ef6443"
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Tracy ZIP SHA-256 mismatch",
                ));
            }
            let mut tar = std::process::Command::new("tar.exe");
            tar.current_dir(dir)
                .args(["-xf", "tracy.zip"])
                .args(self.files().map(|file| file.1));
            let result =
                crate::process::run_with_timeout(&mut tar, std::time::Duration::from_secs(60))
                    .map_err(io::Error::other)?;
            if !result.status.success() {
                return Err(io::Error::other(result.stderr_lossy()));
            }
        } else {
            tp::fetch(self.url, &dir.join(self.files().next().unwrap().1))?;
        }
        match self.install(dir, &dest) {
            #[cfg(windows)]
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                self.elevate("install", dir)?
            }
            result => result?,
        }
        Ok(dest)
    }

    fn install(self, source: &Path, dest: &Path) -> io::Result<()> {
        fs::create_dir_all(dest)?;
        let temp = tempfile::tempdir_in(dest)?;
        // Validate all files before replacing any of the installed suite.
        for (_, name, hash) in self.files() {
            use io::Read;
            use sha2::{Digest, Sha256};
            let mut data = Vec::new();
            fs::File::open(source.join(name))?
                .take(64 * 1024 * 1024)
                .read_to_end(&mut data)?;
            if format!("{:x}", Sha256::digest(&data)) != hash {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{name}: SHA-256 mismatch"),
                ));
            }
            let staged = temp.path().join(name);
            fs::write(&staged, data)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
            }
        }
        for (_, name, _) in self.files() {
            crate::cache::promote_file(&temp.path().join(name), &dest.join(name))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_stay_beside_the_running_application() {
        let bin = dunce::simplified(&std::env::current_exe().unwrap()).with_file_name("bin");
        for package in packages() {
            let dir = package.directory().unwrap();
            assert_eq!(dir.parent(), Some(bin.as_path()));
            assert!(package.url.starts_with("https://"));
            assert!(package.files().any(|f| f.0 == package.kind));
            for (_, name, hash) in package.files() {
                assert_eq!(dir.join(name).parent(), Some(dir.as_path()));
                assert_eq!(hash.len(), 64);
            }
        }
    }

    #[test]
    fn bad_suite_member_does_not_replace_an_existing_tool() -> io::Result<()> {
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let package = Package {
            kind: ToolKind::Tracy,
            folder: "tracy",
            version: "test",
            url: "",
            files: &[
                (ToolKind::Tracy, "viewer.exe", ABC),
                (ToolKind::TracyCapture, "capture.exe", ABC),
            ],
        };
        let source = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        fs::write(dest.path().join("viewer.exe"), "old")?;
        fs::write(source.path().join("viewer.exe"), "abc")?;
        fs::write(source.path().join("capture.exe"), "invalid")?;
        assert_eq!(
            package
                .install(source.path(), dest.path())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(dest.path().join("viewer.exe"))?, b"old");
        fs::write(source.path().join("capture.exe"), "abc")?;
        package.install(source.path(), dest.path())?;
        assert!(is_executable(&dest.path().join("capture.exe")));
        assert_eq!(fs::read(dest.path().join("viewer.exe"))?, b"abc");
        Ok(())
    }
}
