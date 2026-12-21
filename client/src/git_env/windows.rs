use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
};

fn read_string(key: HKEY, subkey: &str, name: &str) -> Option<OsString> {
    let subkey: Vec<u16> = subkey.encode_utf16().chain([0]).collect();
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
    // SAFETY: both input strings are NUL-terminated. RegGetValueW
    // receives the buffer's capacity in bytes and expands REG_EXPAND_SZ.
    let status = unsafe {
        RegGetValueW(
            key,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes <= 2 {
        return None;
    }
    Some(OsString::from_wide(&buffer[..bytes as usize / 2 - 1]))
}

// A running application's inherited PATH does not change when Setup finishes.
pub(super) fn installed_git() -> Option<PathBuf> {
    installed_git_with(read_string)
}

fn registered_roots(
    read: impl Fn(HKEY, &str, &str) -> Option<OsString>,
) -> impl Iterator<Item = PathBuf> {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(move |key| read(key, r"Software\GitForWindows", "InstallPath"))
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
}

pub(crate) fn is_registered_git_root(root: &Path) -> bool {
    matches_registration(root, read_string)
}

fn matches_registration(root: &Path, read: impl Fn(HKEY, &str, &str) -> Option<OsString>) -> bool {
    let Ok(target) = root.canonicalize() else {
        return false;
    };
    registered_roots(read).any(|path| path.canonicalize().is_ok_and(|path| path == target))
}

fn installed_git_with(read: impl Fn(HKEY, &str, &str) -> Option<OsString>) -> Option<PathBuf> {
    let machine = read(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    );
    let user = read(HKEY_CURRENT_USER, "Environment", "Path");
    let paths = [machine, user];
    let directories = paths.iter().flatten().flat_map(std::env::split_paths);
    let registered = registered_roots(read).map(|root| root.join("cmd"));
    super::find_windows_git(directories.chain(registered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_only_matches_the_selected_installation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Git");
        let bundled = root.join("embedded");
        std::fs::create_dir_all(&bundled).unwrap();
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let read = |key, subkey: &str, name: &str| {
                (key == hive && subkey == r"Software\GitForWindows" && name == "InstallPath")
                    .then(|| root.as_os_str().to_owned())
            };
            assert!(matches_registration(&root.canonicalize().unwrap(), read));
            assert!(!matches_registration(&bundled, read));
        }
    }

    #[test]
    fn installation_becomes_visible_through_fresh_machine_or_user_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Git для Windows");
        let cmd = root.join("cmd");
        let exe = cmd.join("git.exe");
        let path = std::env::join_paths([PathBuf::from("relative"), cmd.clone()]).unwrap();
        assert!(installed_git_with(|_, _, _| None).is_none());
        assert!(installed_git_with(|_, _, _| Some(path.clone())).is_none());
        std::fs::create_dir_all(&cmd).unwrap();
        std::fs::write(&exe, []).unwrap();
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let by_path = installed_git_with(|key, _, name| {
                (key == hive && name == "Path").then(|| path.clone())
            });
            assert_eq!(by_path.as_ref(), Some(&exe));
            let by_registration = installed_git_with(|key, subkey, name| {
                (key == hive && subkey == r"Software\GitForWindows" && name == "InstallPath")
                    .then(|| root.as_os_str().to_owned())
            });
            assert_eq!(by_registration.as_ref(), Some(&exe));
        }
        std::fs::remove_file(exe).unwrap();
        assert!(installed_git_with(|_, _, _| Some(path.clone())).is_none());
    }
}
