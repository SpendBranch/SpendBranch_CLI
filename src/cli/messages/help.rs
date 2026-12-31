//! What the help and the start screen say.

pub const TAGLINE: &str = "· usage metadata for your organization";
pub const PRIVACY: [&str; 3] = [
    "Sends only company-authorized metadata: IDs, times, model, token counts, speed,",
    "inference region, normalized repository, branch, and who pays and how.",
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
        about: &[
            "Revokes this device on the server, deletes its local credentials",
            "and removes the scheduled sync.",
        ],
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
