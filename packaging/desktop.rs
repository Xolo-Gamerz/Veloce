#![windows_subsystem = "windows"]
use std::{os::windows::process::CommandExt, process::{Command, Stdio}};

fn main() -> std::process::ExitCode {
    let result = (|| -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().ok_or(std::io::ErrorKind::NotFound)?;
        Command::new(dir.join("veloce.exe"))
            .args(std::env::args_os().skip(1))
            .current_dir(dir)
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    })();
    if result.is_ok() { std::process::ExitCode::SUCCESS }
    else { std::process::ExitCode::FAILURE }
}
