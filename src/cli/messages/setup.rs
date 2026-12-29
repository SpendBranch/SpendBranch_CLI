//! What `setup`, `hooks` and the schedule say.
pub const NO_HOME: &str = "Cannot locate your home folder.";
pub const CODEX_TRUST: &str = "Open Codex and trust the hook under /hooks; Codex ignores new or changed hooks until they are reviewed.";
pub const HOME_NOT_CARRIED: &str = "Note: SPENDBRANCH_HOME is set here, but the agent starts the hook with its own environment. Set it there too if you use a custom data folder.";
pub const SETUP_NO_AGENT: &str = "No supported agent was found (Claude Code, Codex, Cursor or GitHub Copilot). Install one, then run `spendbranch setup` again.";
pub const SETUP_RECONNECT: &str = "This device was revoked, expired, or lost access; reconnecting.";
pub const SCHEDULER_REMOVED: &str = "Scheduled sync removed.";

pub const NO_GIT: &str = "Git was not found on this computer. Sessions are sent without their repository, and what is sent that way stays that way: install git.";
pub const PROXY_NOT_CARRIED: &str = "Note: a proxy is set in this terminal, but the schedule and the agents start the sync with their own environment. If this computer only reaches the internet through the proxy, set it there too.";

pub fn hook_file_problem(file: &str, layout: bool) -> String {
    if layout {
        format!(
            "File {file} does not have the layout the agent documents for hooks; nothing was changed."
        )
    } else {
        format!("File {file} is not valid JSON; nothing was changed.")
    }
}

pub fn hook_installed(agent: &str, file: &str) -> String {
    format!("Installed the {agent} hook in {file}.")
}

pub fn hook_already(agent: &str) -> String {
    format!("The {agent} hook is already installed.")
}

pub fn hook_removed(agent: &str, file: &str) -> String {
    format!("Removed the {agent} hook from {file}.")
}

pub fn hook_not_forgotten(arg: &str) -> String {
    format!(
        "This could not be saved here, so a later sync may install the hook again: run `spendbranch hooks uninstall {arg}` again."
    )
}

pub fn hook_absent(agent: &str) -> String {
    format!("The {agent} hook was not installed.")
}

pub fn hook_hint(agent: &str, arg: &str) -> String {
    format!(
        "The {agent} hook is not installed: run `spendbranch hooks install {arg}` so the usage is sent when a session ends."
    )
}

pub fn setup_server_differs(saved: &str, wanted: &str) -> String {
    format!(
        "This device is connected to {saved}. To switch to {wanted}, run `spendbranch setup --relogin --server {wanted}`."
    )
}

pub fn setup_already(organization: &str) -> String {
    format!("Already connected to \"{organization}\". Use --relogin to switch.")
}

/// The fields on one line: how many, and where the whole list is.
pub fn fields_line(agent: &str, arg: &str, fields: &[&str]) -> String {
    format!(
        "Reads {} fields from {agent} sessions, all on the company's list (`spendbranch enable {arg}` names them).",
        fields.len()
    )
}

pub fn schedule_every(method: &str) -> String {
    format!(
        "every {} minutes and at login ({method})",
        crate::scheduler::INTERVAL_MIN
    )
}

pub const SETUP_SYNC_LATER: &str = "The scheduled sync tries again by itself.";
pub const SETUP_SYNC_YOURSELF: &str =
    "There is no scheduled sync here: run `spendbranch sync` in a while.";
pub const NO_SCHEDULE: &str = "No scheduled sync: run `spendbranch setup`. Where this system cannot schedule it, run `spendbranch sync` yourself.";
pub const SETUP_READY: &str = "Ready. Run `spendbranch status` anytime.";
pub const SETUP_PROBLEMS: &str =
    "Finished with problems: see the marks above, then run `spendbranch status`.";

pub fn scheduler_failed(why: &str) -> String {
    format!("Scheduled sync: not installed ({why}). Hooks still send usage when a session ends.")
}

pub fn scheduler_not_removed(why: &str) -> String {
    format!("Could not remove the scheduled sync: {why}")
}
