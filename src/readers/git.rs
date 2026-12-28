//! Turns a project folder into `host/owner/name` by asking git for its `origin`.
//! No shell, a short timeout, and the folder itself never leaves this module.
use super::ssh::SshHosts;
use crate::sources::key_hash;
use crate::sources::repository::{repository_key_of, ssh_host_of};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct RepoResolver {
    program: OsString,
    home: Option<PathBuf>,
    timeout: Duration,
    ssh: SshHosts,
    cache: HashMap<String, Option<String>>,
    known: HashMap<u64, String>,
    /// How many more times a folder git took too long on is asked again.
    second_tries: u8,
    /// What git answered now, by [`folder_hash`]: the repository to remember, or `None` for a
    /// folder that is there without one, whose old repository must be forgotten.
    pub found: Vec<(u64, Option<String>)>,
}

/// A busy disk answers the second time, and a session sent without its repository stays without
/// it. A disk that is gone would cost its time on every folder: only this many in each agent's reading.
const SECOND_TRIES: u8 = 3;

/// What asking git came to.
enum Answer {
    Repository(String),
    /// Git ended without naming one.
    NoRepository,
    /// Git did not start or took too long: nothing was learned.
    Unknown,
}

/// What stands for a folder where its repository is remembered: its name is not kept.
pub fn folder_hash(cwd: &str) -> u64 {
    key_hash(cwd)
}

impl RepoResolver {
    pub fn new(home: Option<PathBuf>) -> Self {
        Self::with_program("git".into(), home, Duration::from_secs(2)).asking_again()
    }

    pub fn with_program(program: OsString, home: Option<PathBuf>, timeout: Duration) -> Self {
        Self {
            program,
            home,
            timeout,
            ssh: SshHosts::new("ssh".into()),
            cache: HashMap::new(),
            known: HashMap::new(),
            second_tries: 0,
            found: Vec::new(),
        }
    }

    /// With another `ssh` to ask what a host of the person's SSH configuration is.
    pub fn with_ssh(mut self, program: OsString) -> Self {
        self.ssh = SshHosts::new(program);
        self
    }

    /// A folder git took too long on is asked again, a few times. Not for a hook, which the agent
    /// waits for.
    pub fn asking_again(mut self) -> Self {
        self.second_tries = SECOND_TRIES;
        self
    }

    /// With the repositories remembered of folders, for the ones that are gone by now (a git
    /// worktree is removed as soon as its branch is merged).
    pub fn knowing(mut self, known: HashMap<u64, String>) -> Self {
        self.known = known;
        self
    }

    /// `None` for the home folder, a filesystem root, a relative path, a folder with no
    /// `origin`, or git failing or taking too long. A folder that is gone has the repository
    /// remembered of it. Answers are cached per folder.
    pub fn resolve(&mut self, cwd: &str) -> Option<String> {
        if let Some(known) = self.cache.get(cwd) {
            return known.clone();
        }
        let found = self.is_project_folder(cwd).then(|| self.ask(cwd)).flatten();
        self.cache.insert(cwd.to_owned(), found.clone());
        found
    }

    fn ask(&mut self, cwd: &str) -> Option<String> {
        let hash = folder_hash(cwd);
        let mut answer = self.run_git(cwd);
        if matches!(answer, Answer::Unknown) && self.second_tries > 0 {
            self.second_tries -= 1;
            answer = self.run_git(cwd);
        }
        if let Answer::Repository(repository) = answer {
            self.found.push((hash, Some(repository.clone())));
            return Some(repository);
        }
        match std::fs::symlink_metadata(cwd) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.known.get(&hash).cloned(),
            // Another project took the folder: once it is gone too, its sessions must not go to
            // the repository of the one before.
            Ok(_) if matches!(answer, Answer::NoRepository) => {
                self.found.push((hash, None));
                None
            }
            _ => None,
        }
    }

    fn is_project_folder(&self, cwd: &str) -> bool {
        let path = Path::new(cwd);
        path.is_absolute()
            && path.parent().is_some()
            && self.home.as_deref() != Some(path)
            && !is_network_path(cwd)
    }

    /// The command that asks git, without running it.
    pub fn build_command(&self, cwd: &str) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["-C", cwd, "remote", "get-url", "origin"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0");
        // `-C` picks the repository; variables inherited from the user's shell must not
        // redirect git somewhere else.
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
        ] {
            command.env_remove(var);
        }
        quiet(&mut command);
        command
    }

    fn run_git(&mut self, cwd: &str) -> Answer {
        let Some(url) = answer(self.build_command(cwd), self.timeout) else {
            return Answer::Unknown;
        };
        match (repository_key_of(&url), ssh_host_of(&url)) {
            (Some(key), Some(host)) => Answer::Repository(self.ssh.repository(key, &host)),
            (Some(key), None) => Answer::Repository(key),
            (None, _) => Answer::NoRepository,
        }
    }
}

/// Nothing to type, only what it prints is read, and no window on Windows.
pub(super) fn quiet(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

/// What the program printed, empty when it ended with an error. `None` when it did not get to
/// answer.
pub(super) fn answer(mut command: Command, timeout: Duration) -> Option<String> {
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    // An answer takes a few milliseconds: short looks first, longer ones when it is slow.
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(10));
            }
        }
    };
    let mut out = String::new();
    child
        .stdout
        .take()?
        .take(16 * 1024)
        .read_to_string(&mut out)
        .ok()?;
    Some(if status.success() { out } else { String::new() })
}

/// Anything that may make this machine contact another one: `\\host\share`, `//host/share`
/// and every verbatim or device form (`\\?\UNC\...` in any case, `\\?\GLOBALROOT\...`,
/// `\\.\pipe\...`, an NT `\??\...`, a device path with `..`). The folder comes from a
/// transcript, so only a plain drive passes: `C:\...`, `\\?\C:\...`, `\\.\C:\...`. Decided on
/// the text, the same on every platform.
pub fn is_network_path(path: &str) -> bool {
    let p = path.replace('/', "\\");
    if p.starts_with("\\??\\") {
        return true; // an NT path: Win32 passes it through as it is
    }
    let Some(rest) = p.strip_prefix("\\\\") else {
        return false;
    };
    let Some(device) = rest
        .strip_prefix("?\\")
        .or_else(|| rest.strip_prefix(".\\"))
    else {
        return true;
    };
    if device.split('\\').any(|part| part == "..") {
        return true; // `\\.\C:\..\UNC\...` climbs out of the drive
    }
    !matches!(device.as_bytes(), [d, b':'] | [d, b':', b'\\', ..] if d.is_ascii_alphabetic())
}
