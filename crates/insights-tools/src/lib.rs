//! Discovery and launching of vendor GPU analysis tools.

pub mod cache;
pub mod downloads;
pub mod paths;
pub mod process;
pub mod storage;
pub mod trace_processor;

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

pub use paths::{cache_dir, canonical_path, config_dir};

macro_rules! tools {
    ($($kind:ident => ($title:literal, $var:literal, [$($name:literal),+], $role:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum ToolKind { $($kind),+ }
        impl ToolKind {
            pub const ALL:&'static [Self]=&[$(Self::$kind),+];
            pub fn display_name(self)->&'static str{ match self{$(Self::$kind=>$title),+} }
            pub fn environment_variable(self)->&'static str{ match self{$(Self::$kind=>concat!("INSIGHTS_",$var)),+} }
            pub fn role(self)->&'static str{match self{$(Self::$kind=>$role),+}}
            fn executable_names(self)->&'static [&'static str]{
                match self{$(Self::$kind=>&[$($name,concat!($name,".exe")),+]),+}
            }
        }
    }
}
tools! {
    RenderDoc => ("RenderDoc","QRENDERDOC",["qrenderdoc"],"frame debugger"),
    RenderDocPython => ("RenderDoc Python","RENDERDOC_PYTHON",["python3","python"],"headless frame replay"),
    RenderDocCmd => ("RenderDoc CLI","RENDERDOCCMD",["renderdoccmd"],"capture"),
    RadeonGpuProfiler => ("Radeon GPU Profiler","RGP",["RadeonGPUProfiler"],"profile viewer"),
    RadeonDeveloperPanel => ("Radeon Developer Panel","RDP",["RadeonDeveloperPanel"],"capture control"),
    Tracy => ("Tracy","TRACY",["tracy-profiler","tracy","Tracy","tracy-profiler-x86_64.AppImage"],"timeline viewer"),
    TracyCapture => ("Tracy capture","TRACY_CAPTURE",["tracy-capture","TracyCapture"],"capture"),
    TracyExport => ("Tracy CSV export","TRACY_EXPORT",["tracy-csvexport","TracyCsvExport"],"offline export"),
    NsightSystems => ("Nsight Systems","NSYS_UI",["nsys-ui"],"timeline viewer"),
    Nsys => ("Nsight Systems CLI","NSYS",["nsys"],"capture and SQLite export"),
    NsightGraphics => ("Nsight Graphics","NGFX",["ngfx-ui","nv-nsight-gfx"],"frame debugger"),
    NsightTrace => ("Nsight GPU Trace CLI","NGFX_TRACE",["ngfx-trace"],"Nsight GPU Trace JSON decoder"),
    Pix => ("PIX","PIX",["WinPixGpuCapturerUI","PIX","WinPixUI"],"Windows D3D12 viewer"),
    PixTool => ("PIX CLI","PIXTOOL",["pixtool"],"Windows GPU capture export"),
    PresentMon => ("PresentMon","PRESENTMON",["PresentMon","PresentMon-2.3.1-x64","PresentMon-2.4.0-x64"],"Windows frame pacing"),
    MangoHud => ("MangoHud","MANGOHUD",["mangohud"],"Linux frame pacing"),
    Perfetto => ("Perfetto","PERFETTO",["perfetto"],"system tracing"),
    TraceProcessor => ("Perfetto Trace Processor","TRACE_PROCESSOR",["trace_processor_shell"],"Perfetto SQL trace decoder"),
    Unreal => ("Unreal Insights","UNREAL",["UnrealInsights"],"timing viewer"),
    Jfr => ("JDK Flight Recorder CLI","JFR",["jfr"],"JFR event export"),
    JdkMissionControl => ("JDK Mission Control","JMC",["jmc","JDK Mission Control"],"JFR viewer"),
}

fn preference(kind: ToolKind) -> Option<PathBuf> {
    Some(
        config_dir()?
            .join("tools")
            .join(kind.environment_variable()),
    )
}

pub fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    }
}

/// Overrides live in the user's settings directory, never in a trace.
pub fn set_path(kind: ToolKind, path: Option<&Path>) -> io::Result<()> {
    let pref =
        preference(kind).ok_or_else(|| io::Error::other("no user configuration directory"))?;
    if let Some(exe) = path {
        if !exe.is_absolute() || !is_executable(exe) {
            return Err(io::Error::other(
                "choose an executable with an absolute path",
            ));
        }
        std::fs::create_dir_all(pref.parent().unwrap())?;
        crate::cache::atomic_write_bytes(
            &pref,
            exe.to_str()
                .ok_or_else(|| io::Error::other("path must be UTF-8"))?
                .as_bytes(),
        )
    } else if pref.exists() {
        std::fs::remove_file(pref)
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolInstallation {
    pub kind: ToolKind,
    pub executable: PathBuf,
}

pub fn saved_path(kind: ToolKind) -> Option<PathBuf> {
    std::fs::read_to_string(preference(kind)?)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

pub fn discover(kind: ToolKind) -> Option<ToolInstallation> {
    let installation = |executable| ToolInstallation { kind, executable };
    if let Some(path) = kind.environment_path().or_else(|| saved_path(kind)) {
        return (path.is_absolute() && is_executable(&path)).then(|| installation(path));
    }
    // Generic system Python rarely ships the `renderdoc` module; require an
    // explicit override here while `insights-rdc` probes PATH on demand.
    if kind == ToolKind::RenderDocPython {
        return None;
    }
    if let Some(path) = downloads::installed(kind) {
        return Some(installation(path));
    }
    // Keep the CLI's per-user Trace Processor cache as a fallback.
    if kind == ToolKind::TraceProcessor
        && let Some(managed) = trace_processor::discover_managed_binary()
    {
        return Some(installation(managed));
    }
    let mut directories: Vec<_> = env::var_os("PATH")
        .as_deref()
        .into_iter()
        .flat_map(env::split_paths)
        .filter(|p| p.is_absolute())
        .collect();
    // A desktop launcher may inherit the JDK location without its bin on PATH.
    if kind == ToolKind::Jfr
        && let Some(home) = paths::non_empty_env("JAVA_HOME").filter(|p| p.is_absolute())
    {
        directories.push(home.join("bin"));
    }
    if cfg!(windows)
        && let Some(p) = env::var_os("ProgramFiles")
    {
        let root = PathBuf::from(p);
        for name in [
            "RenderDoc",
            "Microsoft PIX",
            "AMD/RadeonDeveloperToolSuite",
            "NVIDIA Corporation/Nsight Systems",
            "NVIDIA Corporation/Nsight Graphics",
            "PresentMon",
            "Epic Games",
        ] {
            let base = root.join(name);
            directories.push(base.clone());
            if let Ok(items) = std::fs::read_dir(base) {
                let mut versions: Vec<_> = items
                    .flatten()
                    .map(|v| v.path())
                    .filter(|p| p.is_dir())
                    .collect();
                versions.sort();
                for v in versions.into_iter().rev() {
                    directories.push(v.join("Host-Windows-x64"));
                    directories.push(v.join("host/windows-desktop-nomad-x64"));
                    directories.push(v.join("target-windows-x64"));
                    directories.push(v.join("Engine/Binaries/Win64"));
                    directories.push(v);
                }
            }
        }
    } else {
        directories.extend(
            [
                "/usr/bin",
                "/usr/local/bin",
                "/opt/renderdoc",
                "/opt/renderdoc/bin",
                "/opt/rocm/bin",
                "/usr/local/cuda/bin",
            ]
            .map(PathBuf::from),
        );
        if let Ok(items) = std::fs::read_dir("/opt/nvidia") {
            let mut entries: Vec<_> = items
                .flatten()
                .map(|v| v.path())
                .filter(|p| p.is_dir())
                .collect();
            entries.sort();
            for dir in entries.into_iter().rev() {
                directories.push(dir.join("bin"));
                if let Ok(subs) = std::fs::read_dir(&dir) {
                    let mut versions: Vec<_> = subs
                        .flatten()
                        .map(|v| v.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    versions.sort();
                    for v in versions.into_iter().rev() {
                        directories.push(v.join("bin"));
                    }
                }
            }
        }
    }
    directories.into_iter().find_map(|dir| {
        kind.executable_names()
            .iter()
            .map(|v| dir.join(v))
            .find(|p| downloads::fallback_executable(kind, p))
            .map(installation)
    })
}

/// Resolve a trusted `PixStorage.dll` path for PIX Timing Capture SQLite expansion.
///
/// Sources checked in order (capture directories and manifests are NEVER consulted):
/// 1. Explicit `INSIGHTS_PIX_STORAGE` environment variable (returns an error if invalid).
/// 2. Saved user tool setting (`config_dir()/tools/INSIGHTS_PIX_STORAGE`).
/// 3. Sibling `PixStorage.dll` next to an installed PIX UI or `pixtool` executable.
/// 4. Official `Program Files\Microsoft PIX\<latest>\PixStorage.dll` on Windows.
pub fn resolve_pix_storage() -> io::Result<Option<PathBuf>> {
    if let Some(raw) = env::var_os("INSIGHTS_PIX_STORAGE").filter(|v| !v.is_empty()) {
        let path = PathBuf::from(raw);
        if path.is_absolute() && path.is_file() {
            return Ok(Some(path));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "set INSIGHTS_PIX_STORAGE to the absolute path of the trusted Microsoft PixStorage.dll",
        ));
    }
    if let Some(pref_file) = config_dir().map(|d| d.join("tools").join("INSIGHTS_PIX_STORAGE"))
        && let Ok(text) = std::fs::read_to_string(pref_file)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_absolute() && path.is_file() {
                return Ok(Some(path));
            }
        }
    }
    for kind in [ToolKind::Pix, ToolKind::PixTool] {
        if let Some(inst) = discover(kind)
            && let Some(dir) = inst.executable.parent()
        {
            let dll = dir.join("PixStorage.dll");
            if dll.is_absolute() && dll.is_file() {
                return Ok(Some(dll));
            }
        }
    }
    if cfg!(windows)
        && let Some(pf) = env::var_os("ProgramFiles")
    {
        let base = PathBuf::from(pf).join("Microsoft PIX");
        if let Ok(items) = std::fs::read_dir(&base) {
            let mut versions: Vec<_> = items
                .flatten()
                .map(|v| v.path())
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            for v in versions.into_iter().rev() {
                let dll = v.join("PixStorage.dll");
                if dll.is_absolute() && dll.is_file() {
                    return Ok(Some(dll));
                }
            }
        }
        let direct = base.join("PixStorage.dll");
        if direct.is_absolute() && direct.is_file() {
            return Ok(Some(direct));
        }
    }
    Ok(None)
}
pub fn discover_all() -> Vec<ToolInstallation> {
    ToolKind::ALL.iter().copied().filter_map(discover).collect()
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Role {
    Viewer,
    Collector,
    Exporter,
}

impl ToolKind {
    pub fn environment_path(self) -> Option<PathBuf> {
        paths::non_empty_env(self.environment_variable())
    }

    pub fn group(self) -> Role {
        match self {
            Self::TracyExport
            | Self::RenderDocPython
            | Self::PixTool
            | Self::TraceProcessor
            | Self::NsightTrace
            | Self::Jfr => Role::Exporter,
            Self::RenderDocCmd
            | Self::RadeonDeveloperPanel
            | Self::TracyCapture
            | Self::Nsys
            | Self::PresentMon
            | Self::MangoHud
            | Self::Perfetto => Role::Collector,
            _ => Role::Viewer,
        }
    }
    pub fn supported(self) -> bool {
        match self {
            Self::Pix | Self::PixTool | Self::PresentMon => cfg!(windows),
            Self::MangoHud => cfg!(target_os = "linux"),
            _ => true,
        }
    }
    /// Check the real file type. A timing export and its native recording
    /// can have the same producer but completely different consumers.
    pub fn viewer(path: &Path) -> Option<Self> {
        Some(
            match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "rdc" => Self::RenderDoc,
                "tracy" => Self::Tracy,
                "rgp" => Self::RadeonGpuProfiler,
                "wpix" | "pix3" => Self::Pix,
                "ngfx-capture" | "ngfx-gputrace" | "ngfx-bincap" => Self::NsightGraphics,
                "nsys-rep" => Self::NsightSystems,
                "utrace" => Self::Unreal,
                "jfr" => Self::JdkMissionControl,
                _ => return None,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolAction {
    Locate(u32),
    Open(ToolKind),
    InEcho,
    MissingFile,
    MissingTool(ToolKind),
    Unsupported(ToolKind),
    Attachment,
}

impl ToolAction {
    pub fn for_path(path: &Path, tools: &[ToolInstallation], event: Option<u32>) -> Self {
        if !path.is_file() {
            return Self::MissingFile;
        }
        let Some(kind) = ToolKind::viewer(path) else {
            return match path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str()
            {
                "csv" | "etl" | "json" | "gz" | "sqlite" | "sqlite3" | "pftrace"
                | "perfetto-trace" | "pb" => Self::InEcho,
                _ => Self::Attachment,
            };
        };
        if !kind.supported() {
            return Self::Unsupported(kind);
        }
        if !tools.iter().any(|t| t.kind == kind) {
            return Self::MissingTool(kind);
        }
        if kind == ToolKind::RenderDoc
            && let Some(eid) = event.filter(|v| *v > 0)
        {
            return Self::Locate(eid);
        }
        Self::Open(kind)
    }
}

/// Only the bundled script can run. Neither a capture nor its manifest supplies executable code.
pub struct Launch {
    child: Option<Child>,
    receipt: Option<(tempfile::TempDir, u32)>,
}

impl Launch {
    /// RenderDoc can prompt for initial settings or a replay device. A timeout
    /// means the location is unknown. It must not terminate the viewer.
    pub fn confirmation(&mut self) -> io::Result<Option<u32>> {
        let Some((dir, event)) = self.receipt.as_ref() else {
            return Ok(None);
        };
        let event = *event;
        let receipt_path = dir.path().join("result");
        let start = std::time::Instant::now();
        loop {
            match std::fs::read_to_string(&receipt_path) {
                Ok(text) => {
                    self.receipt = None;
                    if text == format!("selected {event}") {
                        return Ok(Some(event));
                    }
                    return Err(io::Error::other(text));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            if self.child.as_mut().unwrap().try_wait()?.is_some() {
                self.receipt = None;
                return Err(io::Error::other(
                    "Viewer exited before confirming the event",
                ));
            }
            if start.elapsed() >= std::time::Duration::from_secs(30) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Event selection not confirmed",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
    }
}

impl Drop for Launch {
    fn drop(&mut self) {
        let receipt = self.receipt.take();
        if let Some(mut child) = self.child.take() {
            // Reap the viewer without blocking the UI, keeping any unconfirmed
            // locate script directory alive until the viewer exits.
            std::thread::spawn(move || {
                let _keep_receipt_alive = receipt;
                let _ = child.wait();
            });
        }
    }
}

pub fn launch(
    installation: &ToolInstallation,
    capture_path: &Path,
    event: Option<u32>,
) -> io::Result<Launch> {
    let path = canonical_path(capture_path)?;
    let kind = installation.kind;
    if !path.is_file() || ToolKind::viewer(&path) != Some(kind) || !kind.supported() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "File does not match this viewer",
        ));
    }
    let mut command = Command::new(&installation.executable);
    let receipt = if let Some(id) = event {
        if kind != ToolKind::RenderDoc || id == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Event navigation unavailable",
            ));
        }
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("locate.py");
        std::fs::write(&script, include_str!("../assets/locate.py"))?;
        command
            .arg("--ui-python")
            .arg(script)
            .env("ECHO_RDC_FILE", &path)
            .env("ECHO_RDC_EVENT", id.to_string())
            .env("ECHO_RDC_DIR", dir.path());
        Some((dir, id))
    } else {
        None
    };
    let child = command.arg(path).spawn()?;
    Ok(Launch {
        child: Some(child),
        receipt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_native_recordings_only() {
        use ToolKind::*;
        let dir = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("a.RDC", RenderDoc),
            ("a.rgp", RadeonGpuProfiler),
            ("a.tracy", Tracy),
            ("a.nsys-rep", NsightSystems),
            ("a.ngfx-gputrace", NsightGraphics),
            ("a.ngfx-bincap", NsightGraphics),
            ("a.wpIX", Pix),
            ("a.utrace", Unreal),
            ("a.jfr", JdkMissionControl),
        ] {
            let path = dir.path().join(name);
            assert_eq!(ToolKind::viewer(&path), Some(expected));
            assert_eq!(
                ToolAction::for_path(&path, &[], None),
                ToolAction::MissingFile
            );
            std::fs::write(&path, []).unwrap();
            let tools = [ToolInstallation {
                kind: expected,
                executable: path.clone(),
            }];
            assert_eq!(
                ToolAction::for_path(&path, &tools, Some(7)),
                if !expected.supported() {
                    ToolAction::Unsupported(expected)
                } else if expected == RenderDoc {
                    ToolAction::Locate(7)
                } else {
                    ToolAction::Open(expected)
                }
            );
        }
        for name in ["a.sqlite", "a.csv", "a.pftrace", "a.pftrace.gz", "a.rdc.gz"] {
            assert_eq!(ToolKind::viewer(Path::new(name)), None);
        }
        assert_ne!(Perfetto.group(), Role::Viewer);
        assert_eq!(Jfr.group(), Role::Exporter);
        assert_eq!(JdkMissionControl.group(), Role::Viewer);
    }

    #[test]
    fn tool_names_are_stable() {
        assert_eq!(ToolKind::RenderDoc.display_name(), "RenderDoc");
        assert!(
            ToolKind::RadeonGpuProfiler
                .executable_names()
                .contains(&"RadeonGPUProfiler")
        );
    }

    #[cfg(unix)]
    #[test]
    fn xdg_paths_ignore_empty_and_relative_values() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap();

        let prev_cfg = std::env::var_os("XDG_CONFIG_HOME");
        let prev_cache = std::env::var_os("XDG_CACHE_HOME");
        let prev_home = std::env::var_os("HOME");

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // SAFETY: serialized via ENV_LOCK in this unit test.
        unsafe {
            std::env::set_var("HOME", home);
            std::env::set_var("XDG_CONFIG_HOME", "");
            std::env::set_var("XDG_CACHE_HOME", "relative/cache");
        }
        assert_eq!(
            config_dir(),
            Some(home.join(".config").join("echo-insights"))
        );
        assert_eq!(cache_dir(), Some(home.join(".cache").join("echo-insights")));

        unsafe {
            match prev_cfg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
            match prev_cache {
                Some(v) => std::env::set_var("XDG_CACHE_HOME", v),
                None => std::env::remove_var("XDG_CACHE_HOME"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}
