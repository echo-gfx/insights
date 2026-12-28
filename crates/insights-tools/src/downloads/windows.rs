use super::{Action, Package, PathState, Scope};
use crate::process::CancelToken;
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::{
            Com::CoTaskMemFree,
            Environment::ExpandEnvironmentStringsW,
            Threading::{
                CreateEventW, GetExitCodeProcess, INFINITE, SetEvent, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{
                FOLDERID_LocalAppData, FOLDERID_System, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
            },
            WindowsAndMessaging::{
                HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
            },
        },
    },
    core::w,
};
use winreg::{
    HKCU, HKLM, RegKey,
    enums::*,
    types::{FromRegValue, ToRegValue},
};

const ENVIRONMENT: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
const OWNED: &str = r"SOFTWARE\Echo Insights Tool Paths";

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

fn equivalent(entry: &str, dir: &str) -> bool {
    let entry = entry.trim().trim_matches('"');
    let entry = if entry.contains('%') {
        let mut expanded = vec![0u16; 32768];
        // SAFETY: input is terminated and the output buffer holds the declared number of WCHARs.
        let len = unsafe {
            ExpandEnvironmentStringsW(
                wide(entry.as_ref()).as_ptr(),
                expanded.as_mut_ptr(),
                expanded.len() as u32,
            )
        } as usize;
        if len == 0 || len > expanded.len() {
            return false;
        }
        String::from_utf16_lossy(&expanded[..len - 1])
    } else {
        entry.to_owned()
    };
    entry
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
        == dir.to_lowercase()
}

fn read_path(env: &RegKey) -> io::Result<(String, RegType)> {
    let raw = match env.get_raw_value("Path") {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((String::new(), REG_EXPAND_SZ)),
        Err(e) => return Err(e),
    };
    if !matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ) || !raw.bytes.len().is_multiple_of(2) {
        return Err(io::Error::other("Invalid system PATH type"));
    }
    let path = OsString::from_reg_value(&raw)?
        .into_string()
        .map_err(|_| io::Error::other("Invalid system PATH encoding"))?;
    if path.contains('\0') {
        return Err(io::Error::other("Invalid system PATH"));
    }
    Ok((path, raw.vtype))
}

fn state(path: &str, dir: &str, owner: Option<&RegKey>) -> PathState {
    if let Some(added) = owner.and_then(|k| k.get_value::<String, _>(dir).ok())
        && added.to_lowercase() == dir.to_lowercase()
        && path.split(';').any(|p| p == added)
    {
        PathState::On
    } else if path.split(';').any(|p| equivalent(p, dir)) {
        PathState::Preexisting
    } else {
        PathState::Off
    }
}

// Transacted registry keys are unavailable on some Windows installations.
// Save our two ownership values and restore them if the final PATH write fails.
fn update(env: &RegKey, owner: &RegKey, dir: &str, enable: bool) -> io::Result<()> {
    let original = [dir, "CreatedPath"].map(|key| (key, owner.get_raw_value(key).ok()));
    if let Err(error) = write_path(env, owner, dir, enable) {
        for (key, raw) in original {
            match raw {
                Some(value) => owner.set_raw_value(key, &value)?,
                None if owner.get_raw_value(key).is_ok() => owner.delete_value(key)?,
                None => {}
            }
        }
        return Err(error);
    }
    Ok(())
}

fn write_path(env: &RegKey, owner: &RegKey, dir: &str, enable: bool) -> io::Result<()> {
    let (mut path, kind) = read_path(env)?;
    match (state(&path, dir, Some(owner)), enable) {
        (PathState::Off, true) => {
            // Keep even an existing trailing separator intact for an exact round trip.
            if !path.is_empty() {
                path.push(';');
            }
            path.push_str(dir);
            if path.encode_utf16().count() >= 32767 {
                return Err(io::Error::other("System PATH is too long"));
            }
            if env.get_raw_value("Path").is_err() {
                owner.set_value("CreatedPath", &1u32)?;
            }
            owner.set_value(dir, &dir)?;
        }
        (PathState::On, false) => {
            let mut entries: Vec<_> = path.split(';').collect();
            let added: String = owner.get_value(dir)?;
            let index = entries
                .iter()
                .rposition(|p| *p == added)
                .ok_or(io::ErrorKind::NotFound)?;
            entries.remove(index);
            path = entries.join(";");
            owner.delete_value(dir)?;
            if path.is_empty() && owner.get_value::<u32, _>("CreatedPath").is_ok() {
                owner.delete_value("CreatedPath")?;
                return env.delete_value("Path");
            }
        }
        _ => return Ok(()),
    }
    let mut raw = path.to_reg_value();
    raw.vtype = kind;
    env.set_raw_value("Path", &raw)
}

fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    let mut ptr = std::ptr::null_mut();
    // SAFETY: the shell returns a task-allocated, NUL-terminated wide string.
    unsafe {
        let result = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut ptr);
        if result < 0 {
            return Err(io::Error::other(format!(
                "SHGetKnownFolderPath: {result:#x}"
            )));
        }
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr.cast());
        Ok(path.into())
    }
}

pub(super) fn root(scope: Scope) -> io::Result<PathBuf> {
    let user = known_folder(&FOLDERID_LocalAppData)?.join(r"Echo Insights\tools");
    if scope == Scope::User {
        return Ok(user);
    }
    let tools = crate::canonical_path(&std::env::current_exe()?)?.with_file_name("tools");
    if tools.as_os_str().eq_ignore_ascii_case(user.as_os_str()) {
        return Err(io::Error::other(
            "Shared tools would overlap the current user's tools",
        ));
    }
    // Never follow a junction or symlink under the executable for elevated writes.
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    match tools.symlink_metadata() {
        Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
            Err(io::Error::other("Invalid shared tools directory"))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(tools),
    }
}

pub(super) fn system_curl() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_System)?.join("curl.exe"))
}

fn registry(scope: Scope) -> (&'static RegKey, &'static str) {
    match scope {
        Scope::User => (HKCU, "Environment"),
        Scope::System => (HKLM, ENVIRONMENT),
    }
}

fn path_entry(directory: PathBuf) -> io::Result<String> {
    let dir = directory
        .into_os_string()
        .into_string()
        .map_err(|_| io::Error::other("Invalid tool directory"))?;
    if dir.contains([';', '%']) || dir.starts_with(r"\\") {
        return Err(io::Error::other("Unsupported PATH entry"));
    }
    Ok(dir)
}

pub(super) fn path_state(package: Package, scope: Scope, root: &Path) -> io::Result<PathState> {
    let Ok(dir) = path_entry(root.join(package.folder)) else {
        return Ok(PathState::Unavailable);
    };
    let (hive, key) = registry(scope);
    let (path, _) = read_path(&hive.open_subkey(key)?)?;
    Ok(state(&path, &dir, hive.open_subkey(OWNED).ok().as_ref()))
}

fn cancel_event(package: Package, pid: u32) -> io::Result<OwnedHandle> {
    let name = wide(OsStr::new(&format!(
        r"Local\EchoInsights-{}-{pid}",
        package.folder
    )));
    // SAFETY: the name is NUL terminated, and the returned handle belongs to us.
    unsafe {
        let handle = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

pub(super) fn watch_cancel(package: Package, signal: &OsStr, token: CancelToken) -> io::Result<()> {
    let pid = signal
        .to_str()
        .and_then(|s| s.strip_prefix("--cancel-event="))
        .and_then(|s| s.parse().ok())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let event = cancel_event(package, pid)?;
    std::thread::spawn(move || {
        // SAFETY: the worker owns the event until the wait finishes.
        if unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
            token.cancel();
        }
    });
    Ok(())
}

pub(super) fn elevate(package: Package, action: Action, cancel: &CancelToken) -> io::Result<()> {
    let exe = wide(std::env::current_exe()?.as_os_str());
    let mut args = format!("--internal-tool {} {}", action.argument(), package.folder);
    let event = if action == Action::Install {
        let pid = std::process::id();
        args.push_str(&format!(" --cancel-event={pid}"));
        Some(cancel_event(package, pid)?)
    } else {
        None
    };
    let params = wide(OsStr::new(&args));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: exe.as_ptr(),
        lpParameters: params.as_ptr(),
        ..Default::default()
    };
    // SAFETY: all strings live through ShellExecuteExW. We own the returned process handle.
    unsafe {
        if ShellExecuteExW(&mut info) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut code = 1;
        let status = loop {
            let result = WaitForSingleObject(info.hProcess, 100);
            if result != WAIT_TIMEOUT {
                break result;
            }
            if let Some(event) = &event
                && cancel.is_cancelled()
            {
                SetEvent(event.as_raw_handle());
            }
        };
        let ok = status == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code) != 0;
        CloseHandle(info.hProcess);
        if !ok || code != 0 {
            return Err(io::Error::other(
                "Administrator operation failed. Check permissions and re-download the tool.",
            ));
        }
    }
    Ok(())
}

pub(super) fn set_path(
    package: Package,
    scope: Scope,
    root: &Path,
    enable: bool,
) -> io::Result<()> {
    let (hive, key) = registry(scope);
    if !enable && path_state(package, scope, root)? != PathState::On {
        return Ok(());
    }
    let dir = path_entry(root.join(package.folder))?;
    // Different suites update one PATH value. Serialize read-modify-write
    // across both desktop and elevated worker processes for this scope.
    let _lock = super::install::lock(root, "terminal")?;
    let env = hive.open_subkey_with_flags(key, KEY_READ | KEY_SET_VALUE)?;
    let (owner, _) = hive.create_subkey(OWNED)?;
    update(&env, &owner, &dir, enable)?;
    if owner
        .query_info()
        .is_ok_and(|info| info.values == 0 && info.sub_keys == 0)
    {
        let _ = hive.delete_subkey(OWNED);
    }
    // SAFETY: WM_SETTINGCHANGE takes a static, nul-terminated string for the changed area.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            w!("Environment") as isize,
            SMTO_ABORTIFHUNG,
            1000,
            std::ptr::null_mut(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_tools_follow_the_running_executable() -> io::Result<()> {
        let package = super::super::package_for(crate::ToolKind::Tracy).unwrap();
        let exe = crate::canonical_path(&std::env::current_exe()?)?;
        assert_eq!(
            package.directory(Scope::System)?,
            exe.parent().unwrap().join(r"tools\tracy")
        );
        assert_eq!(
            root(Scope::User)?.join(package.folder),
            known_folder(&FOLDERID_LocalAppData)?.join(r"Echo Insights\tools\tracy")
        );
        Ok(())
    }

    #[test]
    fn toggles_preserve_live_path_and_only_undo_owned_entries() -> io::Result<()> {
        // Exercise real registry types under a disposable key, never the live PATH.
        struct TestKey(String);
        impl Drop for TestKey {
            fn drop(&mut self) {
                let _ = HKCU.delete_subkey_all(&self.0);
            }
        }
        let temp = tempfile::tempdir()?;
        let test = TestKey(format!(
            r"Software\EchoInsightsTest-{}",
            temp.path().file_name().unwrap().to_string_lossy()
        ));
        let (env, _) = HKCU.create_subkey(&test.0)?;
        let (owner, _) = env.create_subkey("Owned")?;
        let a = r"D:\Portable App\bin\tracy";
        let b = r"D:\Portable App\bin\perfetto";
        update(&env, &owner, a, true)?;
        update(&env, &owner, a, false)?;
        assert!(env.get_raw_value("Path").is_err());
        for original in ["", r"%SystemRoot%\System32;D:\Tools;", r"C:\One;;C:\Two"] {
            let mut raw = original.to_reg_value();
            raw.vtype = REG_EXPAND_SZ;
            env.set_raw_value("Path", &raw)?;
            update(&env, &owner, a, true)?;
            update(&env, &owner, a, true)?;
            update(&env, &owner, b, true)?;
            assert_eq!(state(&read_path(&env)?.0, a, Some(&owner)), PathState::On);
            update(&env, &owner, &a.to_lowercase(), false)?;
            assert_eq!(state(&read_path(&env)?.0, b, Some(&owner)), PathState::On);
            update(&env, &owner, b, false)?;
            assert_eq!(env.get_raw_value("Path")?, raw);
            assert_eq!(owner.query_info()?.values, 0);
        }
        env.set_value("Path", &"C:\\Base")?;
        update(&env, &owner, a, true)?;
        env.set_value("Path", &format!(r"C:\Base;{a};E:\Later"))?;
        update(&env, &owner, a, false)?;
        assert_eq!(read_path(&env)?, (r"C:\Base;E:\Later".into(), REG_SZ));
        for existing in [a, r#""d:/portable app/bin/Tracy/""#] {
            env.set_value("Path", &existing)?;
            assert_eq!(state(existing, a, Some(&owner)), PathState::Preexisting);
            update(&env, &owner, a, true)?;
            update(&env, &owner, a, false)?;
            assert_eq!(read_path(&env)?.0, existing);
        }
        let readonly = HKCU.open_subkey_with_flags(&test.0, KEY_READ)?;
        assert!(update(&readonly, &owner, b, true).is_err());
        assert_eq!(owner.query_info()?.values, 0);
        Ok(())
    }
}
