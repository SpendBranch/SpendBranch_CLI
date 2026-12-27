//! The processes: our own path, the agent's stdin, the detached `sync`, and the system tools
//! (`systemctl`, `crontab`, `launchctl`, `schtasks`). A trait, so tests run none of them.
use super::private_fs;
use std::{
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// How long the hook waits for the agent's stdin.
const STDIN_WAIT: Duration = Duration::from_millis(100);

/// How long a system tool may take. Unpacking an update is the longest of them.
const TOOL_WAIT: Duration = Duration::from_secs(60);

/// The least an ended tool's output is waited for, even with no time left.
/// A child that still holds the output can use up the rest of the limit.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// The operating system family: what the hook lines, the schedule and the `otel` file depend on.
/// It comes from the `System`, so a test can be any of them on any machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}

/// What a finished tool said.
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait System {
    /// The system this runs on.
    fn platform(&self) -> Platform;
    /// The absolute path of the running executable.
    fn exe(&self) -> io::Result<PathBuf>;
    /// Up to `hooks::MAX_INPUT` of stdin, if it arrives within 100 ms. Nothing for a terminal.
    fn stdin_brief(&self) -> Option<Vec<u8>>;
    /// Starts `exe args` and does not wait: it outlives us, its output goes to `log`.
    fn spawn_detached(&self, exe: &Path, args: &[&str], log: &Path) -> io::Result<()>;
    /// Runs a tool to the end; one that hangs is stopped, or it would hold the `sync` lock for ever.
    fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> io::Result<Ran>;
    /// Deletes this program's file (`uninstall`). On Windows a running .exe cannot be deleted:
    /// a hidden PowerShell waits for this process to end, then deletes it and its folder if
    /// that is left empty.
    fn remove_program(&self, exe: &Path) -> io::Result<()>;
    /// A long-running command (`relay`) should end now. The real answer is never: it ends with
    /// the signal (Ctrl+C), which holds nothing that needs closing.
    fn stopped(&self) -> bool;
}

pub struct Real;

/// Runs a tool to the end, or stops it once `limit` has passed (`TimedOut`).
pub fn run_within(
    limit: Duration,
    program: &str,
    args: &[&str],
    stdin: Option<&str>,
) -> io::Result<Ran> {
    let deadline = Instant::now() + limit;
    let mut child = Command::new(program)
        .args(args)
        .stdin(stdin.map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let (Some(text), Some(mut pipe)) = (stdin.map(str::to_owned), child.stdin.take()) {
        // A tool that does not read its input says why when it ends.
        std::thread::spawn(move || pipe.write_all(text.as_bytes()));
    }
    // On threads of their own: a full pipe stops the tool, and one that a child of the tool
    // still holds never ends.
    let (stdout, stderr) = (heard(child.stdout.take()), heard(child.stderr.take()));
    let left = || deadline.saturating_duration_since(Instant::now());
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if left().is_zero() => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::ErrorKind::TimedOut.into());
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    let text = |said: mpsc::Receiver<Vec<u8>>| {
        let bytes = said.recv_timeout(left().max(LAST_WORDS));
        bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok(Ran {
        code: status.code().unwrap_or(-1),
        stdout: text(stdout).map_err(|_| io::ErrorKind::TimedOut)?,
        stderr: text(stderr).unwrap_or_default(),
    })
}

fn heard(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut all);
        }
        let _ = tx.send(all);
    });
    rx
}

impl System for Real {
    fn platform(&self) -> Platform {
        Platform::current()
    }

    fn exe(&self) -> io::Result<PathBuf> {
        std::env::current_exe()
    }

    fn stdin_brief(&self) -> Option<Vec<u8>> {
        if io::stdin().is_terminal() {
            return None;
        }
        // The read runs on its own thread: a pipe that never closes must not hold the agent.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let read = io::stdin()
                .lock()
                .take(crate::hooks::MAX_INPUT as u64)
                .read_to_end(&mut buf);
            let _ = tx.send(read.ok().map(|_| buf));
        });
        rx.recv_timeout(STDIN_WAIT).ok().flatten()
    }

    fn spawn_detached(&self, exe: &Path, args: &[&str], log: &Path) -> io::Result<()> {
        let out = private_fs::open(log, true)?;
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::from(out.try_clone()?))
            .stdout(Stdio::from(out));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // the agent killing its own group does not kill the sync
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        cmd.spawn().map(drop)
    }

    fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> io::Result<Ran> {
        run_within(TOOL_WAIT, program, args, stdin)
    }

    #[cfg(not(windows))]
    fn remove_program(&self, exe: &Path) -> io::Result<()> {
        // A running program's file can be unlinked: it goes when this process ends.
        std::fs::remove_file(exe)
    }

    #[cfg(windows)]
    fn remove_program(&self, exe: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let text = exe
            .to_str()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "path is not text"))?;
        let dir = exe.parent().and_then(Path::to_str).unwrap_or_default();
        let script = crate::uninstall::windows_delete_script(std::process::id(), text, dir);
        Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden"])
            .args([
                "-EncodedCommand",
                &crate::uninstall::powershell_encoded(&script),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
            .spawn()
            .map(drop)
    }

    fn stopped(&self) -> bool {
        false
    }
}
