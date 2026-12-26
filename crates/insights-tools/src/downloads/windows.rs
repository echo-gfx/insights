use super::{Package, PathState, packages, tp};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::ffi::OsStrExt,
    path::Path,
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::{
            Environment::ExpandEnvironmentStringsW,
            Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
            },
            WindowsAndMessaging::{
                HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
            },
        },
    },
    core::w,
};
use winreg::{
    HKLM, RegKey,
    enums::*,
    transaction::Transaction,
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
    let raw = env.get_raw_value("Path")?;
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

fn update(env: &RegKey, owner: &RegKey, dir: &str, enable: bool) -> io::Result<()> {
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
        }
        _ => return Ok(()),
    }
    let mut raw = path.to_reg_value();
    raw.vtype = kind;
    env.set_raw_value("Path", &raw)
}

impl Package {
    fn path_entry(self) -> io::Result<String> {
        let dir = self
            .directory()?
            .into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("Invalid tool directory"))?;
        if dir.contains([';', '%']) || dir.starts_with(r"\\") {
            return Err(io::Error::other("Unsupported system PATH entry"));
        }
        Ok(dir)
    }

    pub(super) fn path_state(self) -> io::Result<PathState> {
        let (path, _) = read_path(&HKLM.open_subkey(ENVIRONMENT)?)?;
        Ok(state(
            &path,
            &self.path_entry()?,
            HKLM.open_subkey(OWNED).ok().as_ref(),
        ))
    }

    pub fn set_system_path(self, enable: bool) -> io::Result<()> {
        self.elevate(
            if enable { "enable" } else { "disable" },
            &self.directory()?,
        )
    }

    pub(super) fn elevate(self, action: &str, source: &Path) -> io::Result<()> {
        let exe = wide(std::env::current_exe()?.as_os_str());
        let mut params = OsString::from(format!("--internal-tool {action} {} \"", self.folder));
        params.push(source);
        params.push("\"");
        let params = wide(&params);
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
            let ok = WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0
                && GetExitCodeProcess(info.hProcess, &mut code) != 0;
            CloseHandle(info.hProcess);
            if !ok || code != 0 {
                return Err(io::Error::other(
                    "Administrator operation failed. Check permissions and re-download the tool.",
                ));
            }
        }
        Ok(())
    }
}

pub fn run_worker(args: impl Iterator<Item = OsString>) -> io::Result<()> {
    let args = args.collect::<Vec<_>>();
    let [action, id, source] = args.as_slice() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let package = packages()
        .find(|p| id == p.folder)
        .ok_or(io::ErrorKind::InvalidInput)?;
    let dest = package.directory()?;
    let enable = match action.to_str() {
        Some("install") => return package.install(Path::new(source), &dest),
        Some("enable") => {
            for (_, name, hash) in package.files() {
                if tp::sha256_file_hex(&dest.join(name))? != hash {
                    return Err(io::Error::other("SHA-256 mismatch"));
                }
            }
            true
        }
        Some("disable") => false,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    // Commit ownership and PATH together, so a failed write cannot orphan an entry.
    let tx = Transaction::new()?;
    let env = HKLM.open_subkey_transacted_with_flags(ENVIRONMENT, &tx, KEY_READ | KEY_SET_VALUE)?;
    let (owner, _) = HKLM.create_subkey_transacted(OWNED, &tx)?;
    update(&env, &owner, &package.path_entry()?, enable)?;
    let info = owner.query_info()?;
    if !enable && info.values == 0 && info.sub_keys == 0 {
        HKLM.delete_subkey_transacted(OWNED, &tx)?;
    }
    tx.commit()?;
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
    fn toggles_preserve_live_path_and_only_undo_owned_entries() -> io::Result<()> {
        // No commit and no access to either real environment key.
        let tx = Transaction::new()?;
        let test = format!(r"Software\EchoInsightsTest{}", std::process::id());
        let (env, _) = winreg::HKCU.create_subkey_transacted(&test, &tx)?;
        let (owner, _) = env.create_subkey_transacted("Owned", &tx)?;
        let a = r"D:\Portable App\bin\tracy";
        let b = r"D:\Portable App\bin\perfetto";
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
        env.delete_subkey_transacted("Owned", &tx)?;
        tx.rollback()
    }
}
