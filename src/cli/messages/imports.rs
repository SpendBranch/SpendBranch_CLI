//! What `sync --path` and `sync --dry-run` say.
use super::count;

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
