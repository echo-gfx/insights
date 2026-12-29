use super::*;
use crate::{
    ToolKind::Tracy,
    downloads::{package_for, release::Release},
};
use std::fs;

fn release() -> Release {
    Release {
        version: "v1".into(),
        url: "https://example.invalid/test.zip".into(),
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        prefix: String::new(),
    }
}

#[test]
fn progress_follows_staged_bytes_verification_and_cleanup() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = package_for(Tracy).unwrap();
    let progress = || stage::progress_in(package, root.path());
    let stage = stage::staging_dir(package, root.path(), 200)?;
    let file = File::create(stage.path().join("download"))?;
    file.set_len(125)?;
    assert_eq!(progress(), Some(InstallProgress::Downloading(62)));
    file.set_len(200)?;
    assert_eq!(progress(), Some(InstallProgress::Verifying));
    fs::create_dir(stage.path().join("content"))?;
    assert_eq!(progress(), Some(InstallProgress::Installing));
    drop(file);
    drop(stage);
    assert_eq!(progress(), None);
    Ok(())
}

#[test]
fn cleanup_only_removes_receipted_staging_directories() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = package_for(Tracy).unwrap();
    let managed = stage::staging_dir(package, root.path(), 100)?;
    let managed_path = managed.path().to_owned();
    std::mem::forget(managed);
    let user = root
        .path()
        .join(".insights-staging/.tracy-install-local-notes.100");
    fs::create_dir(&user)?;
    fs::write(user.join("notes.txt"), "Keep this file")?;
    cleanup_staging(root.path(), package)?;
    assert!(!managed_path.exists());
    assert_eq!(fs::read(user.join("notes.txt"))?, b"Keep this file");
    assert!(user.exists());
    Ok(())
}

#[test]
fn verification_requires_exact_length_hash_and_no_cancellation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let file = temp.path().join("archive");
    let cancel = CancelToken::new();
    for bad in [b"".as_slice(), b"ab", b"bad", b"abcd", b"<html>404</html>"] {
        fs::write(&file, bad)?;
        assert_eq!(
            release().verify(&file, &cancel).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    fs::write(&file, "abc")?;
    release().verify(&file, &cancel)?;
    cancel.cancel();
    assert_eq!(
        release().verify(&file, &cancel).unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    Ok(())
}

fn stage_suite(package: Package, dest: &Path, version: &str) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    fs::create_dir(dest.join("managed"))?;
    for (_, name) in package.files() {
        let path = dest.join(name);
        fs::write(&path, version)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
    }
    fs::write(dest.join("runtime"), "library")?;
    let mut info = release();
    info.version = version.into();
    Receipt::write(package, dest, info.version, &CancelToken::new())
}

#[test]
fn user_and_system_updates_repairs_and_removals_are_independent() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let [user, system] = Scope::ALL.map(|scope| temp.path().join(format!("{scope:?}")));
    let install = |root: &Path, version: &str| -> io::Result<()> {
        let stage = root.join("stage");
        stage_suite(package, &stage, version)?;
        replace(
            package,
            &stage,
            &root.join(package.folder),
            &root.join(".tracy.previous"),
        )
    };
    let personal = user.join(package.folder);
    let shared = system.join(package.folder);
    install(&system, "v1")?;
    install(&user, "v1")?;
    install(&user, "v2")?;
    fs::remove_file(personal.join("runtime"))?;
    assert!(!Receipt::load(package, &personal)?.healthy(package, &personal));
    install(&user, "v2")?;
    assert!(Receipt::load(package, &personal)?.healthy(package, &personal));
    assert_eq!(Receipt::load(package, &personal)?.version, "v2");
    assert!(
        uninstall(package, &system, || Err(
            io::ErrorKind::PermissionDenied.into()
        ))
        .is_err()
    );
    assert_eq!(Receipt::load(package, &shared)?.version, "v1");
    uninstall(package, &user, || Ok(()))?;
    assert!(!personal.exists());
    assert!(Receipt::load(package, &shared)?.healthy(package, &shared));
    uninstall(package, &system, || Ok(()))?;
    assert!(!shared.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn receipts_preserve_and_validate_archive_symlinks() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let dir = temp.path().join(package.folder);
    stage_suite(package, &dir, "v1")?;
    fs::remove_file(dir.join(RECEIPT))?;
    std::os::unix::fs::symlink("runtime", dir.join("runtime-link"))?;
    Receipt::write(package, &dir, release().version, &CancelToken::new())?;
    let receipt = Receipt::load(package, &dir)?;
    assert!(receipt.healthy(package, &dir));
    let executable = receipt
        .files
        .get(Path::new(package.file(Tracy).unwrap()))
        .unwrap();
    assert!(executable.executable);
    assert_eq!(
        executable.size,
        fs::metadata(dir.join(package.file(Tracy).unwrap()))?.len()
    );
    assert_eq!(
        receipt.links.get(Path::new("runtime-link")),
        Some(&PathBuf::from("runtime"))
    );
    fs::remove_file(dir.join("runtime-link"))?;
    std::os::unix::fs::symlink("other-runtime", dir.join("runtime-link"))?;
    assert!(!receipt.healthy(package, &dir));
    Ok(())
}

#[test]
fn recovery_discards_an_unhealthy_destination_without_user_content() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dest = root.join(package.folder);
    let backup = root.join(format!(".{}.previous", package.folder));
    stage_suite(package, &dest, "broken")?;
    stage_suite(package, &backup, "v1")?;
    fs::remove_file(dest.join("runtime"))?;
    recover(package, &dest, &backup)?;
    assert_eq!(Receipt::load(package, &dest)?.version, "v1");
    assert!(!root.read_dir()?.flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with(".tracy-recovery-")
    }));
    Ok(())
}

#[test]
fn recovery_preserves_unmanaged_content_from_an_unhealthy_destination() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dest = root.join(package.folder);
    let backup = root.join(format!(".{}.previous", package.folder));
    stage_suite(package, &dest, "broken")?;
    stage_suite(package, &backup, "v1")?;
    fs::remove_file(dest.join("runtime"))?;
    fs::write(dest.join("user-notes.txt"), "keep me")?;

    recover(package, &dest, &backup)?;

    assert_eq!(Receipt::load(package, &dest)?.version, "v1");
    let recovery = root
        .read_dir()?
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".tracy-recovery-")
        })
        .ok_or_else(|| io::Error::other("Missing preserved recovery directory"))?;
    assert_eq!(
        fs::read(recovery.path().join(package.folder).join("user-notes.txt"))?,
        b"keep me"
    );
    Ok(())
}

#[test]
fn incomplete_suite_and_failed_swap_preserve_the_previous_installation() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let dest = root.join("tracy");
    let stage = root.join("stage");
    let backup = root.join(".tracy.previous");
    let cancel = CancelToken::new();
    fs::create_dir(&dest)?;
    assert!(Receipt::check_owned(package, &dest).is_err());
    stage_suite(package, &dest, "old")?;
    fs::create_dir(&stage)?;
    let first = package.file(Tracy).unwrap();
    fs::copy(dest.join(first), stage.join(first))?;
    assert!(Receipt::write(package, &stage, release().version, &cancel).is_err());
    assert!(!stage.join(RECEIPT).exists());

    // Fail the second rename after the original directory was moved.
    assert!(replace(package, &root.join("gone"), &dest, &backup).is_err());
    assert!(!backup.exists());
    fs::rename(&dest, &backup)?;
    recover(package, &dest, &backup)?;
    assert!(Receipt::load(package, &dest)?.healthy(package, &dest));
    for (_, name) in package.files() {
        assert_eq!(fs::read(dest.join(name))?, b"old");
    }
    fs::write(dest.join("runtime"), "changed")?;
    assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
    fs::write(dest.join("runtime"), "library")?;
    assert!(Receipt::load(package, &dest)?.healthy(package, &dest));
    fs::remove_file(dest.join("runtime"))?;
    assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
    assert!(!fallback_executable(Tracy, &dest.join(first)));
    #[cfg(unix)]
    {
        let link = root.join("tracy-profiler");
        std::os::unix::fs::symlink(dest.join(first), &link)?;
        assert!(!fallback_executable(Tracy, &link));
    }
    fs::write(dest.join("runtime"), "library")?;
    assert!(fallback_executable(Tracy, &dest.join(first)));
    fs::write(dest.join(first), "truncated")?;
    assert!(!Receipt::load(package, &dest)?.healthy(package, &dest));
    fs::create_dir(dest.join("user-empty"))?;
    assert!(Receipt::check_owned(package, &dest).is_err());
    fs::write(dest.join("mine"), "custom")?;
    assert!(Receipt::check_owned(package, &dest).is_err());
    Ok(())
}

#[test]
fn lock_serializes_mutations_of_one_suite_only() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let guard = lock(temp.path(), "tracy")?;
    assert!(lock(temp.path(), "tracy").is_err());
    lock(temp.path(), "perfetto")?;
    drop(guard);
    lock(temp.path(), "tracy")?;
    Ok(())
}

#[test]
fn worker_rejects_external_sources_paths_and_unknown_actions() {
    for args in [
        vec!["install", "tracy", "some-directory"],
        vec!["install", "../tracy"],
        vec!["install", "jfr"],
        vec!["unknown", "perfetto"],
    ] {
        assert_eq!(
            run_worker(args.into_iter().map(OsString::from))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}

#[test]
fn relocation_only_publishes_verified_packages_after_a_successful_save() -> io::Result<()> {
    let package = package_for(Tracy).unwrap();
    let temp = tempfile::tempdir()?;
    let from = temp.path().join("current");
    let to = temp.path().join("chosen");
    let src = from.join(package.folder);
    let dst = to.join(package.folder);
    stage_suite(package, &src, "v1")?;
    fs::create_dir_all(&dst)?;
    fs::write(dst.join("private"), b"mine")?;
    let migrate = || relocate::move_packages(&from, &to, vec![package], || Ok(()));
    assert!(migrate().is_err());
    assert_eq!(fs::read(dst.join("private"))?, b"mine");
    fs::remove_file(dst.join("private"))?;
    fs::remove_dir(&dst)?;
    fs::write(src.join("private"), b"keep")?;
    assert!(migrate().is_err());
    assert_eq!(fs::read(src.join("private"))?, b"keep");
    fs::remove_file(src.join("private"))?;
    fs::write(src.join("runtime"), b"edited!")?;
    assert!(migrate().is_err());
    assert!(!dst.exists());
    fs::write(src.join("runtime"), b"library")?;
    let error = relocate::move_packages(&from, &to, vec![package], || {
        Err(io::ErrorKind::PermissionDenied.into())
    });
    assert_eq!(error.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(!dst.exists());
    assert!(Receipt::load(package, &src)?.healthy(package, &src));
    fs::write(from.join("unrelated"), b"keep")?;
    assert_eq!(migrate()?, crate::storage::Change::Applied);
    assert!(Receipt::load(package, &dst)?.healthy(package, &dst));
    assert!(!src.exists());
    assert_eq!(fs::read(from.join("unrelated"))?, b"keep");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn user_tool_location_tracks_owned_links_and_restore_default() -> io::Result<()> {
    // Use the real path discovery code without changing HOME for parallel tests.
    const CHILD: &str = "INSIGHTS_TEST_STORAGE_HOME";
    let Some(home) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let home = tempfile::tempdir()?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "downloads::install::tests::user_tool_location_tracks_owned_links_and_restore_default",
                "--nocapture",
            ])
            .env(CHILD, home.path())
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .env("XDG_DATA_HOME", home.path().join(".local/share"))
            .env("XDG_CACHE_HOME", home.path().join(".cache"))
            .env_remove("INSIGHTS_TRACY")
            .output()?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        return Ok(());
    };
    use crate::storage::{Change, Existing, Location::UserTools};
    let package = package_for(Tracy).unwrap();
    let system = Scope::System.root()?;
    let from = Scope::User.root()?;
    let to = home.join("custom");
    let original = from.join(package.folder);
    stage_suite(package, &original, "v1")?;
    fs::remove_file(original.join(RECEIPT))?;
    std::os::unix::fs::symlink("runtime", original.join("runtime-link"))?;
    Receipt::write(package, &original, "v1".into(), &CancelToken::new())?;
    platform::set_path(package, Scope::User, &from, true)?;
    let link = home.join(".local/bin/tracy-profiler");
    let target = |root: &Path| root.join(package.folder).join(package.file(Tracy).unwrap());
    assert_eq!(fs::read_link(&link)?, target(&from));
    crate::set_path(Tracy, Some(&target(&from)))?;
    let external = home.join("external-export");
    fs::copy(target(&from), &external)?;
    crate::set_path(ToolKind::TracyExport, Some(&external))?;
    let change = |mode| UserTools.change(Some(&from), Some(&to), mode);
    assert_eq!(change(Existing::Ask)?, Change::NeedsChoice);
    assert_eq!(fs::read_link(&link)?, target(&from));
    assert!(
        relocate::move_packages(&from, &to, vec![package], || Err(
            io::ErrorKind::PermissionDenied.into()
        ))
        .is_err()
    );
    assert_eq!(fs::read_link(&link)?, target(&from));
    assert_eq!(crate::saved_path(Tracy), Some(target(&from)));
    assert_eq!(change(Existing::Move)?, Change::Applied);
    assert_eq!(fs::read_link(&link)?, target(&to));
    assert_eq!(crate::saved_path(Tracy), Some(target(&to)));
    assert_eq!(crate::saved_path(ToolKind::TracyExport), Some(external));
    assert_eq!(crate::discover(Tracy).unwrap().executable, target(&to));
    assert_eq!(Scope::System.root()?, system);
    assert_eq!(
        UserTools.change(Some(&to), None, Existing::Move)?,
        Change::Applied
    );
    assert_eq!(UserTools.custom(), None);
    assert_eq!(crate::saved_path(Tracy), Some(target(&from)));
    assert_eq!(fs::read_link(&link)?, target(&from));
    assert_eq!(fs::read(original.join("runtime-link"))?, b"library");
    assert_eq!(package.instance(Scope::User).unwrap().path, PathState::On);
    Ok(())
}
