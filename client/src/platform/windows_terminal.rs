use crate::{tr, tr_format, wsl};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;

use super::shell_path;

pub fn open_terminal(path: &Path) -> Result<(), String> {
    let path = shell_path(path);
    if let Some(local_app_data) = dirs::data_local_dir() {
        let alias = local_app_data.join(r"Microsoft\WindowsApps\wt.exe");
        if terminal_command(&alias, &path).spawn().is_ok() {
            return Ok(());
        }
    }

    let mut command = console(r"WindowsPowerShell\v1.0\powershell.exe")?;
    command.current_dir(&path).arg("-NoLogo");
    spawn(&mut command)
}

fn terminal_command(alias: &Path, path: &Path) -> Command {
    let mut command = Command::new(alias);
    // Terminal resolves "." from the launch directory. This keeps characters
    // like semicolons out of its command sequence and avoids path expansion.
    command.current_dir(path).args(["new-tab", "-d", "."]);
    command
}

pub fn open_command_prompt(path: &Path) -> Result<(), String> {
    spawn(&mut command_prompt(&shell_path(path))?)
}

fn command_prompt(path: &Path) -> Result<Command, String> {
    let mut command = console("cmd.exe")?;
    command.args(["/d", "/v:off"]);
    if matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::UNC(..)))
    {
        // cmd cannot start with a UNC working directory. With extensions on,
        // pushd temporarily maps it to a drive. The path is data from the
        // environment and delayed expansion is off.
        command
            .args(["/e:on", "/k"])
            .env("GITHALO_TERMINAL_DIRECTORY", path)
            .raw_arg(r#"pushd "%GITHALO_TERMINAL_DIRECTORY%""#);
    } else {
        command.current_dir(path);
    }
    Ok(command)
}

pub fn open_wsl(path: &Path) -> Result<(), String> {
    let distro = wsl::parse_wsl_path(path);
    let mut command = console("wsl.exe")?;
    if !Path::new(command.get_program()).is_file()
        || (distro.is_none() && !has_default_wsl_distribution())
    {
        return Err(tr!(PLATFORM_WSL_TERMINAL_UNAVAILABLE).into());
    }
    set_wsl_directory(&mut command, path, distro.as_ref());
    spawn(&mut command)
}

fn set_wsl_directory(command: &mut Command, path: &Path, distro: Option<&wsl::WslPath>) {
    if let Some(distro) = distro {
        command.args(["--distribution", &distro.distro, "--cd", &distro.linux_path]);
    } else {
        command.arg("--cd").arg(shell_path(path));
    }
}

fn has_default_wsl_distribution() -> bool {
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows_sys::w;

    let mut bytes = 0;
    // Read the size only to check registration without starting WSL.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Lxss"),
            w!("DefaultDistribution"),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    };
    status == 0 && bytes > 2
}

fn console(executable: &str) -> Result<Command, String> {
    let windows = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| tr!(PLATFORM_SYSTEM_DIRECTORY_UNAVAILABLE).to_owned())?;
    let mut command = Command::new(windows.join("System32").join(executable));
    command.creation_flags(CREATE_NEW_CONSOLE);
    Ok(command)
}

fn spawn(command: &mut Command) -> Result<(), String> {
    command
        .spawn()
        .map(drop)
        .map_err(|error| tr_format!(PlatformFailedLaunchTerminal, err = error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn terminal_opens_a_tab_in_the_launch_directory() {
        let path = Path::new(r"D:\repo;name %PATH% [files]");
        let command = terminal_command(Path::new("wt.exe"), path);
        assert_eq!(command.get_current_dir(), Some(path));
        assert!(
            command
                .get_args()
                .eq(["new-tab", "-d", "."].map(OsStr::new))
        );
    }

    #[test]
    fn command_prompt_starts_in_worktree_without_interpreting_directory_name() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["研发 & O'Brien [工作树]", "repo&echo", "repo%PATH%!^()"] {
            let root = temp.path().join(name);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("terminal-marker.txt"), b"test").unwrap();
            let output = command_prompt(&shell_path(&root.canonicalize().unwrap()))
                .unwrap()
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "/c",
                    "if exist terminal-marker.txt (exit /b 0) else (exit /b 1)",
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "terminal did not open in {name}");
        }
    }

    #[test]
    fn wsl_receives_the_windows_directory_or_the_named_distribution_and_linux_path() {
        for (path, args) in [
            (
                r"\\?\D:\Source code\repo",
                &["--cd", r"D:\Source code\repo"][..],
            ),
            (
                r"\\?\UNC\wsl$\Ubuntu\home\user\source code",
                &["--distribution", "Ubuntu", "--cd", "/home/user/source code"],
            ),
        ] {
            let path = Path::new(path);
            let mut command = Command::new("wsl.exe");
            set_wsl_directory(&mut command, path, wsl::parse_wsl_path(path).as_ref());
            assert!(command.get_args().eq(args.iter().map(OsStr::new)));
        }
    }
}
