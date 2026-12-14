//! What Task Scheduler runs on Windows: the `spendbranch.exe` next to this file, with the same
//! arguments and no window. A console program started by the schedule opens a terminal window for
//! as long as it runs; this one has no console, and starts it without one. Empty elsewhere.
#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ran = std::env::current_exe().and_then(|me| {
        Command::new(me.with_file_name("spendbranch.exe"))
            .args(std::env::args_os().skip(1))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
    });
    // Task Scheduler shows this code as the task's last result.
    std::process::exit(ran.ok().and_then(|s| s.code()).unwrap_or(1));
}

#[cfg(not(windows))]
fn main() {}
