//! Installs and removes the system's periodic `sync`: a systemd user timer (or the crontab
//! where there is no systemd), a LaunchAgent, or a Task Scheduler task. Idempotent.
pub use super::system::Platform;
use super::system::System;
use super::{clock::now_ms, paths::data_dir};
use crate::contract::Iso;
use crate::env::{Env, user_home};
use crate::scheduler::{self as text, Job, Schedule};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// What ended up scheduling the sync.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Systemd,
    Cron,
    Launchd,
    TaskScheduler,
}

impl Method {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Systemd => "systemd user timer",
            Self::Cron => "crontab",
            Self::Launchd => "LaunchAgent",
            Self::TaskScheduler => "Task Scheduler",
        }
    }
}

const BAD_PATH: &str = "the path of this program or of its data folder has a line break or a character the system would expand";

/// The variable of an agent whose folder is not the usual one, and that folder.
pub type AgentFolder = (&'static str, String);

type Result<T> = std::result::Result<T, String>;

fn home(env: Env) -> Result<PathBuf> {
    user_home(env).ok_or_else(|| "cannot locate the home folder".to_owned())
}

/// Where a unit of ours may be: the usual folder, and the one `XDG_CONFIG_HOME` names here.
fn systemd_dirs(env: Env) -> Result<Vec<PathBuf>> {
    let xdg = env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let usual = home(env).map(|home| home.join(".config"));
    let bases: Vec<PathBuf> = match (xdg, usual) {
        (Some(xdg), Ok(usual)) if xdg != usual => vec![usual, xdg],
        (Some(xdg), _) => vec![xdg],
        (None, usual) => vec![usual?],
    };
    let units = |base: PathBuf| base.join("systemd").join("user");
    Ok(bases.into_iter().map(units).collect())
}

/// The person's unit folder as systemd itself names it: its environment is not the terminal's.
/// `None` when it does not say, or when the path cannot be told apart in the list.
fn systemd_own_dir(sys: &dyn System) -> Option<PathBuf> {
    let ask = ["--user", "show", "-p", "UnitPath", "--value"];
    let said = sys.run("systemctl", &ask, None).ok()?.stdout;
    // The list begins with `<config>/systemd/user.control`, and `<config>/systemd/user` is in it.
    let first = said.split_whitespace().next()?;
    let dir = first.strip_suffix(".control")?;
    let named = Path::new(dir).ends_with("systemd/user") && dir.starts_with('/');
    let listed = said.split_whitespace().any(|path| path == dir);
    (named && listed).then(|| PathBuf::from(dir))
}

/// Every folder a unit of ours may be in, the one systemd looks in first.
fn unit_dirs(sys: &dyn System, env: Env) -> Result<Vec<PathBuf>> {
    let mut dirs = systemd_dirs(env)?;
    if let Some(own) = systemd_own_dir(sys) {
        dirs.retain(|dir| *dir != own);
        dirs.insert(0, own);
    }
    Ok(dirs)
}

/// Whether a program can be run from `dir`, and not everyone can put another one there.
#[cfg(unix)]
fn runs_from(dir: &Path, program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).map(|m| m.permissions().mode());
    let program = dir.join(program);
    program.is_file()
        && mode(&program).is_ok_and(|m| m & 0o111 != 0)
        && mode(dir).is_ok_and(|m| m & 0o002 == 0)
}

#[cfg(not(unix))]
fn runs_from(dir: &Path, program: &str) -> bool {
    dir.join(program).is_file()
}

/// Where the schedule finds `git`, when it is not in a folder it already looks in: without git,
/// a session goes without its repository. The `PATH` written takes the place of the system's, so
/// `systemctl` is looked for too.
pub fn path_to_git(env: Env, platform: Platform) -> Option<AgentFolder> {
    const USUAL: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];
    if platform == Platform::Windows {
        return None;
    }
    let path = env("PATH")?;
    let folder_of = |program: &str| {
        let dir = std::env::split_paths(&path)
            .find(|dir| dir.is_absolute() && runs_from(dir, program))?;
        let dir = dir.to_str().filter(|dir| !dir.contains(':'))?;
        Some(dir.to_owned())
    };
    // cron and launchd look in the last two alone.
    let git = folder_of("git").filter(|dir| !USUAL[1..].contains(&dir.as_str()))?;
    let mut dirs = vec![git];
    dirs.extend(folder_of("systemctl").filter(|dir| !USUAL.contains(&dir.as_str())));
    dirs.extend(USUAL.map(str::to_owned));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    Some(("PATH", dirs.join(":")))
}

fn plist_path(env: Env) -> Result<PathBuf> {
    Ok(home(env)?
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{}.plist", text::LAUNCHD_LABEL)))
}

fn tool(sys: &dyn System, program: &str, args: &[&str], stdin: Option<&str>) -> Result<()> {
    let ran = sys
        .run(program, args, stdin)
        .map_err(|e| format!("{program}: {e}"))?;
    if ran.code == 0 {
        return Ok(());
    }
    let said = ran.stderr.trim();
    Err(if said.is_empty() {
        format!("{program} exited with {}", ran.code)
    } else {
        format!("{program}: {said}")
    })
}

fn write(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
}

/// The crontab as it is, or empty. Writing replaces all of it, so one that could not be read is
/// an error and never an empty one: the person's own lines would be lost.
fn crontab(sys: &dyn System) -> Result<String> {
    let ran = sys.run("crontab", &["-l"], None).map_err(|_| {
        "neither `systemctl --user` nor `crontab` is available on this system".to_owned()
    })?;
    // No crontab yet exits non-zero ("no crontab for me"; BusyBox: "No such file or directory").
    let said = ran.stderr.trim().to_ascii_lowercase();
    let none = ["no crontab", "no such file"];
    match ran.code {
        0 => Ok(ran.stdout),
        _ if said.is_empty() || none.iter().any(|n| said.contains(n)) => Ok(String::new()),
        _ => Err(format!("crontab: {}", ran.stderr.trim())),
    }
}

fn systemd_usable(sys: &dyn System) -> bool {
    tool(sys, "systemctl", &["--user", "show-environment"], None).is_ok()
}

/// The data folder, when it is not the usual one: the schedule does not see what the person's
/// shell sets. Refused when it or `exe` cannot be written as text.
fn checked_home(env: Env, platform: Platform, exe: &str) -> Result<Option<String>> {
    let usual = |k: &str| env(k).filter(|_| !matches!(k, "SPENDBRANCH_HOME" | "XDG_CONFIG_HOME"));
    let home_dir = match (data_dir(env), data_dir(&usual)) {
        (Ok(here), Ok(there)) if here == there => None,
        (Ok(here), _) => Some(here.to_str().ok_or(BAD_PATH)?.to_owned()),
        (Err(e), _) => return Err(e.to_string()),
    };
    if !text::fits_a_command(exe, platform == Platform::Windows)
        || home_dir
            .as_deref()
            .is_some_and(|h| !text::fits_a_command(h, platform == Platform::Windows))
    {
        return Err(BAD_PATH.into());
    }
    Ok(home_dir)
}

/// What the schedule has to be told, for it does not see what the person's shell sets: the data
/// folder and the agents' folders (`agents`). One of these that cannot be written as text is left
/// out: the sync then reads that agent's usual folder. An empty one says there is nothing to tell.
fn job_env(
    env: Env,
    platform: Platform,
    exe: &str,
    agents: &[AgentFolder],
) -> Result<Vec<AgentFolder>> {
    let home = checked_home(env, platform, exe)?.map(|h| ("SPENDBRANCH_HOME", h));
    let agents = agents.iter().filter(|(_, dir)| {
        !dir.is_empty() && text::fits_a_command(dir, platform == Platform::Windows)
    });
    Ok(home.into_iter().chain(agents.cloned()).collect())
}

pub fn install(
    sys: &dyn System,
    env: Env,
    platform: Platform,
    exe: &str,
    agents: &[AgentFolder],
) -> Result<Method> {
    let vars = job_env(env, platform, exe, agents)?;
    let job = Job { exe, env: &vars };
    match platform {
        Platform::Linux if systemd_usable(sys) => install_systemd(sys, env, &job),
        Platform::Linux => install_cron(sys, &job),
        Platform::MacOs => install_launchd(sys, env, &job),
        Platform::Windows => install_task(sys, env, &job),
    }
}

/// `install`, from inside a `sync` that the schedule itself or an agent may have started.
/// - macOS: unloading the agent would end that very `sync` before the new one is loaded, so the
///   file is written and loaded if it was not; an agent already loaded takes the new file at the
///   next login.
/// - Linux: an agent may run where the user's systemd does not answer (a container, `su`); the
///   crontab must not become a second schedule beside the timer.
pub fn reinstall(
    sys: &dyn System,
    env: Env,
    platform: Platform,
    exe: &str,
    agents: &[AgentFolder],
) -> Result<Method> {
    if platform == Platform::Linux && has_timer(sys, env) && !systemd_usable(sys) {
        return Err("`systemctl --user` does not answer".into());
    }
    if platform != Platform::MacOs {
        return install(sys, env, platform, exe, agents);
    }
    let vars = job_env(env, platform, exe, agents)?;
    let job = Job { exe, env: &vars };
    let path = plist_path(env)?;
    write(&path, text::launchd_plist(&job))?;
    let _ = tool(
        sys,
        "launchctl",
        &["load", "-w", &path.to_string_lossy()],
        None,
    );
    Ok(Method::Launchd)
}

fn install_systemd(sys: &dyn System, env: Env, job: &Job) -> Result<Method> {
    let dir = unit_dirs(sys, env)?.swap_remove(0);
    let timer = format!("{}.timer", text::SYSTEMD_UNIT);
    let had_one = has_timer(sys, env);
    write(
        &dir.join(format!("{}.service", text::SYSTEMD_UNIT)),
        text::systemd_service(job),
    )?;
    write(&dir.join(&timer), text::systemd_timer())?;
    let started = tool(sys, "systemctl", &["--user", "daemon-reload"], None).and_then(|_| {
        let enable = ["--user", "enable", "--now", &timer];
        tool(sys, "systemctl", &enable, None)
    });
    if let Err(why) = started {
        // A timer that never started would be shown as an installed schedule.
        if !had_one {
            let _ = remove_systemd(sys, env);
        }
        return Err(why);
    }
    Ok(Method::Systemd)
}

fn install_cron(sys: &dyn System, job: &Job) -> Result<Method> {
    let current = crontab(sys)?;
    tool(
        sys,
        "crontab",
        &["-"],
        Some(&text::cron_merge(&current, job)),
    )?;
    Ok(Method::Cron)
}

fn install_launchd(sys: &dyn System, env: Env, job: &Job) -> Result<Method> {
    let path = plist_path(env)?;
    let file = path.to_string_lossy().into_owned();
    write(&path, text::launchd_plist(job))?;
    let _ = tool(sys, "launchctl", &["unload", &file], None); // not loaded yet is fine
    tool(sys, "launchctl", &["load", "-w", &file], None)?;
    Ok(Method::Launchd)
}

fn delete_task(sys: &dyn System, name: &str) -> Result<()> {
    tool(sys, "schtasks", &["/Delete", "/TN", name, "/F"], None)
}

fn install_task(sys: &dyn System, env: Env, job: &Job) -> Result<Method> {
    // Without the helper (a build run from its own folder) the task still works, in a window.
    let helper = text::windows_helper(job.exe);
    let job = &Job {
        exe: if Path::new(&helper).is_file() {
            &helper
        } else {
            job.exe
        },
        env: job.env,
    };
    let said = sys
        .run("whoami", &["/user", "/fo", "csv", "/nh"], None)
        .map_err(|e| format!("whoami: {e}"))?
        .stdout;
    let sid = text::sid(&said).ok_or("whoami did not say who the user is")?;
    let start = Iso::from_millis(now_ms()).unwrap_or(Iso::EPOCH).to_string();
    let file = data_dir(env)
        .map_err(|e| e.to_string())?
        .join("schedule.xml");
    // Task Scheduler reads UTF-16 with its mark, whatever is in the path.
    let definition: Vec<u8> = std::iter::once(0xFEFF)
        .chain(text::windows_task(job, sid, &start).encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    write(&file, definition)?;
    let path = file.to_string_lossy();
    let args = ["/Create", "/TN", text::WINDOWS_TASK, "/XML", &path, "/F"];
    let made = tool(sys, "schtasks", &args, None);
    let _ = fs::remove_file(&file);
    made?;
    let _ = delete_task(sys, text::WINDOWS_OLD_TASK);
    Ok(Method::TaskScheduler)
}

/// `Ok(true)` when something was installed and is now gone.
pub fn remove(sys: &dyn System, env: Env, platform: Platform) -> Result<bool> {
    match platform {
        Platform::Linux => {
            let systemd = remove_systemd(sys, env)?;
            // The timer was the schedule: a crontab that cannot be read holds no second one.
            match remove_cron(sys) {
                Err(why) if !systemd => Err(why),
                cron => Ok(systemd | cron.unwrap_or(false)),
            }
        }
        Platform::MacOs => remove_launchd(sys, env),
        Platform::Windows => {
            let old = delete_task(sys, text::WINDOWS_OLD_TASK).is_ok();
            match delete_task(sys, text::WINDOWS_TASK) {
                // Refused, and not because there is none.
                Err(why) if installed(sys, env, platform) => Err(why),
                gone => Ok(gone.is_ok() | old),
            }
        }
    }
}

fn remove_systemd(sys: &dyn System, env: Env) -> Result<bool> {
    let name = format!("{}.timer", text::SYSTEMD_UNIT);
    let service = format!("{}.service", text::SYSTEMD_UNIT);
    let files: Vec<PathBuf> = unit_dirs(sys, env)?
        .iter()
        .flat_map(|dir| [dir.join(&name), dir.join(&service)])
        .collect();
    if !files.iter().any(|f| f.exists()) {
        return Ok(false);
    }
    let _ = tool(
        sys,
        "systemctl",
        &["--user", "disable", "--now", &name],
        None,
    );
    for file in &files {
        match fs::remove_file(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", file.display()));
            }
            _ => {}
        }
    }
    let _ = tool(sys, "systemctl", &["--user", "daemon-reload"], None);
    Ok(true)
}

fn remove_cron(sys: &dyn System) -> Result<bool> {
    if sys.run("crontab", &["-l"], None).is_err() {
        return Ok(false); // This system has no crontab.
    }
    let current = crontab(sys)?;
    if !text::has_cron(&current) {
        return Ok(false);
    }
    tool(sys, "crontab", &["-"], Some(&text::cron_remove(&current)))?;
    Ok(true)
}

fn remove_launchd(sys: &dyn System, env: Env) -> Result<bool> {
    let path = plist_path(env)?;
    if !path.exists() {
        return Ok(false);
    }
    let _ = tool(sys, "launchctl", &["unload", &path.to_string_lossy()], None);
    fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// systemd is asked only when the folders this terminal knows have none.
fn has_timer(sys: &dyn System, env: Env) -> bool {
    let timer = format!("{}.timer", text::SYSTEMD_UNIT);
    let in_any = |dirs: Vec<PathBuf>| dirs.iter().any(|dir| dir.join(&timer).exists());
    systemd_dirs(env).is_ok_and(in_any)
        || systemd_own_dir(sys).is_some_and(|dir| dir.join(&timer).exists())
}

pub fn state(sys: &dyn System, env: Env, platform: Platform) -> Schedule {
    if !installed(sys, env, platform) {
        Schedule::Missing
    } else if turned_off(sys, env, platform) {
        Schedule::TurnedOff
    } else {
        Schedule::On
    }
}

/// What is installed was turned off by the person, with the system's own tools. When the system
/// does not say, it is on.
pub fn turned_off(sys: &dyn System, env: Env, platform: Platform) -> bool {
    let said = |program: &str, args: &[&str]| {
        sys.run(program, args, None)
            .map(|ran| ran.stdout)
            .unwrap_or_default()
    };
    match platform {
        Platform::Linux if has_timer(sys, env) => {
            let timer = format!("{}.timer", text::SYSTEMD_UNIT);
            text::systemd_off(&said("systemctl", &["--user", "is-enabled", &timer]))
        }
        Platform::Linux => crontab(sys).is_ok_and(|c| text::cron_off(&c)),
        Platform::MacOs => {
            let domain = format!("gui/{}", said("id", &["-u"]).trim());
            text::launchd_off(&said("launchctl", &["print-disabled", &domain]))
        }
        Platform::Windows => {
            let args = ["/Query", "/TN", text::WINDOWS_TASK, "/XML"];
            text::windows_task_off(&said("schtasks", &args))
        }
    }
}

pub fn installed(sys: &dyn System, env: Env, platform: Platform) -> bool {
    match platform {
        Platform::Linux => has_timer(sys, env) || crontab(sys).is_ok_and(|c| text::has_cron(&c)),
        Platform::MacOs => plist_path(env).is_ok_and(|p| p.exists()),
        Platform::Windows => tool(
            sys,
            "schtasks",
            &["/Query", "/TN", text::WINDOWS_TASK],
            None,
        )
        .is_ok(),
    }
}
