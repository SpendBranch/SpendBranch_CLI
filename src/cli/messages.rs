//! Every user-facing text lives here, in English. Pure: no I/O.
use crate::sources::folders::{Mode, Rule};

pub const NOT_CONNECTED: &str =
    "This device is not connected to an organization. Run `spendbranch setup`.";
pub const ALREADY_DISCONNECTED: &str = "This device was already disconnected.";
pub const SYNC_RUNNING: &str = "Another `spendbranch sync` is running on this device.";

pub const USAGE_SETUP: &str = "Usage: spendbranch setup [--server URL] [--source claude-code|codex|cursor|copilot] [--relogin]";
pub const USAGE_ENABLE: &str = "Usage: spendbranch enable <claude-code|codex|cursor|copilot>";
pub const USAGE_DISABLE: &str = "Usage: spendbranch disable <claude-code|codex|cursor|copilot>";
pub const USAGE_HOOKS: &str = "Usage: spendbranch hooks install claude-code | spendbranch hooks uninstall claude-code | spendbranch hooks install codex | spendbranch hooks uninstall codex";
pub const USAGE_OTEL: &str = "Usage: spendbranch otel claude-code";
pub const OTEL_CODEX_REFUSED: &str = "Codex is not collected through OpenTelemetry: its telemetry lacks response IDs, so duplicate counting cannot be prevented. Use `spendbranch hooks install codex`.";

// --- help and the start screen ------------------------------------------------------

pub const TAGLINE: &str = "· usage metadata for your organization";
pub const PRIVACY: [&str; 3] = [
    "Sends only company-authorized metadata: IDs, model, token counts, speed,",
    "inference region, normalized repository, branch, and the account that pays.",
    "Prompts, responses, code, and paths never leave the device.",
];

/// The grouped command list: (group, note, [(command, what it does)]). Order = order of use.
pub type Group = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);
pub const HELP_GROUPS: [Group; 4] = [
    (
        "GET STARTED",
        "",
        &[
            ("setup", "connect this device, find agents, install hooks"),
            ("projects", "choose which folders are collected"),
            ("status", "what is connected and what is waiting"),
        ],
    ),
    (
        "AGENTS",
        "<agent> = claude-code | codex | cursor | copilot",
        &[
            ("enable <agent>", "start reading this agent's sessions"),
            ("disable <agent>", "pause: drop what waits to upload"),
            (
                "hooks install <agent>",
                "claude-code or codex: send when a session ends",
            ),
            (
                "hooks uninstall <agent>",
                "claude-code or codex: remove it, others untouched",
            ),
        ],
    ),
    (
        "ACCOUNT",
        "",
        &[
            ("login [--server URL]", "connect to your organization"),
            ("logout", "revoke this device, delete credentials"),
            ("update", "install the newest version"),
            ("uninstall [--yes]", "remove SpendBranch from this computer"),
        ],
    ),
    (
        "ADVANCED",
        "",
        &[
            ("sync", "read and upload now (hooks do this)"),
            ("otel claude-code", "write its OpenTelemetry settings"),
            (
                "relay [--port N]",
                "filter OpenTelemetry locally and forward it",
            ),
        ],
    ),
];

/// `spendbranch <name> --help`: what follows the name, what it does, its options.
pub struct CommandHelp {
    pub name: &'static str,
    pub usage: &'static str,
    pub about: &'static [&'static str],
    pub options: &'static [(&'static str, &'static str)],
}

const AGENT_ARG: (&str, &str) = ("<agent>", "claude-code | codex | cursor | copilot");
/// The others have no hooks: the schedule collects them.
const HOOK_AGENT_ARG: (&str, &str) = ("<agent>", "claude-code | codex");

pub const COMMAND_HELP: [CommandHelp; 13] = [
    CommandHelp {
        name: "setup",
        usage: "[--server URL] [--source AGENT] [--relogin]",
        about: &[
            "Connects this device, finds Claude Code, Codex, Cursor and Copilot,",
            "installs hooks where supported, schedules a sync and runs the first one.",
            "Safe to run again.",
        ],
        options: &[
            (
                "--server URL",
                "the SpendBranch server (or SPENDBRANCH_SERVER)",
            ),
            (
                "--source AGENT",
                "only this agent: claude-code|codex|cursor|copilot",
            ),
            ("--relogin", "connect again, even if already connected"),
        ],
    },
    CommandHelp {
        name: "projects",
        usage: "[only|except|include|exclude <folder>... | all]",
        about: &[
            "Chooses which folders on this computer are collected. A folder covers",
            "everything inside it. The choice stays here: your organization is not told.",
        ],
        options: &[
            ("only <folder>", "collect only these"),
            ("except <folder>", "collect everything but these"),
            ("include <folder>", "start collecting this one"),
            ("exclude <folder>", "stop collecting this one"),
            ("all", "collect every folder"),
        ],
    },
    CommandHelp {
        name: "login",
        usage: "[--server URL]",
        about: &[
            "Connects this device to your organization: you approve a code in the",
            "browser, and the device key is kept in the system keychain. On a terminal",
            "the steps of `setup` follow.",
        ],
        options: &[(
            "--server URL",
            "the SpendBranch server (or SPENDBRANCH_SERVER)",
        )],
    },
    CommandHelp {
        name: "status",
        usage: "",
        about: &[
            "Shows the organization, this device, each agent, the folders collected",
            "and what waits to upload. The local part shows even without the server.",
        ],
        options: &[],
    },
    CommandHelp {
        name: "sync",
        usage: "[--dry-run] [--path <file>]",
        about: &[
            "Reads the agents that are turned on and uploads their usage now.",
            "Hooks and the schedule run this for you.",
        ],
        options: &[
            ("--dry-run", "show what would be uploaded, send nothing"),
            ("--path <file>", "also read one transcript kept elsewhere"),
        ],
    },
    CommandHelp {
        name: "enable",
        usage: "<agent>",
        about: &["Starts reading this agent's sessions on this device."],
        options: &[AGENT_ARG],
    },
    CommandHelp {
        name: "disable",
        usage: "<agent>",
        about: &[
            "Pauses this agent: what was waiting to upload is discarded, and what you",
            "do while it is off is never read. `enable` starts from that moment.",
        ],
        options: &[AGENT_ARG],
    },
    CommandHelp {
        name: "hooks",
        usage: "install|uninstall <agent>",
        about: &[
            "Adds or removes the session-end hook in the agent's own settings,",
            "leaving its other hooks untouched. Cursor and Copilot have none: the",
            "scheduled sync collects them.",
        ],
        options: &[HOOK_AGENT_ARG],
    },
    CommandHelp {
        name: "otel",
        usage: "claude-code",
        about: &[
            "Writes the OpenTelemetry settings that point Claude Code at the local",
            "relay. The other agents are collected from their own files.",
        ],
        options: &[],
    },
    CommandHelp {
        name: "relay",
        usage: "[--port N]",
        about: &[
            "Receives the agent's OpenTelemetry on this machine, keeps only the",
            "authorized fields and forwards them. Runs until Ctrl+C.",
        ],
        options: &[("--port N", "listen here (default: the port `otel` chose)")],
    },
    CommandHelp {
        name: "logout",
        usage: "",
        about: &["Revokes this device on the server and deletes its local credentials."],
        options: &[],
    },
    CommandHelp {
        name: "update",
        usage: "",
        about: &[
            "Installs the newest version in place of this one, after checking its",
            "SHA-256. The connection, the hooks and the schedule stay as they are.",
        ],
        options: &[],
    },
    CommandHelp {
        name: "uninstall",
        usage: "[--yes]",
        about: &[
            "Removes SpendBranch from this computer: disconnects the device, removes",
            "the agent hooks, the scheduled sync, the PATH lines the installer added,",
            "the data folder and the program. Other hooks and settings stay.",
        ],
        options: &[("--yes", "do not ask first (for scripts)")],
    },
];

pub fn command_help(name: &str) -> Option<&'static CommandHelp> {
    COMMAND_HELP.iter().find(|h| h.name == name)
}

pub fn unknown_command(name: &str) -> String {
    format!("unknown command '{name}'")
}

pub const HOME_NOT_CONNECTED: &str = "Not connected";
pub const HOME_START: &str = "Start here";
pub const HOME_SETUP_WHAT: &str = "connects, finds agents, adds hooks";
pub const HOME_PRIVACY: [&str; 3] = [
    "Privacy",
    "Only company-authorized metadata.",
    "Prompts and code never leave.",
];
pub const HOME_CONNECTED: &str = "this device is connected";
pub const HOME_UNREADABLE: &str = "Could not read the local state";

use crate::api::{ApiFailure, is_plain_code};

pub fn failure_message(code: &str) -> String {
    match code {
        "NETWORK" => "Could not reach the server. Check your network and server address (--server).".into(),
        "UNAUTHENTICATED" => "This device was revoked, expired, or lost access. Run `spendbranch setup`.".into(),
        "COLLECTION_NOT_AUTHORIZED" => "The company has not authorized collection. Ask the organization owner.".into(),
        "FIELDS_NOT_AUTHORIZED" => "The company authorized a different field list for this source. Ask the owner to renew authorization.".into(),
        "PLAN_REQUIRED" => "The organization has no active plan.".into(),
        "FORBIDDEN" => "Your role does not allow collection. Ask an organization admin for the developer role.".into(),
        "RATE_LIMITED" => "The server requested a pause (rate limit).".into(),
        "CLOCK_SKEW" => "Your computer's clock is out of step with the server's. Fix the date and time, then try again.".into(),
        "BEFORE_COLLECTION_WINDOW" => "Events are from before the collection window.".into(),
        "SESSION_OWNED" => "This session already belongs to another member. Only the person who ran it can send its usage.".into(),
        "INTERNAL" => "The server failed to receive the data.".into(),
        "VALIDATION_FAILED" => "The server refused the data as out of contract. Run `spendbranch update`; if it keeps happening, report it.".into(),
        "PAYLOAD_TOO_LARGE" => "The data sent was too large for the server.".into(),
        "UNSUPPORTED_MEDIA_TYPE" => "The server did not accept the upload format. A proxy in between may be changing requests; check the server address (--server).".into(),
        "UNAVAILABLE" => "The server is temporarily unavailable. Try again later.".into(),
        other if is_plain_code(other) => format!("The server rejected the request ({other})."),
        _ => "The server rejected the request.".into(),
    }
}

/// The text for a failed call. A clock problem says how far off the clock is, when the server told us.
pub fn failure_text(failure: &ApiFailure, local_now_ms: i64) -> String {
    match (failure.code.as_str(), failure.server_time_ms) {
        ("CLOCK_SKEW", Some(server)) => {
            let minutes = (local_now_ms - server) / 60_000;
            let side = if minutes >= 0 { "ahead of" } else { "behind" };
            format!(
                "Your computer's clock is about {} minutes {side} the server's. Fix the date and time, then try again.",
                minutes.abs()
            )
        }
        _ => failure_message(&failure.code),
    }
}

pub const BAD_STATUS: &str = "The server's status answer was not valid.";
pub const KEY_MISSING: &str = "The device key is missing or unreadable. Run `spendbranch setup` to connect this device again.";
pub const KEYCHAIN_CLOSED: &str = "The system keychain, where the key of this device is kept, is not available now. Nothing was lost: unlock it, or sign in to the desktop, and try again. If it is gone for good, run `spendbranch setup`.";
pub const KEY_IN_FILE: &str = "No system keychain was found: the device key is kept in a file in the data folder (less safe).";
pub const LOGIN_BAD_PAIRING: &str = "The server's pairing answer was not valid (for example, a verification address on another domain); sign-in was stopped.";
pub const LOGIN_DENIED: &str = "Sign-in was denied in the browser, or your role does not allow collection, or the company has not authorized collection.";
pub const LOGIN_EXPIRED: &str = "The code expired before approval. Run `spendbranch setup` again. If the browser refused the approval, the company may not have authorized collection yet.";
pub const LOGIN_CANCELLED: &str = "Cancelled. This device was not connected.";
pub const LOGIN_LOCK_BUSY: &str = "The new access was approved, but another `spendbranch sync` kept running and it was not saved. Run `spendbranch setup` again after the sync ends.";
pub const OLD_DEVICE_NOT_REVOKED: &str = "The previous device could not be revoked on the server. Revoke it in \"My devices\" on the web.";
pub const BUFFER_DISCARDED: &str = "This is a different organization: the buffer from the previous one was discarded, and collection was turned off.";
/// After [`BUFFER_DISCARDED`], when nothing turns the agents on again by itself.
pub const ENABLE_AGAIN: &str = "Turn it on again with `spendbranch enable <agent>`.";
pub const LOGOUT_REVOKED: &str = "Device revoked on the server.";
pub const LOGOUT_ALREADY_REVOKED: &str =
    "The device was already revoked, expired, or without access.";
pub const LOGOUT_NOT_REVOKED: &str =
    "The device could not be revoked on the server. Revoke it in \"My devices\" on the web.";
pub const LOGOUT_LOCAL_DELETED: &str = "Local credentials deleted.";
pub const KEY_LEFT_IN_KEYCHAIN: &str = "the key is in the system keychain, which is not available now. Run `spendbranch logout` again when it is";
pub const DISABLED: &str = "Collection turned off. What was waiting to upload was discarded; turning it on again starts from that moment.";
pub const RELAY_FILTERED: &str =
    "a folder filter is set and OpenTelemetry does not say the folder (`spendbranch projects`)";
pub const RELAY_STATE_UNREADABLE: &str = "the local state could not be read";
pub const RELAY_RESTART: &str =
    "this device was connected to another server or organization; start the relay again";
pub const RELAY_PAUSED: &str =
    "collection of Claude Code is off (`spendbranch enable claude-code`)";
pub const INVALID_SERVER: &str = "Invalid server address";

pub fn ready(organization: &str) -> String {
    format!("Ready: this device collects for \"{organization}\".")
}

/// `agents`: the ones still on in a device that had logged out.
pub fn time_away(agents: &str) -> String {
    format!(
        "Still on from before: {agents}. What was done on this computer while it was logged out is sent too. To leave it out, answer no, run `spendbranch disable <agent>` and connect again."
    )
}

pub fn confirm_organization(organization: &str) -> String {
    format!(
        "This device will send usage metadata to \"{organization}\".\nIs that your organization? [y/N] "
    )
}

pub fn not_authorized(agent: &str) -> String {
    format!("The company has not authorized {agent} collection. Ask the organization owner.")
}

pub fn different_fields(agent: &str) -> String {
    format!(
        "The company authorized a different {agent} field list. Ask the owner to renew authorization."
    )
}

/// Files of an agent `sync` could not read: said every time, so the number is never taken for all.
pub fn files_not_read(agent: &str, n: u64) -> String {
    match n {
        1 => format!("{agent}: 1 file could not be read; its usage is missing, not zero."),
        n => format!("{agent}: {n} files could not be read; their usage is missing, not zero."),
    }
}

pub const NO_SOURCE_ON: &str =
    "No agent is turned on. Run `spendbranch setup`, or `spendbranch enable <agent>`.";
pub const BAD_INSTALLATION_ID: &str = "The installation id in the local state is not valid, so nothing can be sent. The buffer was kept. Run `spendbranch uninstall` and set up again, or report it.";
pub const SESSION_OWNED_STOP: &str = "A session in the buffer belongs to another member, so it was discarded and the upload stopped. Run `spendbranch status` to check that this device is still connected.";

/// `1 event`, `2 events`.
pub fn count(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// One line of the summary for a code and how many events it covers.
pub fn rejected_line(code: &str, n: u64) -> String {
    let events = count(n, "event");
    match code {
        "CLOCK_SKEW_EXPIRED" => {
            let items = count(n, "item");
            format!("{items} dropped: dated ahead of the server")
        }
        "INVALID_LOCAL" => format!("{events} dropped: did not pass the local check"),
        "VALIDATION_FAILED" => {
            format!("{events} dropped: refused by the server as out of contract")
        }
        "BEFORE_COLLECTION_WINDOW" => {
            format!("{events} dropped: from before the collection window")
        }
        other => format!(
            "{events} rejected by the server: {}",
            failure_message(other)
        ),
    }
}

/// What is dropped one at a time, while it goes on.
pub fn dropped_so_far(n: u64) -> String {
    let items = count(n, "item");
    format!("Dropped {items} so far: refused by the server as out of contract.")
}

pub fn uploaded(n: u64) -> String {
    format!("Uploaded {}.", count(n, "usage event"))
}

pub fn remain_buffered(n: u64) -> String {
    let remain = if n == 1 { "remains" } else { "remain" };
    format!("{} {remain} buffered", count(n, "item"))
}

pub fn held(agent: &str, n: u64) -> String {
    let (items, stay) = (
        count(n, &format!("{agent} item")),
        if n == 1 { "stays" } else { "stay" },
    );
    format!("{items} {stay} in the buffer: the company has not authorized {agent} collection.")
}

pub fn stuck_items(n: u64) -> String {
    let keep = if n == 1 { "keeps" } else { "keep" };
    format!("{} {keep} failing on the server", count(n, "item"))
}

/// Items the server failed on (5xx) again and again, even alone: they are kept, never dropped.
pub fn stuck_line(n: u64) -> String {
    format!(
        "{}: kept in the buffer and tried again on the next upload.",
        stuck_items(n)
    )
}

// --- update ---------------------------------------------------------------------------

pub const UPDATE_CHECKING: &str = "looking for the newest version";
pub const UPDATE_VERIFIED: &str = "checksum verified (SHA-256)";
pub const UPDATE_BAD_CHECKSUM: &str = "the download does not match its checksum";

pub fn update_not_checked(why: &str) -> String {
    format!("Could not look for a new version: {why}. Try again later.")
}

pub fn update_not_needed(current: &str) -> String {
    format!("spendbranch {current} is the newest version.")
}

pub fn update_stopped(why: &str) -> String {
    format!("{why}; nothing was changed")
}

pub fn updated(place: &str, new: &str, old: &str) -> String {
    format!("{place} · {new} (was {old})")
}

pub fn update_available(new: &str) -> String {
    format!("{new} is available: run `spendbranch update`")
}

// --- folders --------------------------------------------------------------------------

pub const USAGE_PROJECTS: &str =
    "Usage: spendbranch projects [only|except|include|exclude <folder>... | all]";
pub const FOLDERS_CHOOSE: &str = "Which folders should SpendBranch collect from?";
pub const FOLDERS_OPTIONS: [&str; 2] = [
    "  1  only the folders you list (best if you also do personal work here)",
    "  2  everything except the folders you list",
];
pub const FOLDERS_ASK: &str = "1, 2, or Enter to collect everything: ";
pub const FOLDERS_TYPE: &str = "One folder per line; an empty line ends.";
pub const FOLDER_PROMPT: &str = "Folder: ";
pub const FOLDERS_NEED_ONE: &str = "Name at least one folder.";
pub const FOLDERS_NOT_ASKED: &str =
    "Not asked: every folder is collected. Choose with `spendbranch projects`.";
pub const FOLDERS_CHANGE: &str = "Change it anytime with `spendbranch projects`.";

pub fn no_such_folder(path: &str) -> String {
    format!("No such folder: {path}")
}

/// The rule in a few words, without naming any folder.
pub fn folders_summary(rule: &Rule) -> String {
    let n = rule.folders.len();
    let folders = count(n as u64, "folder");
    match rule.mode {
        Mode::All => "all folders".into(),
        Mode::Only if n == 0 => "no folder: nothing is collected".into(),
        Mode::Only => format!("only {folders}"),
        Mode::Except => format!("all but {folders}"),
    }
}

/// `spendbranch projects`: the rule, its folders and how to change it.
pub fn projects_view(rule: &Rule) -> String {
    let mut lines = vec![
        match rule.mode {
            Mode::All => "Collecting from every folder.",
            Mode::Only if rule.folders.is_empty() => {
                "No folder is listed, so nothing is collected."
            }
            Mode::Only => "Collecting only from these folders and what is inside them:",
            Mode::Except => "Collecting from every folder except these and what is inside them:",
        }
        .to_owned(),
    ];
    lines.extend(rule.folders.iter().map(|f| format!("  {}", f.path)));
    lines.push(String::new());
    lines.push(match rule.mode {
        Mode::All => "Leave one out:      spendbranch projects exclude <folder>\nCollect only some:  spendbranch projects only <folder>...".into(),
        _ => "Add or remove one:  spendbranch projects include|exclude <folder>\nCollect everything: spendbranch projects all".into(),
    });
    lines.push("See what would go:  spendbranch sync --dry-run".into());
    lines.push("This stays on this computer: your organization is not told.".into());
    lines.join("\n")
}

/// The folder of Orca's worktrees is there and the rule does not reach it.
pub fn orca_left_out(path: &str) -> String {
    format!(
        "Orca keeps its worktrees in {path}, which is not collected.\nTo collect them:    spendbranch projects include \"{path}\""
    )
}

pub fn already_collected(path: &str) -> String {
    format!("{path} is already collected.")
}

pub fn already_left_out(path: &str) -> String {
    format!("{path} is already left out.")
}

pub fn folder_under_listed(path: &str) -> String {
    format!(
        "{path} is inside a listed folder, which covers everything under it, so nothing changed. Name the whole list again with `spendbranch projects only|except <folder>...`."
    )
}

pub fn left_the_buffer(n: u64) -> String {
    let was = if n == 1 { "was" } else { "were" };
    format!(
        "{} that {was} waiting to upload {was} discarded.",
        count(n, "item")
    )
}

// --- sync --path ---------------------------------------------------------------------

pub const IMPORT_KIND: &str = "`--path` takes a Claude Code transcript (`.jsonl`) or a Codex rollout (`rollout-*.jsonl`, or `.jsonl.zst` when archived).";

pub fn import_missing(path: &str) -> String {
    format!("{path}: no such file.")
}

pub fn import_off(agent: &str, arg: &str) -> String {
    format!(
        "{agent} is not on for this device, so {arg} files are not read. Turn it on first: spendbranch enable {arg}"
    )
}

pub fn import_unreadable(path: &str) -> String {
    format!("{path}: could not be read as this kind of file; nothing was imported.")
}

pub fn imported(path: &str, n: u64) -> String {
    let events = count(n, "usage event");
    format!(
        "{path}: {events} not sent before. Usage older than the window the company opened is not sent."
    )
}

// --- sync --dry-run -------------------------------------------------------------------

pub const DRY_RUN: &str = "Dry run: nothing is sent and nothing is saved. Each line that starts with `{` is the body of one upload, as `sync` would send it now.";
pub const DRY_RUN_NO_AUTHORIZATION: &str = "What the company authorizes is not saved here yet: shown as if every agent that is on were authorized.";

pub fn dry_run_authorization(age: &str) -> String {
    format!("What the company authorizes: the server's answer from {age}.")
}

pub fn dry_run_held(agent: &str, n: u64) -> String {
    let (events, stay) = (count(n, "event"), if n == 1 { "stays" } else { "stay" });
    format!("{events} of {agent} {stay} here: the company has not authorized it.")
}

pub fn dry_run_dropped(code: &str, n: u64) -> String {
    let why = match code {
        "BEFORE_COLLECTION_WINDOW" => "from before the collection window",
        _ => "not past the local check",
    };
    format!("{} would be dropped: {why}.", count(n, "event"))
}

pub fn dry_run_end(uploads: u64, events: u64) -> String {
    if uploads == 0 {
        "Nothing was sent: there is nothing to send now.".into()
    } else {
        let (events, uploads) = (count(events, "event"), count(uploads, "upload"));
        format!("Nothing was sent. `sync` would send {events} in {uploads}.")
    }
}

// --- hooks, scheduler, setup ----------------------------------------------------------

pub const NO_HOME: &str = "Cannot locate your home folder.";
pub const CODEX_TRUST: &str = "Open Codex and trust the hook under /hooks; Codex ignores new or changed hooks until they are reviewed.";
pub const HOME_NOT_CARRIED: &str = "Note: SPENDBRANCH_HOME is set here, but the agent starts the hook with its own environment. Set it there too if you use a custom data folder.";
pub const SETUP_NO_AGENT: &str = "No supported agent was found (Claude Code, Codex, Cursor or GitHub Copilot). Install one, then run `spendbranch setup` again.";
pub const SETUP_RECONNECT: &str = "This device was revoked, expired, or lost access; reconnecting.";
pub const SCHEDULER_REMOVED: &str = "Scheduled sync removed.";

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
pub const SETUP_READY: &str = "Ready. Run `spendbranch status` anytime.";
pub const SETUP_PROBLEMS: &str =
    "Finished with problems: see the marks above, then run `spendbranch status`.";

pub fn scheduler_failed(why: &str) -> String {
    format!("Scheduled sync: not installed ({why}). Hooks still send usage when a session ends.")
}

pub fn scheduler_not_removed(why: &str) -> String {
    format!("Could not remove the scheduled sync: {why}")
}

// --- uninstall ------------------------------------------------------------------------

pub const UNINSTALL_WHAT: &str = "uninstall";
pub const UNINSTALL_ASK: &str = "This removes SpendBranch from this computer: it disconnects the device and\nremoves the agent hooks, the scheduled sync, the PATH lines, the data folder\nand the program.\n\nContinue? [y/N] ";
pub const UNINSTALL_CANCELLED: &str = "Cancelled. Nothing was removed.";
pub const UNINSTALL_NEEDS_YES: &str =
    "Not a terminal: run `spendbranch uninstall --yes` to remove SpendBranch without a question.";
pub const UNINSTALL_DONE: &str = "SpendBranch was removed from this computer.";
pub const UNINSTALL_KEPT: &str = "kept until the hook above is removed";
pub const UNINSTALL_FIX_HOOK: &str = "A hook may still start the program, so it was kept. Fix the file named above,\nthen run `spendbranch uninstall` again.";
pub const UNINSTALL_PARTIAL: &str =
    "SpendBranch was removed, except what the marked lines above say is left.";

pub const UNINSTALL_REVOKING: &str = "revoking this device on the server";
pub const UNINSTALL_REVOKED: &str = "device revoked on the server";
pub const UNINSTALL_ALREADY_REVOKED: &str = "the device was already revoked or expired";
pub const UNINSTALL_NOT_REVOKED: &str =
    "the server could not revoke it: revoke the device in \"My devices\" on the web";
pub const UNINSTALL_NOT_CONNECTED: &str = "this device was not connected";
pub const UNINSTALL_NO_HOOKS: &str = "none were installed";
pub const UNINSTALL_SCHEDULE_REMOVED: &str = "the sync every 30 minutes and at login is gone";
pub const UNINSTALL_NO_SCHEDULE: &str = "none was installed";
pub const UNINSTALL_NOTHING: &str = "nothing to remove";
pub const UNINSTALL_HOMEBREW: &str = "installed by Homebrew: run `brew uninstall spendbranch`";

pub fn uninstall_key_kept(why: &str) -> String {
    format!("the stored key could not be deleted: {why}")
}

pub fn uninstall_hooks_removed(agents: &str) -> String {
    format!("removed from {agents}")
}

pub fn uninstall_path_files(files: &str) -> String {
    format!("removed the line from {files}")
}

pub fn uninstall_path_entry(dir: &str) -> String {
    format!("removed {dir} from your user Path")
}

pub fn uninstall_deleted(path: &str) -> String {
    format!("deleted {path}")
}

pub fn uninstall_data_not_ours(dir: &str) -> String {
    format!("left {dir} as it is: SPENDBRANCH_HOME is not a folder named spendbranch")
}

pub fn uninstall_failed(what: &str, why: &str) -> String {
    format!("{what}: {why}")
}

// --- otel and relay -------------------------------------------------------------------

pub const OTEL_WARNING: &str = "Do not turn on OTEL_LOG_USER_PROMPTS, OTEL_LOG_TOOL_DETAILS or OTEL_LOG_RAW_API_BODIES. OpenTelemetry carries no history: `spendbranch sync` stays the source of the final numbers.";

pub const EXE_PATH_UNSAFE: &str = "The path of this program or SPENDBRANCH_HOME has a line break or a character the system would expand (on Windows: \" % $ `). Move it to a plain path and run this again.";

pub const CODEX_PATH: &str = "On Windows, Codex cannot run a hook from a path with `&`, `^`, `@` or parentheses, so it was not installed. The scheduled sync still collects Codex. To have the hook too, install in another folder (SPENDBRANCH_INSTALL_DIR).";

pub const NO_SERVER: &str = "This computer does not know your SpendBranch address yet. Copy the command from\n\"My devices\" on the web, or run:\n  spendbranch setup --server https://<your SpendBranch address>";

pub const MEMBER_UNKNOWN: &str = "Member: unknown (the server did not say who). Whoever approved the code may not be you: answer yes only if you just approved it yourself.";

pub const RELAY_NEEDS_OTEL: &str = "Run `spendbranch otel claude-code` first: it picks the port and the token the relay checks, and writes them where Claude Code reads them.";

pub fn data_outside_profile(dir: &str) -> String {
    format!(
        "The data folder {dir} is outside your user profile, where other users of this computer may be able to read or change it, so it is not used. If this computer was connected from there, run `spendbranch logout` first. Then set SPENDBRANCH_HOME to a folder inside your user profile, or clear it, and run `spendbranch setup`."
    )
}

pub const OTEL_AGENT_OFF: &str = "Collection of Claude Code is off on this computer. Turn it on with `spendbranch enable claude-code`, then run this again.";

pub fn otel_written(file: &str, windows: bool) -> String {
    let load = if windows {
        format!(
            "Get-Content -Raw '{}' | Invoke-Expression",
            file.replace('\'', "''")
        )
    } else {
        format!("source '{}'", file.replace('\'', "'\\''"))
    };
    format!(
        "Wrote {file}.\nLoad it in the terminal where you start Claude Code:\n  {load}\nand keep `spendbranch relay` running while you work. The file holds the relay's token, readable only by you: the relay signs nothing that comes without it. Running `otel` again picks a new port and token: restart a relay that is already running, and reload the file where you start Claude Code."
    )
}

pub fn relay_listening(port: u16, agent_port: u16, server: &str) -> String {
    let mut text = format!(
        "Relay listening on http://127.0.0.1:{port}{} and forwarding to {server}. Press Ctrl+C to stop.",
        crate::relay::PATH
    );
    if port != agent_port {
        text.push_str(&format!(
            "\n`spendbranch otel` gave the agent port {agent_port}: point its OTEL_EXPORTER_OTLP_LOGS_ENDPOINT at this port."
        ));
    }
    text
}

/// `agents` when the busy port is the one the agent sends to: whoever holds it gets the export.
pub fn relay_port_busy(port: u16, agents: bool, why: &str) -> String {
    if agents {
        format!(
            "Cannot listen on 127.0.0.1:{port}: {why}. Another program holds the port Claude Code sends to, and it receives what Claude Code exports. Stop it, or run `spendbranch otel claude-code` again for a new port and token and reload the file where you start Claude Code."
        )
    } else {
        format!("Cannot listen on 127.0.0.1:{port}: {why}. Pick another port with `--port`.")
    }
}

/// Dropped batches are said on the first and then on every 50th, so a long outage stays readable.
// `is_multiple_of` is Rust 1.90; the MSRV is 1.89.
#[allow(clippy::manual_is_multiple_of)]
pub fn report_drop(n: u64) -> bool {
    n == 1 || n % 50 == 0
}

pub fn relay_stopped(why: &str) -> String {
    format!("The relay stopped: {why}")
}

fn batches(n: u64) -> String {
    if n == 1 {
        "1 batch".into()
    } else {
        format!("{n} batches")
    }
}

/// Batches kept from leaving (see `Event::Held`), said at the same pace as lost ones.
pub fn relay_discarded(n: u64, why: &str) -> String {
    format!("Discarded {} so far: {why}", batches(n))
}

pub fn relay_dropped(n: u64, why: &str) -> String {
    format!("Dropped {} so far: {why}", batches(n))
}

/// Values of a known field that came in another shape (a negative counter, an id out of its
/// pattern): said with the same pace as dropped batches, as a count only.
pub fn relay_malformed(n: u64) -> String {
    let values = count(n, "malformed value");
    format!("Left out {values} so far: the agent's export may be broken.")
}
