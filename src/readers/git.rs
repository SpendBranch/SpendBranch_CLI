//! Turns a project folder into `host/owner/name` by asking git for its `origin`.
//! No shell, a short timeout, and the folder itself never leaves this module.
use super::ssh::{Found, SshHosts};
use crate::contract::Repository;
use crate::sources::key_hash;
use crate::sources::outcome::ReadOutcome;
use crate::sources::repository::{SshRemote, repository_key_of};
use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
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
    /// What git printed for folders asked about together, until each is looked at.
    origins: HashMap<String, Result<String, NoAnswer>>,
    /// How many more times a folder git took too long on is asked again.
    second_tries: u8,
    /// What git answered now, by [`folder_hash`]: the repository to remember, or `None` for a
    /// folder that is there without one, whose old repository must be forgotten.
    pub found: Vec<(u64, Option<String>)>,
}

/// A busy disk answers the second time, and a session sent without its repository stays without
/// it. A disk that is gone would cost its time on every folder: only this many in each agent's reading.
const SECOND_TRIES: u8 = 3;

/// How many folders are asked about at the same time: starting git takes tens of milliseconds on
/// Windows, and the first sync may meet hundreds of folders.
const AT_ONCE: usize = 8;

/// What asking git came to.
enum Answer {
    Repository(String),
    /// A repository on a host that may be only a name: `ssh` took too long to say.
    Unsure(String),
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
            origins: HashMap::new(),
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

    /// Asks about many folders, several at the same time: [`Self::resolve`] then answers at once,
    /// the same as if each had been asked about in its turn.
    pub fn resolve_all<'a>(&mut self, cwds: impl IntoIterator<Item = &'a str>) {
        let mut met = HashSet::new();
        let folders: Vec<&str> = cwds
            .into_iter()
            .filter(|cwd| met.insert(*cwd) && !self.cache.contains_key(*cwd))
            .collect();
        let asked: Vec<&str> = folders
            .iter()
            .copied()
            .filter(|cwd| self.is_project_folder(cwd))
            .collect();
        if asked.len() > AT_ONCE
            && let Some(real) = self.behind_launcher()
        {
            self.program = real;
        }
        let next = AtomicUsize::new(0);
        let this = &*self;
        let origins: HashMap<String, Result<String, NoAnswer>> = thread::scope(|scope| {
            let askers: Vec<_> = (0..AT_ONCE.min(asked.len()))
                .map(|_| {
                    scope.spawn(|| {
                        let mut origins = Vec::new();
                        while let Some(cwd) = asked.get(next.fetch_add(1, Ordering::Relaxed)) {
                            origins.push(((*cwd).to_owned(), this.origin(cwd)));
                        }
                        origins
                    })
                })
                .collect();
            // What a thread that ended badly did not answer is asked in its turn.
            askers
                .into_iter()
                .flat_map(|asker| asker.join().unwrap_or_default())
                .collect()
        });
        self.origins = origins;
        for cwd in folders {
            self.resolve(cwd);
        }
    }

    /// The git that the one of the PATH starts, when that is only a launcher (Git for Windows,
    /// macOS): asked directly, each folder costs one program and not two. `None` when it is not
    /// found, or does not say it belongs to the same installation.
    fn behind_launcher(&self) -> Option<OsString> {
        let home_of = |program: &OsStr| {
            let mut command = Command::new(program);
            command.arg("--exec-path");
            quiet(&mut command);
            let said = answer(command, self.timeout).ok()?;
            Some(PathBuf::from(said.trim())).filter(|home| home.is_absolute())
        };
        // `<installation>/libexec/git-core`
        let home = home_of(&self.program)?;
        let real = home
            .ancestors()
            .nth(2)?
            .join("bin")
            .join(format!("git{}", std::env::consts::EXE_SUFFIX));
        (real.is_file() && home_of(real.as_os_str())? == home).then(|| real.into_os_string())
    }

    /// Puts in each event the repository of its folder. Only what is collected is in `out`: git is
    /// not asked about a folder that is left out.
    pub(super) fn fill(&mut self, out: &mut ReadOutcome) {
        self.resolve_all(out.folders.iter().flatten().map(|f| f.path.as_str()));
        for (event, folder) in out.observations.iter_mut().zip(&out.folders) {
            event.repository = folder
                .as_ref()
                .and_then(|f| self.resolve(&f.path))
                .and_then(|found| Repository::new(&found));
        }
        out.repositories = std::mem::take(&mut self.found);
    }

    fn ask(&mut self, cwd: &str) -> Option<String> {
        let hash = folder_hash(cwd);
        let origin = self.origins.remove(cwd);
        let origin = origin.unwrap_or_else(|| self.origin(cwd));
        let mut answer = self.understand(origin);
        if matches!(answer, Answer::Unknown) && self.second_tries > 0 {
            self.second_tries -= 1;
            answer = self.understand(self.origin(cwd));
        }
        if let Answer::Repository(repository) = answer {
            self.found.push((hash, Some(repository.clone())));
            return Some(repository);
        }
        // What was learned of the folder before is better, and this is not kept over it.
        if let Answer::Unsure(repository) = answer {
            return Some(self.known.get(&hash).cloned().unwrap_or(repository));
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

    /// What git printed for the folder.
    fn origin(&self, cwd: &str) -> Result<String, NoAnswer> {
        answer(self.build_command(cwd), self.timeout)
    }

    fn understand(&mut self, origin: Result<String, NoAnswer>) -> Answer {
        let Ok(url) = origin else {
            return Answer::Unknown;
        };
        let Some(remote) = SshRemote::of(&url) else {
            return repository_key_of(&url).map_or(Answer::NoRepository, Answer::Repository);
        };
        match self.ssh.repository(&remote) {
            Found { key: None, .. } => Answer::NoRepository,
            Found {
                key: Some(key),
                sure: true,
            } => Answer::Repository(key),
            Found { key: Some(key), .. } => Answer::Unsure(key),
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

pub(super) enum NoAnswer {
    NotStarted,
    TooSlow,
}

/// What the program printed, empty when it ended with an error.
pub(super) fn answer(mut command: Command, timeout: Duration) -> Result<String, NoAnswer> {
    let mut child = command.spawn().map_err(|_| NoAnswer::NotStarted)?;
    let deadline = Instant::now() + timeout;
    // An answer takes a few milliseconds: short looks first, longer ones when it is slow.
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait().map_err(|_| NoAnswer::TooSlow)? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(NoAnswer::TooSlow);
            }
            None => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(10));
            }
        }
    };
    let mut out = String::new();
    if let Some(stdout) = child.stdout.take() {
        stdout
            .take(16 * 1024)
            .read_to_string(&mut out)
            .map_err(|_| NoAnswer::TooSlow)?;
    }
    Ok(if status.success() { out } else { String::new() })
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
