//! The files and command lines that make the system run `spendbranch sync` every 30 minutes
//! and at login. Pure: text only; `infra::scheduler` writes the files and runs the tools.

/// How often the system runs `sync`, in minutes. Every format below is built from it.
pub const INTERVAL_MIN: u32 = 30;
pub const SYSTEMD_UNIT: &str = "spendbranch-sync";
pub const LAUNCHD_LABEL: &str = "com.spendbranch.sync";
pub const WINDOWS_TASK: &str = "SpendBranchSync";
/// A second task that versions before 0.3.0 made: only ever removed.
pub const WINDOWS_OLD_TASK: &str = "SpendBranchSyncLogon";
/// Marks the crontab lines that are ours, so only they are replaced or removed.
pub const CRON_TAG: &str = "# spendbranch-sync";

/// What to run: the executable, and the variables it needs that the person's shell sets and the
/// system does not (the data folder and the agents' folders, when they are not the usual ones).
pub struct Job<'a> {
    pub exe: &'a str,
    pub env: &'a [(&'static str, String)],
}

/// The path to write into hooks and schedules for the running executable. Homebrew keeps each
/// version in `<prefix>/Cellar/<name>/<version>/` and deletes it on upgrade, but keeps
/// `<prefix>/opt/<name>/` pointing at the current one: a path inside a version folder becomes
/// the same path under `opt`. Any other path is returned as it is.
pub fn stable_exe(path: &str) -> String {
    let Some((prefix, tail)) = path.rsplit_once("/Cellar/") else {
        return path.to_owned();
    };
    let mut parts = tail.splitn(3, '/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(name), Some(version), Some(rest))
            if !name.is_empty() && !version.is_empty() && !rest.is_empty() =>
        {
            format!("{prefix}/opt/{name}/{rest}")
        }
        _ => path.to_owned(),
    }
}

fn posix(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Text that can go into a unit, a crontab line, a scheduled task or a hook command as it is:
/// no line break or NUL (each would start a line of its own: another command), and on Windows
/// none of `"`, `%`, `$` or `` ` `` (cmd, Task Scheduler and Git Bash expand them, and the same
/// command line goes to all three).
pub fn fits_a_command(text: &str, windows: bool) -> bool {
    !text.contains(['\n', '\r', '\0']) && !(windows && text.contains(['"', '%', '$', '`']))
}

/// systemd: inside double quotes, `\` and `"` are escaped and `%` is doubled (a specifier
/// everywhere). `$` stays as it is: neither the program's path in `ExecStart=` nor `Environment=`
/// expands variables, so a doubled `$` would stay doubled and name another folder.
fn systemd(text: &str) -> String {
    let body = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{body}\"")
}

pub fn systemd_service(job: &Job) -> String {
    let mut out = format!(
        "[Unit]\nDescription=SpendBranch usage sync\n\n[Service]\nType=oneshot\nExecStart={} sync\n",
        systemd(job.exe)
    );
    for (name, value) in job.env {
        out.push_str(&format!(
            "Environment={}\n",
            systemd(&format!("{name}={value}"))
        ));
    }
    out
}

pub fn systemd_timer() -> String {
    format!(
        "[Unit]\nDescription=Run the SpendBranch sync every {INTERVAL_MIN} minutes and at login\n\n[Timer]\nOnStartupSec=2min\nOnUnitActiveSec={INTERVAL_MIN}min\nRandomizedDelaySec=60\n\n[Install]\nWantedBy=timers.target\n"
    )
}

/// The crontab with our lines replaced (or added) and everything else untouched.
pub fn cron_merge(existing: &str, job: &Job) -> String {
    let mut out = cron_remove(existing);
    let env: String = job
        .env
        .iter()
        .map(|(name, value)| format!("{name}={} ", posix(value)))
        .collect();
    // `%` ends a command in cron: it must be escaped.
    let run = format!("{env}{} sync >/dev/null 2>&1", posix(job.exe)).replace('%', "\\%");
    for when in [format!("*/{INTERVAL_MIN} * * * *"), "@reboot".to_owned()] {
        out.push_str(&format!("{when} {run} {CRON_TAG}\n"));
    }
    out
}

/// The crontab without our lines.
pub fn cron_remove(existing: &str) -> String {
    existing
        .lines()
        .filter(|l| !l.trim_end().ends_with(CRON_TAG))
        .map(|l| format!("{l}\n"))
        .collect()
}

pub fn has_cron(existing: &str) -> bool {
    existing.lines().any(|l| l.trim_end().ends_with(CRON_TAG))
}

/// The schedule as `status` shows it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Schedule {
    On,
    /// Installed, and turned off with the system's own tools.
    TurnedOff,
    Missing,
}

/// Every crontab line of ours is commented out: the person turned the schedule off.
pub fn cron_off(existing: &str) -> bool {
    has_cron(existing)
        && existing
            .lines()
            .filter(|l| l.trim_end().ends_with(CRON_TAG))
            .all(|l| l.trim_start().starts_with('#'))
}

/// `systemctl is-enabled` said that the person turned the timer off.
pub fn systemd_off(said: &str) -> bool {
    matches!(said.trim(), "disabled" | "masked")
}

/// `launchctl print-disabled` lists the agent as disabled (`=> true` before macOS 13).
pub fn launchd_off(said: &str) -> bool {
    let name = format!("\"{LAUNCHD_LABEL}\"");
    said.lines()
        .filter_map(|l| l.trim().strip_prefix(&name)?.trim().strip_prefix("=>"))
        .any(|state| matches!(state.trim(), "disabled" | "true"))
}

/// The task as `schtasks /Query /XML` prints it: the task, or one of its triggers, is disabled.
/// We never write that.
pub fn windows_task_off(said: &str) -> bool {
    said.contains("<Enabled>false</Enabled>")
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn launchd_plist(job: &Job) -> String {
    let secs = INTERVAL_MIN * 60;
    let vars: String = job
        .env
        .iter()
        .map(|(name, value)| {
            format!(
                "    <key>{name}</key>\n    <string>{}</string>\n",
                xml(value)
            )
        })
        .collect();
    let env = if vars.is_empty() {
        String::new()
    } else {
        format!("  <key>EnvironmentVariables</key>\n  <dict>\n{vars}  </dict>\n")
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key>\n  <string>{LAUNCHD_LABEL}</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>{}</string>\n    <string>sync</string>\n  </array>\n  <key>StartInterval</key>\n  <integer>{secs}</integer>\n  <key>RunAtLoad</key>\n  <true/>\n{env}</dict>\n</plist>\n",
        xml(job.exe)
    )
}

/// The program next to `exe` that runs it without a window (src/bin/spendbranchw.rs).
pub const WINDOWS_HELPER: &str = "spendbranchw.exe";

/// Where `WINDOWS_HELPER` is for a program installed as `exe`. Text, so it reads the same on any
/// system.
pub fn windows_helper(exe: &str) -> String {
    let dir = exe.rfind(['\\', '/']).map_or(0, |at| at + 1);
    format!("{}{WINDOWS_HELPER}", &exe[..dir])
}

/// The Task Scheduler definition: every 30 minutes from `start`, and when this user (`sid`)
/// logs on. Written as XML because `schtasks /SC ONLOGON` means any user, and that needs an
/// administrator.
pub fn windows_task(job: &Job, sid: &str, start: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <TimeTrigger><Repetition><Interval>PT{INTERVAL_MIN}M</Interval></Repetition><StartBoundary>{start}</StartBoundary></TimeTrigger>
    <LogonTrigger><UserId>{sid}</UserId></LogonTrigger>
  </Triggers>
  <Principals>
    <Principal><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType></Principal>
  </Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
  </Settings>
  <Actions>
    <Exec><Command>{}</Command><Arguments>sync</Arguments></Exec>
  </Actions>
</Task>
"#,
        xml(job.exe)
    )
}

/// The user's SID in what `whoami /user` prints.
pub fn sid(said: &str) -> Option<&str> {
    said.split(['"', ',', ' ', '\r', '\n'])
        .find(|word| word.starts_with("S-1-") && word.len() > 4)
}
