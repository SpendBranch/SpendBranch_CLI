//! What `update` says.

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
