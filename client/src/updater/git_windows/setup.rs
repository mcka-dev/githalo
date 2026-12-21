use super::Outcome;
use crate::{tr, tr_format};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0},
    System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
    UI::{
        Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // Paired with a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

pub(super) fn run(installer: &Path, root: &Path) -> Outcome {
    let root = crate::platform::display_path(root);
    // Keep Setup's progress and cancel button visible, and upgrade the configured copy.
    let mut args = OsString::from("/SILENT /NORESTART /DIR=\"");
    args.push(root.as_os_str());
    args.push("\"");
    launch_outcome(launch_and_wait(installer, &args, SW_SHOWNORMAL))
}

fn launch_outcome(result: io::Result<u32>) -> Outcome {
    match result {
        Ok(code) => setup_outcome(code),
        // UAC can be dismissed before Setup creates a process or returns an exit code.
        Err(error) if error.raw_os_error() == Some(ERROR_CANCELLED as i32) => Outcome::Cancelled,
        Err(error) => Outcome::Failed(tr_format!(GfwSetupLaunchFailed, error)),
    }
}

fn launch_and_wait(installer: &Path, args: &OsStr, show: i32) -> io::Result<u32> {
    let process = launch(installer, args, show)?;
    let mut code = 0;
    // The Setup loader waits for the installer and forwards its exit code.
    // The owned handle remains valid until after both Win32 calls.
    unsafe {
        if WaitForSingleObject(process.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(code)
}

fn launch(installer: &Path, args: &OsStr, show: i32) -> io::Result<OwnedHandle> {
    let installer = crate::platform::display_path(installer);
    let file: Vec<u16> = installer.as_os_str().encode_wide().chain([0]).collect();
    let directory: Vec<u16> = installer
        .parent()
        .ok_or_else(|| io::Error::other(tr!(GFW_FAILED)))?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let params: Vec<u16> = args.encode_wide().chain([0]).collect();
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: windows::core::w!("open").as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: directory.as_ptr(),
        nShow: show,
        ..Default::default()
    };
    // The strings outlive ShellExecuteExW. A non-null hProcess is owned by the caller.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(io::Error::other)?;
        let _apartment = Apartment;
        if ShellExecuteExW(&mut launch) == 0 {
            return Err(io::Error::last_os_error());
        }
        if launch.hProcess.is_null() {
            return Err(io::Error::other(tr!(GFW_FAILED)));
        }
        Ok(OwnedHandle::from_raw_handle(launch.hProcess))
    }
}

fn setup_outcome(code: u32) -> Outcome {
    let reason = match code {
        0 => return Outcome::Installed,
        2 | 5 | ERROR_CANCELLED => return Outcome::Cancelled,
        1 => tr!(GFW_SETUP_EXIT_INITIALIZATION),
        3 => tr!(GFW_SETUP_EXIT_PREPARATION),
        4 => tr!(GFW_SETUP_EXIT_INSTALLATION),
        6 => tr!(GFW_SETUP_EXIT_TERMINATED),
        7 => tr!(GFW_SETUP_EXIT_CANNOT_PROCEED),
        8 => tr!(GFW_SETUP_EXIT_RESTART_REQUIRED),
        _ => tr!(GFW_SETUP_EXIT_UNKNOWN),
    };
    Outcome::Failed(tr_format!(GfwSetupExitFailed, code, reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    #[test]
    fn declining_uac_before_setup_starts_is_cancellation_but_access_denied_is_an_error() {
        use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
        let declined = io::Error::from_raw_os_error(ERROR_CANCELLED as i32);
        assert_eq!(launch_outcome(Err(declined)), Outcome::Cancelled);
        // Win32 error 5 and Setup exit code 5 have different meanings.
        let denied = io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32);
        assert!(matches!(launch_outcome(Err(denied)), Outcome::Failed(_)));
        assert_eq!(launch_outcome(Ok(5)), Outcome::Cancelled);
    }

    #[test]
    fn windows_runner_returns_the_child_exit_code_without_starting_setup() {
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let cmd = windows.join("System32").join("cmd.exe");
        let code = launch_and_wait(&cmd, OsStr::new("/d /c exit 5"), SW_HIDE).unwrap();
        assert_eq!(code, 5);
        assert_eq!(setup_outcome(code), Outcome::Cancelled);
    }

    #[test]
    fn windows_runner_propagates_an_installation_error_without_starting_setup() {
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let cmd = windows.join("System32").join("cmd.exe");
        let code = launch_and_wait(&cmd, OsStr::new("/d /c exit 4"), SW_HIDE).unwrap();
        assert_eq!(code, 4);
        assert_eq!(
            setup_outcome(code),
            Outcome::Failed(tr_format!(
                GfwSetupExitFailed,
                code,
                reason = tr!(GFW_SETUP_EXIT_INSTALLATION)
            )),
        );
    }

    #[test]
    fn setup_exit_codes_distinguish_cancellation_from_completion_and_errors() {
        for code in [2, 5, ERROR_CANCELLED] {
            assert_eq!(setup_outcome(code), Outcome::Cancelled);
        }
        assert_eq!(setup_outcome(0), Outcome::Installed);
        for (code, reason) in [
            (1, tr!(GFW_SETUP_EXIT_INITIALIZATION)),
            (3, tr!(GFW_SETUP_EXIT_PREPARATION)),
            (4, tr!(GFW_SETUP_EXIT_INSTALLATION)),
            (6, tr!(GFW_SETUP_EXIT_TERMINATED)),
            (7, tr!(GFW_SETUP_EXIT_CANNOT_PROCEED)),
            (8, tr!(GFW_SETUP_EXIT_RESTART_REQUIRED)),
            (999, tr!(GFW_SETUP_EXIT_UNKNOWN)),
        ] {
            assert_eq!(
                setup_outcome(code),
                Outcome::Failed(tr_format!(GfwSetupExitFailed, code, reason))
            );
        }
    }
}
