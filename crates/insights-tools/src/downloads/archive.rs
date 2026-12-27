//! Unpack only inside a fresh staging directory. Keep vendor runtimes next to
//! their executables and strip exactly one expected release directory.
use super::{Package, install::check_cancel, release::Release};
use crate::process::CancelToken;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

fn relative(path: &Path, prefix: &str) -> io::Result<PathBuf> {
    let path = path
        .strip_prefix(prefix)
        .map_err(|_| io::Error::other("Unexpected archive root"))?;
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
        || path.to_string_lossy().contains(':')
    {
        return Err(io::Error::other("Invalid archive member"));
    }
    Ok(path.to_owned())
}

fn write_file(
    path: &Path,
    mut input: impl Read,
    size: u64,
    executable: bool,
    cancel: &CancelToken,
) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let mut output = File::create_new(path)?;
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0;
    loop {
        check_cancel(cancel)?;
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        output.write_all(&buffer[..n])?;
    }
    if total != size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Archive member size mismatch",
        ));
    }
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        output.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

pub(super) fn unpack(
    package: Package,
    release: &Release,
    file: &Path,
    stage: &Path,
    cancel: &CancelToken,
) -> io::Result<()> {
    fs::create_dir(stage)?;
    if release.url.ends_with(".exe") {
        return fs::rename(file, stage.join("PresentMon.exe"));
    }
    let archive = File::open(file)?;
    if release.url.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(archive)?;
        for i in 0..zip.len() {
            check_cancel(cancel)?;
            let mut entry = zip.by_index(i)?;
            let path = relative(
                &entry.enclosed_name().ok_or(io::ErrorKind::InvalidData)?,
                &release.prefix,
            )?;
            let output = stage.join(&path);
            if entry.is_dir() {
                fs::create_dir_all(output)?;
            } else if entry.is_file() {
                // The Linux ZIPs mark even their helper programs as 0644.
                let executable = entry.unix_mode().is_some_and(|mode| mode & 0o111 != 0)
                    || package.files().any(|(_, name)| path == Path::new(name))
                    || matches!(
                        path.to_str(),
                        Some(
                            "traceconv"
                                | "tracebox"
                                | "traced"
                                | "traced_probes"
                                | "tracy-monitor"
                                | "tracy-update"
                                | "tracy-capture-daemon"
                                | "tracy-import-chrome"
                                | "tracy-merge"
                                | "tracy-import-fuchsia"
                        )
                    );
                let size = entry.size();
                write_file(&output, &mut entry, size, executable, cancel)?;
            } else {
                return Err(io::Error::other("Unexpected ZIP link"));
            }
        }
        return Ok(());
    }
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    for entry in tar.entries()? {
        check_cancel(cancel)?;
        let mut entry = entry?;
        let path = stage.join(relative(&entry.path()?, &release.prefix)?);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(path)?;
        } else if kind.is_file() {
            let executable = entry.header().mode()? & 0o111 != 0;
            let size = entry.size();
            write_file(&path, &mut entry, size, executable, cancel)?;
        } else {
            // AMD's versioned shared libraries use sibling links. No absolute
            // paths or parent traversal, even through a chain of links.
            #[cfg(unix)]
            if kind.is_symlink() {
                let target = entry.link_name()?.ok_or(io::ErrorKind::InvalidData)?;
                if target
                    .file_name()
                    .is_some_and(|name| Path::new(name) == target.as_ref())
                {
                    fs::create_dir_all(path.parent().unwrap())?;
                    std::os::unix::fs::symlink(target, path)?;
                    continue;
                }
            }
            return Err(io::Error::other("Unsupported archive link or special file"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_expected_root_and_rejects_escaping_paths() {
        assert_eq!(
            relative(Path::new("sdk/bin/tool"), "sdk").unwrap(),
            Path::new("bin/tool")
        );
        assert!(relative(Path::new("sdk/../other"), "sdk").is_err());
        assert!(relative(Path::new("sdk-other/tool"), "sdk").is_err());
        assert!(relative(Path::new("/tool"), "").is_err());
    }

    #[test]
    fn large_files_are_copied_in_full() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("large");
        let len = 64 * 1024 * 1024 + 1;
        write_file(
            &file,
            io::repeat(1).take(len),
            len,
            false,
            &CancelToken::new(),
        )?;
        assert_eq!(fs::metadata(file)?.len(), len);
        Ok(())
    }
}
