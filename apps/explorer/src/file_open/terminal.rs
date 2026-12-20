//! Launch from the file-open worker. Pass the folder only as the process
//! working directory, never as shell text or a terminal command-line option.
use std::{io, path::Path};

pub(super) fn open(directory: &Path) -> io::Result<()> {
    if !directory.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "フォルダーの絶対パスが必要です",
        ));
    }
    launch(directory)
}

#[cfg(windows)]
fn powershell(directory: &Path) -> io::Result<std::process::Command> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, process::CommandExt};
    use windows::Win32::UI::Shell::{CSIDL_SYSTEM, SHGetFolderPathW};
    use windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE;

    // Resolve the system executable without consulting PATH or the current folder.
    let mut system = [0; 260];
    // SAFETY: the binding requires a writable MAX_PATH buffer, owned here.
    unsafe { SHGetFolderPathW(None, CSIDL_SYSTEM as i32, None, 0, &mut system) }
        .map_err(io::Error::other)?;
    let end = system.iter().position(|&c| c == 0).unwrap_or(system.len());
    let system = OsString::from_wide(&system[..end]);
    let exe = Path::new(&system).join(r"WindowsPowerShell\v1.0\powershell.exe");
    if !exe.is_absolute() {
        return Err(io::Error::other("システムフォルダーを取得できませんでした"));
    }
    let mut command = std::process::Command::new(exe);
    command
        .args(["-NoLogo", "-NoProfile"])
        .current_dir(directory)
        .creation_flags(CREATE_NEW_CONSOLE);
    Ok(command)
}

#[cfg(windows)]
fn launch(directory: &Path) -> io::Result<()> {
    // Do not wait for the interactive session to close.
    powershell(directory)?.spawn().map(|_| ())
}

#[cfg(any(target_os = "macos", test))]
fn macos_terminal(directory: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/open");
    command
        .args(["-a", "/System/Applications/Utilities/Terminal.app", "."])
        .current_dir(directory);
    command
}

#[cfg(target_os = "macos")]
fn launch(directory: &Path) -> io::Result<()> {
    let status = macos_terminal(directory).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("open ({status})")))
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn terminal_windows_keeps_the_path_out_of_the_command_line() {
        let path = Path::new(r"C:\資料 (試作) & echo x; $HOME %TEMP%");
        let command = powershell(path).unwrap();
        let exe = Path::new(command.get_program());
        assert!(exe.is_absolute());
        assert!(exe.ends_with(r"WindowsPowerShell\v1.0\powershell.exe"));
        assert!(command.get_args().eq(["-NoLogo", "-NoProfile"]));
        assert_eq!(command.get_current_dir(), Some(path));
    }

    #[test]
    fn terminal_macos_opens_dot_with_an_unmodified_working_directory() {
        let path = Path::new("/tmp/資料 (試作) & echo x; $(whoami) ' \"");
        let command = macos_terminal(path);
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert!(
            command
                .get_args()
                .eq(["-a", "/System/Applications/Utilities/Terminal.app", "."])
        );
        assert_eq!(command.get_current_dir(), Some(path));
    }

    #[test]
    fn terminal_worker_reports_invalid_targets_without_launching() {
        use crate::file_open::{Action, request};

        let result = request(
            "inside/archive".into(),
            Action::Terminal,
            explorer_core::CancelToken::new(),
        )
        .unwrap()
        .recv_blocking()
        .unwrap();
        let Err(message) = result else {
            panic!("a relative path must be rejected before spawning a terminal");
        };
        assert!(message.contains("ターミナルの起動に失敗しました"));
        assert!(message.contains("絶対パス"));
    }
}
