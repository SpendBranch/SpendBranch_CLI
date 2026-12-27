//! What `uninstall` says.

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
