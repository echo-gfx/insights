//! Desktop tool downloads. URLs select the latest official package for this target.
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
    files: &'static [(ToolKind, &'static str)],
}

pub fn packages() -> impl Iterator<Item = Package> {
    let trace = tp::current_prebuilt().map(|_| Package {
        kind: ToolKind::TraceProcessor,
        version: "latest",
        url: "https://get.perfetto.dev/trace_processor",
        folder: "perfetto",
        files: &[],
    });
    trace.into_iter().chain([
        #[cfg(all(windows, target_arch = "x86_64"))]
        Package {
            kind: ToolKind::PresentMon,
            version: "latest",
            url: "https://github.com/GameTechDev/PresentMon/releases/latest",
            folder: "presentmon",
            files: &[(ToolKind::PresentMon, "PresentMon.exe")],
        },
        #[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
        Package {
            kind: ToolKind::Tracy,
            version: "latest",
            url: "https://github.com/wolfpld/tracy/releases/latest",
            folder: "tracy",
            files: &[
                (ToolKind::Tracy, "tracy-profiler.exe"),
                (ToolKind::TracyCapture, "tracy-capture.exe"),
                (ToolKind::TracyExport, "tracy-csvexport.exe"),
            ],
        },
    ])
}

pub fn bin_dir() -> io::Result<PathBuf> {
    Ok(dunce::simplified(&std::env::current_exe()?).with_file_name("bin"))
}

pub(crate) fn installed(kind: ToolKind) -> Option<PathBuf> {
    packages().find_map(|package| {
        let (_, name) = package.files().find(|file| file.0 == kind)?;
        let path = package.directory().ok()?.join(name);
        is_executable(&path).then_some(path)
    })
}

impl Package {
    fn files(self) -> impl Iterator<Item = (ToolKind, &'static str)> {
        self.files.iter().copied().chain(
            tp::current_prebuilt()
                .filter(|_| self.kind == ToolKind::TraceProcessor)
                .map(|spec| (self.kind, spec.file_name)),
        )
    }

    pub fn directory(self) -> io::Result<PathBuf> {
        Ok(bin_dir()?.join(self.folder))
    }

    pub fn is_installed(self) -> bool {
        self.directory()
            .is_ok_and(|dir| self.files().all(|(_, name)| is_executable(&dir.join(name))))
    }

    pub fn download(self) -> io::Result<PathBuf> {
        let dest = self.directory()?;
        let staging = tempfile::tempdir()?;
        let dir = staging.path();
        if self.kind == ToolKind::Tracy {
            let zip = dir.join("tracy.zip");
            let platform = if cfg!(target_arch = "aarch64") {
                "windows-arm64"
            } else {
                "windows"
            };
            fetch_latest_github_asset("wolfpld/tracy", platform, ".zip", &zip)?;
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
        } else if self.kind == ToolKind::TraceProcessor {
            let spec = tp::current_prebuilt().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "no Perfetto package for this platform",
                )
            })?;
            tp::fetch_latest_binary(spec, &dir.join(spec.file_name))?;
        } else {
            fetch_latest_github_asset(
                "GameTechDev/PresentMon",
                "PresentMon",
                "-x64.exe",
                &dir.join(self.files().next().unwrap().1),
            )?;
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
        for (_, name) in self.files() {
            use io::Read;
            let mut data = Vec::new();
            fs::File::open(source.join(name))?
                .take(64 * 1024 * 1024)
                .read_to_end(&mut data)?;
            if data.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{name}: empty download"),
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
        for (_, name) in self.files() {
            crate::cache::promote_file(&temp.path().join(name), &dest.join(name))?;
        }
        Ok(())
    }
}

fn latest_github_tag(repository: &str) -> io::Result<String> {
    let mut command = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    command
        .args([
            "-q",
            "-fsSLI",
            "--proto",
            "=https",
            "--max-redirs",
            "5",
            "-o",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
            "-w",
            "%{url_effective}",
        ])
        .arg(format!("https://github.com/{repository}/releases/latest"));
    let output = crate::process::run_with_timeout(&mut command, std::time::Duration::from_secs(60))
        .map_err(io::Error::other)?;
    String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("GitHub did not return a latest release tag"))
}

fn fetch_latest_github_asset(
    repository: &str,
    prefix: &str,
    suffix: &str,
    destination: &Path,
) -> io::Result<()> {
    let tag = latest_github_tag(repository)?;
    let asset = format!("{prefix}-{}{}", tag.trim_start_matches('v'), suffix);
    tp::fetch(
        &format!("https://github.com/{repository}/releases/download/{tag}/{asset}"),
        destination,
    )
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
            for (_, name) in package.files() {
                assert_eq!(dir.join(name).parent(), Some(dir.as_path()));
            }
        }
    }

    #[test]
    fn bad_suite_member_does_not_replace_an_existing_tool() -> io::Result<()> {
        let package = Package {
            kind: ToolKind::Tracy,
            folder: "tracy",
            version: "latest",
            url: "https://example.invalid",
            files: &[
                (ToolKind::Tracy, "viewer.exe"),
                (ToolKind::TracyCapture, "capture.exe"),
            ],
        };
        let source = tempfile::tempdir()?;
        let dest = tempfile::tempdir()?;
        fs::write(dest.path().join("viewer.exe"), "old")?;
        fs::write(source.path().join("viewer.exe"), "abc")?;
        fs::write(source.path().join("capture.exe"), "")?;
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
