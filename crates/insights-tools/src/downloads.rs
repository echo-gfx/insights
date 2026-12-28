//! Shared, offline-first catalog for the desktop and CLI.
mod archive;
mod install;
mod release;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

use crate::process::CancelToken;
use crate::{
    ToolKind::{self, *},
    trace_processor,
};
pub use install::{Action, InstallProgress, Scope, run_worker};
pub(crate) use install::{digest, fallback_executable, lock, relocate};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathState {
    Off,
    On,
    Partial,
    Preexisting,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Instance {
    pub scope: Scope,
    pub version: String,
    pub directory: PathBuf,
    pub healthy: bool,
    pub path: PathState,
}

impl Instance {
    pub fn update_available(&self, latest: Option<&str>) -> bool {
        // Both GitHub tags (v0.15.1) and AMD's date/build numbers are numeric.
        // A previous app release may bundle an older vendor package.
        fn parts(version: &str) -> Option<Vec<u32>> {
            let mut parts = version
                .trim_start_matches('v')
                .split(['.', '-'])
                .map(|n| n.parse().ok())
                .collect::<Option<Vec<_>>>()?;
            while parts.last() == Some(&0) {
                parts.pop();
            }
            Some(parts)
        }
        let Some(new) = latest.and_then(parts) else {
            return false;
        };
        parts(&self.version).is_some_and(|old| new > old)
    }
}

#[derive(Clone, Debug)]
pub struct DownloadStatus {
    pub package: Package,
    pub instances: Vec<Instance>,
    pub command: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Package {
    pub kind: ToolKind,
    pub name: &'static str,
    pub folder: &'static str,
    pub url: &'static str,
    pub components: &'static [ToolKind],
}

const CATALOG: &[Package] = &[
    Package {
        kind: TraceProcessor,
        name: "Perfetto",
        folder: "perfetto",
        url: "https://github.com/google/perfetto/releases/latest",
        components: &[TraceProcessor, Perfetto],
    },
    Package {
        kind: Tracy,
        name: "Tracy",
        folder: "tracy",
        url: "https://github.com/wolfpld/tracy/releases/latest",
        components: &[Tracy, TracyCapture, TracyExport],
    },
    Package {
        kind: RenderDoc,
        name: "RenderDoc",
        folder: "renderdoc",
        url: "https://renderdoc.org/builds",
        components: &[RenderDoc, RenderDocCmd, RenderDocPython],
    },
    Package {
        kind: RadeonGpuProfiler,
        name: "Radeon Developer Tool Suite",
        folder: "radeon",
        url: "https://gpuopen.com/rgp/",
        components: &[RadeonGpuProfiler, RadeonDeveloperPanel],
    },
    Package {
        kind: PresentMon,
        name: "PresentMon",
        folder: "presentmon",
        url: "https://github.com/GameTechDev/PresentMon/releases/latest",
        components: &[PresentMon],
    },
    Package {
        kind: MangoHud,
        name: "MangoHud",
        folder: "mangohud",
        url: "https://github.com/flightlessmango/MangoHud/releases/latest",
        components: &[MangoHud],
    },
    Package {
        kind: NsightSystems,
        name: "Nsight Systems",
        folder: "nsight-systems",
        url: "https://developer.nvidia.com/nsight-systems/get-started",
        components: &[NsightSystems, Nsys],
    },
    Package {
        kind: NsightGraphics,
        name: "Nsight Graphics",
        folder: "nsight-graphics",
        url: "https://developer.nvidia.com/nsight-graphics",
        components: &[NsightGraphics, NsightTrace],
    },
    Package {
        kind: Pix,
        name: "PIX",
        folder: "pix",
        url: "https://devblogs.microsoft.com/pix/download/",
        components: &[Pix, PixTool],
    },
    Package {
        kind: Unreal,
        name: "Unreal Insights",
        folder: "unreal",
        url: "https://dev.epicgames.com/documentation/en-us/unreal-engine/unreal-insights-in-unreal-engine",
        components: &[Unreal],
    },
    Package {
        kind: Jfr,
        name: "JDK Flight Recorder CLI",
        folder: "jfr",
        url: "https://jdk.java.net/",
        components: &[Jfr],
    },
    Package {
        kind: JdkMissionControl,
        name: "JDK Mission Control",
        folder: "jmc",
        url: "https://jdk.java.net/jmc/",
        components: &[JdkMissionControl],
    },
];

pub fn packages() -> impl Iterator<Item = Package> {
    CATALOG.iter().copied().filter(|p| p.kind.supported())
}

pub fn package_for(kind: ToolKind) -> Option<Package> {
    packages().find(|p| p.components.contains(&kind))
}

pub fn scan() -> Vec<DownloadStatus> {
    let os = if cfg!(target_os = "linux") {
        fs::read_to_string("/etc/os-release").unwrap_or_default()
    } else {
        String::new()
    };
    packages()
        .map(|package| DownloadStatus {
            package,
            command: package.command(&os),
            instances: Scope::ALL
                .into_iter()
                .filter_map(|scope| package.instance(scope))
                .collect(),
        })
        .collect()
}

pub(crate) fn installed(kind: ToolKind) -> Option<PathBuf> {
    let package = package_for(kind)?;
    let name = package.file(kind);
    if let Some(name) = name
        && let Some(dir) = Scope::ALL
            .into_iter()
            .find_map(|scope| package.healthy_directory(scope))
    {
        return Some(dir.join(name));
    }
    let bin = dunce::simplified(&std::env::current_exe().ok()?).with_file_name("bin");
    let names = name
        .into_iter()
        .chain(kind.executable_names().iter().copied());
    [bin.join(package.folder), bin]
        .into_iter()
        .flat_map(|dir| names.clone().map(move |n| dir.join(n)))
        .find(|path| fallback_executable(kind, path))
}

impl Package {
    pub fn update_checkable(self) -> bool {
        matches!(self.kind, TraceProcessor | Tracy | PresentMon)
    }

    pub fn downloadable(self) -> bool {
        match self.kind {
            TraceProcessor => trace_processor::current_prebuilt().is_some(),
            Tracy => cfg!(any(
                all(
                    windows,
                    any(target_arch = "x86_64", target_arch = "aarch64")
                ),
                all(target_os = "linux", target_arch = "x86_64")
            )),
            RenderDoc | RadeonGpuProfiler => cfg!(all(
                any(windows, target_os = "linux"),
                target_arch = "x86_64"
            )),
            PresentMon => cfg!(all(windows, target_arch = "x86_64")),
            _ => false,
        }
    }

    fn command(self, os: &str) -> Option<&'static str> {
        if cfg!(windows) {
            return match self.kind {
                RenderDoc => Some("winget install --exact --id BaldurKarlsson.RenderDoc"),
                Pix => Some("winget install --exact --id Microsoft.PIX"),
                _ => None,
            };
        }
        let field = |key| {
            os.lines()
                .find_map(|line| line.strip_prefix(key))
                .unwrap_or("")
                .trim_matches('"')
        };
        let id = field("ID=");
        std::iter::once(id)
            .chain(field("ID_LIKE=").split_whitespace())
            .find_map(|family| {
                Some(match (family, self.kind) {
                    ("nixos", TraceProcessor) => {
                        "nix profile install nixpkgs#perfetto nixpkgs#perfetto.tools"
                    }
                    ("nixos", Tracy) => "nix profile install nixpkgs#tracy",
                    ("nixos", RenderDoc) => "nix profile install nixpkgs#renderdoc",
                    ("nixos", MangoHud) => "nix profile install nixpkgs#mangohud",
                    ("debian" | "ubuntu", RenderDoc) => "sudo apt install renderdoc",
                    ("debian" | "ubuntu", MangoHud) => "sudo apt install mangohud",
                    ("ubuntu", NsightSystems) if field("VERSION_CODENAME=") == "noble" => {
                        "sudo apt install nsight-systems"
                    }
                    ("fedora", RenderDoc) => "sudo dnf install renderdoc",
                    ("fedora", MangoHud) => "sudo dnf install mangohud",
                    ("arch", RenderDoc) => "sudo pacman -S renderdoc",
                    ("arch", MangoHud) => "sudo pacman -S mangohud",
                    ("suse" | "opensuse-tumbleweed", MangoHud) => "sudo zypper install mangohud",
                    _ => return None,
                })
            })
    }

    fn file(self, kind: ToolKind) -> Option<&'static str> {
        if !self.components.contains(&kind) {
            return None;
        }
        Some(match kind {
            TraceProcessor => trace_processor::current_prebuilt()?.file_name,
            Perfetto if cfg!(windows) => "perfetto.exe",
            Perfetto => "perfetto",
            Tracy if cfg!(target_os = "linux") => "tracy-profiler-x86_64.AppImage",
            Tracy => "tracy-profiler.exe",
            TracyCapture if cfg!(windows) => "tracy-capture.exe",
            TracyCapture => "tracy-capture",
            TracyExport if cfg!(windows) => "tracy-csvexport.exe",
            TracyExport => "tracy-csvexport",
            RenderDoc if cfg!(windows) => "qrenderdoc.exe",
            RenderDoc => "bin/qrenderdoc",
            RenderDocCmd if cfg!(windows) => "renderdoccmd.exe",
            RenderDocCmd => "bin/renderdoccmd",
            RadeonGpuProfiler if cfg!(windows) => "RadeonGPUProfiler.exe",
            RadeonGpuProfiler => "RadeonGPUProfiler",
            RadeonDeveloperPanel if cfg!(windows) => "RadeonDeveloperPanel.exe",
            RadeonDeveloperPanel => "RadeonDeveloperPanel",
            PresentMon => "PresentMon.exe",
            _ => return None,
        })
    }

    fn files(self) -> impl Iterator<Item = (ToolKind, &'static str)> {
        self.components
            .iter()
            .filter_map(move |&kind| Some((kind, self.file(kind)?)))
    }

    pub fn latest_version(self, cancel: &CancelToken) -> io::Result<String> {
        self.release(cancel).map(|r| r.version)
    }

    pub fn directory(self, scope: Scope) -> io::Result<PathBuf> {
        Ok(scope.root()?.join(self.folder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_compare_numeric_release_components() {
        let mut installed = Instance {
            scope: Scope::User,
            version: "v1.9".into(),
            directory: PathBuf::new(),
            healthy: true,
            path: PathState::Off,
        };
        assert!(installed.update_available(Some("v1.10")));
        assert!(!installed.update_available(Some("1.9.0")));
        assert!(!installed.update_available(Some("1.8")));
        assert!(!installed.update_available(None));
        installed.version = "2026-12-15-8".into();
        assert!(installed.update_available(Some("2026-12-15-10")));
        assert!(!installed.update_available(Some("2026-10-01-9")));
    }

    #[test]
    fn every_tool_has_one_suite_and_one_platform_policy() {
        for &kind in ToolKind::ALL {
            assert_eq!(
                CATALOG
                    .iter()
                    .filter(|p| p.components.contains(&kind))
                    .count(),
                1
            );
            assert_eq!(package_for(kind).is_some(), kind.supported());
        }
        for p in packages() {
            assert!(p.url.starts_with("https://"));
            if p.downloadable() {
                assert!(p.file(p.kind).is_some());
                assert!(
                    p.files()
                        .all(|(_, name)| std::path::Path::new(name).is_relative())
                );
            }
        }
        assert!(
            package_for(RenderDoc)
                .unwrap()
                .file(RenderDocPython)
                .is_none()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_offer_known_commands() {
        let hud = package_for(MangoHud).unwrap();
        assert_eq!(
            hud.command("ID=test\nID_LIKE=\"ubuntu debian\""),
            Some("sudo apt install mangohud")
        );
        assert_eq!(hud.command("ID=arch"), Some("sudo pacman -S mangohud"));
        assert_eq!(hud.command("ID=unknown"), None);
    }
}
