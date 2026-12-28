use super::{Action, Package, PathState, Scope};
use crate::{paths::absolute_env_dir, process::CancelToken};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::{self, Read},
    os::unix::fs::{MetadataExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

fn home() -> io::Result<PathBuf> {
    absolute_env_dir("HOME").ok_or_else(|| io::Error::other("No home directory"))
}

pub(super) fn root(scope: Scope) -> io::Result<PathBuf> {
    match scope {
        Scope::System => Ok("/opt/echo-insights/tools".into()),
        Scope::User => Ok(match absolute_env_dir("XDG_DATA_HOME") {
            Some(path) => path,
            None => home()?.join(".local/share"),
        }
        .join("echo-insights/tools")),
    }
}

pub(super) fn elevate(package: Package, action: Action, cancel: &CancelToken) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut command = if rustix::process::geteuid().is_root() {
        Command::new(exe)
    } else {
        let mut pkexec = Command::new("pkexec");
        pkexec.arg(exe);
        pkexec
    };
    command.args(["--internal-tool", action.argument(), package.folder]);
    if action == Action::Install {
        command.arg("--cancel-on-eof").stdin(Stdio::piped());
    }
    let mut child = command.spawn().map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("{}: {err}", command.get_program().to_string_lossy()),
        )
    })?;
    // Closing the pipe requests cooperative cancellation. The elevated
    // process can finish a directory swap even if the UI exits.
    let mut pipe = child.stdin.take();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.is_cancelled() {
            pipe.take();
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !status.success() {
        return Err(io::Error::other(format!(
            "{}: {status}",
            command.get_program().to_string_lossy()
        )));
    }
    Ok(())
}

pub(super) fn watch_cancel(_: Package, signal: &OsStr, token: CancelToken) -> io::Result<()> {
    if signal != "--cancel-on-eof" {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    thread::spawn(move || {
        let _ = io::stdin().read_exact(&mut [0]);
        token.cancel();
    });
    Ok(())
}

impl Package {
    pub fn admin_command(self, action: Action) -> Option<String> {
        let exe = std::env::current_exe().ok()?;
        let quoted = exe.to_str()?.replace('\'', "'\\''");
        Some(format!(
            "sudo '{quoted}' --internal-tool {} {}",
            action.argument(),
            self.folder
        ))
    }
}

// Compare both identity and target: a link recreated by the user is theirs,
// even when it points to the same file as our original link.
type Links = BTreeMap<String, (u64, u64)>;

struct Terminal {
    bin: PathBuf,
    dir: PathBuf,
    record: PathBuf,
    owned: Links,
}

impl Terminal {
    fn new(package: Package, scope: Scope, root: &Path) -> io::Result<Self> {
        let bin = match scope {
            Scope::User => home()?.join(".local/bin"),
            Scope::System => "/usr/local/bin".into(),
        };
        Self::load(package, root, bin)
    }

    fn load(package: Package, root: &Path, bin: PathBuf) -> io::Result<Self> {
        let record = root.join(format!(".{}-links.json", package.folder));
        let owned = match fs::read(&record) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Links::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            bin,
            dir: root.join(package.folder),
            record,
            owned,
        })
    }

    fn owns(&self, name: &str, target: &Path) -> bool {
        let link = self.bin.join(name);
        link.symlink_metadata()
            .is_ok_and(|m| self.owned.get(name) == Some(&(m.dev(), m.ino())))
            && link.read_link().is_ok_and(|p| p == target)
    }

    fn state(&self, package: Package) -> PathState {
        let mut owned = 0;
        let mut preexisting = 0;
        let mut total = 0;
        for (kind, file) in package.files() {
            total += 1;
            let name = kind.executable_names()[0];
            if self.owns(name, &self.dir.join(file)) {
                owned += 1;
            } else if self.bin.join(name).symlink_metadata().is_ok() {
                preexisting += 1;
            }
        }
        if owned == total && total > 0 {
            PathState::On
        } else if owned > 0 {
            PathState::Partial
        } else if preexisting > 0 {
            PathState::Preexisting
        } else {
            PathState::Off
        }
    }

    fn disable(&self, package: Package) -> io::Result<()> {
        for (kind, file) in package.files() {
            let name = kind.executable_names()[0];
            if self.owns(name, &self.dir.join(file)) {
                fs::remove_file(self.bin.join(name))?;
            }
        }
        if self.record.try_exists()? {
            fs::remove_file(&self.record)?;
        }
        Ok(())
    }

    fn enable(&mut self, package: Package) -> io::Result<()> {
        let state = self.state(package);
        match state {
            PathState::On => return Ok(()),
            PathState::Preexisting => return Err(io::ErrorKind::AlreadyExists.into()),
            PathState::Off | PathState::Partial | PathState::Unavailable => {}
        }
        for (kind, file) in package.files() {
            let name = kind.executable_names()[0];
            if !self.owns(name, &self.dir.join(file))
                && self.bin.join(name).symlink_metadata().is_ok()
            {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "Terminal command already exists: {}",
                        self.bin.join(name).display()
                    ),
                ));
            }
        }
        fs::create_dir_all(&self.bin)?;
        if state == PathState::Off {
            self.owned.clear();
        }
        let mut create = || -> io::Result<()> {
            for (kind, file) in package.files() {
                let name = kind.executable_names()[0];
                let path = self.bin.join(name);
                if self.owns(name, &self.dir.join(file)) {
                    continue;
                }
                if path.symlink_metadata().is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("Terminal command already exists: {}", path.display()),
                    ));
                }
                symlink(self.dir.join(file), &path)?;
                let meta = path.symlink_metadata()?;
                self.owned.insert(name.into(), (meta.dev(), meta.ino()));
            }
            crate::cache::atomic_write_bytes(&self.record, &serde_json::to_vec(&self.owned)?)?;
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.record, fs::Permissions::from_mode(0o644))
        };
        if let Err(err) = create() {
            self.disable(package)?;
            return Err(err);
        }
        Ok(())
    }
}

pub(super) fn path_state(package: Package, scope: Scope, root: &Path) -> io::Result<PathState> {
    Ok(Terminal::new(package, scope, root)?.state(package))
}

pub(super) fn set_path(
    package: Package,
    scope: Scope,
    root: &Path,
    enable: bool,
) -> io::Result<()> {
    if !enable
        && !root
            .join(format!(".{}-links.json", package.folder))
            .try_exists()?
    {
        return Ok(());
    }
    let mut terminal = Terminal::new(package, scope, root)?;
    if enable {
        terminal.enable(package)
    } else {
        terminal.disable(package)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolKind::TraceProcessor, downloads::package_for};

    #[test]
    fn only_remove_our_links_even_after_an_executable_disappears() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let bin = root.join("bin");
        let package = package_for(TraceProcessor).unwrap();
        let mut terminal = Terminal::load(package, root, bin.clone())?;
        let other = bin.join("perfetto");
        fs::create_dir(&bin)?;
        fs::write(&other, "mine")?;
        assert_eq!(terminal.state(package), PathState::Preexisting);
        assert!(terminal.enable(package).is_err());
        terminal.disable(package)?;
        assert_eq!(fs::read(&other)?, b"mine");
        fs::remove_file(&other)?;
        terminal.enable(package)?;
        terminal.enable(package)?;
        let shell = bin.join("trace_processor_shell");
        assert_eq!(
            shell.read_link()?,
            root.join("perfetto/trace_processor_shell")
        );
        fs::remove_file(&other)?;
        symlink("/elsewhere", &other)?;
        let terminal = Terminal::load(package, root, bin)?;
        assert_eq!(terminal.state(package), PathState::Partial);
        terminal.disable(package)?;
        assert_eq!(other.read_link()?, Path::new("/elsewhere"));
        assert!(!shell.is_symlink());
        Ok(())
    }

    #[test]
    fn repairs_partial_terminal_integration_without_replacing_owned_links() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let bin = root.join("bin");
        let package = package_for(TraceProcessor).unwrap();
        let mut terminal = Terminal::load(package, root, bin.clone())?;
        fs::create_dir(&bin)?;
        terminal.enable(package)?;
        let first = bin.join("trace_processor_shell");
        let first_identity = first.symlink_metadata()?.ino();
        fs::remove_file(bin.join("perfetto"))?;
        let mut partial = Terminal::load(package, root, bin.clone())?;
        assert_eq!(partial.state(package), PathState::Partial);
        partial.enable(package)?;
        assert_eq!(partial.state(package), PathState::On);
        assert_eq!(first.symlink_metadata()?.ino(), first_identity);
        Ok(())
    }
}
