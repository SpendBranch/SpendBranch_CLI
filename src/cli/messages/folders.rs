//! What `projects` and the question about folders say.
use super::count;
use crate::sources::folders::{Mode, Rule};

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

/// The way out keeps the mode of the list: `except` offered to who has an `only` list would
/// collect more than they chose.
pub fn folder_under_listed(path: &str, mode: Mode) -> String {
    let mode = if mode == Mode::Only { "only" } else { "except" };
    format!(
        "{path} is inside a listed folder, which covers everything under it, so nothing changed. Name the whole list again with `spendbranch projects {mode} <folder>...`."
    )
}

pub fn left_the_buffer(n: u64) -> String {
    let was = if n == 1 { "was" } else { "were" };
    format!(
        "{} that {was} waiting to upload {was} discarded.",
        count(n, "item")
    )
}
