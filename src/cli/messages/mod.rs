//! Every user-facing text lives here, in English. Pure: no I/O.
mod folders;
mod help;
mod imports;
mod relay;
mod setup;
mod uninstall;
mod update;

use crate::api::{ApiFailure, is_plain_code};

pub use folders::*;
pub use help::*;
pub use imports::*;
pub use relay::*;
pub use setup::*;
pub use uninstall::*;
pub use update::*;

pub const NOT_CONNECTED: &str =
    "This device is not connected to an organization. Run `spendbranch setup`.";
pub const ALREADY_DISCONNECTED: &str = "This device was already disconnected.";
pub const SYNC_RUNNING: &str =
    "Another `spendbranch sync` is running on this device. Run this again when it ends.";

pub const USAGE_SETUP: &str = "Usage: spendbranch setup [--server URL] [--source claude-code|codex|cursor|copilot] [--relogin]";
pub const USAGE_ENABLE: &str = "Usage: spendbranch enable <claude-code|codex|cursor|copilot>";
pub const USAGE_DISABLE: &str = "Usage: spendbranch disable <claude-code|codex|cursor|copilot>";
pub const USAGE_HOOKS: &str = "Usage: spendbranch hooks install claude-code | spendbranch hooks uninstall claude-code | spendbranch hooks install codex | spendbranch hooks uninstall codex";
pub const USAGE_OTEL: &str = "Usage: spendbranch otel claude-code";
pub const OTEL_CODEX_REFUSED: &str = "Codex is not collected through OpenTelemetry: its telemetry lacks response IDs, so duplicate counting cannot be prevented. Use `spendbranch hooks install codex`.";

pub fn last_try_failed(why: &str) -> String {
    format!("The last upload did not go through. {why}")
}

pub fn failure_message(code: &str) -> String {
    match code {
        "NETWORK" => "Could not reach the server. Check your network. To use another address, run `spendbranch setup --relogin --server <URL>`.".into(),
        "HOST_NOT_FOUND" => "The address of the server, or of the proxy if one is set, was not found. Check your connection and your DNS. To use another address, run `spendbranch setup --relogin --server <URL>`.".into(),
        "TIMEOUT" => "The server took too long to answer. Check your connection, then try again.".into(),
        "TLS" => "No secure connection to the server: its certificate was not accepted, or something in between does not speak TLS 1.3. Behind a company proxy or antivirus, its certificate must be trusted by this system.".into(),
        "PROXY" => "The proxy did not open a connection to the server. Check the proxy settings (HTTPS_PROXY).".into(),
        "UNAUTHENTICATED" => "This device was revoked, expired, or lost access. Run `spendbranch setup`.".into(),
        "COLLECTION_NOT_AUTHORIZED" => "The company has not authorized collection. Ask the organization owner.".into(),
        "FIELDS_NOT_AUTHORIZED" => "The company authorized a different field list for this source. Run `spendbranch update`; if this stays, ask the owner to renew authorization.".into(),
        "PLAN_REQUIRED" => "The organization has no active plan. Ask the organization owner to choose one.".into(),
        "PLAN_USER_PAUSED" => "Your access to this organization is paused. Ask the owner or an admin to resume it, under Members. Usage not sent yet stays on this computer.".into(),
        "FORBIDDEN" => "Your role does not allow collection. Ask an organization admin for the developer role.".into(),
        "RATE_LIMITED" => "The server requested a pause (rate limit).".into(),
        "CLOCK_SKEW" => "Your computer's clock is out of step with the server's. Fix the date and time, then try again.".into(),
        "BEFORE_COLLECTION_WINDOW" => "Events are from before the collection window.".into(),
        "SESSION_OWNED" => "This session already belongs to another member. Only the person who ran it can send its usage.".into(),
        "INTERNAL" => "The server failed to receive the data. Try again later.".into(),
        "VALIDATION_FAILED" => "The server refused the data as out of contract. Run `spendbranch update`; if it keeps happening, report it.".into(),
        "PAYLOAD_TOO_LARGE" => "The data sent was too large for the server.".into(),
        "UNSUPPORTED_MEDIA_TYPE" => "The server did not accept the upload format. A proxy in between may be changing requests. To use another address, run `spendbranch setup --relogin --server <URL>`.".into(),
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
            let off = count(minutes.unsigned_abs(), "minute");
            let side = if minutes >= 0 { "ahead of" } else { "behind" };
            format!(
                "Your computer's clock is about {off} {side} the server's. Fix the date and time, then try again."
            )
        }
        _ => failure_message(&failure.code),
    }
}

pub const BAD_STATUS: &str = "The server's status answer was not valid.";
pub const KEY_MISSING: &str = "The device key is missing or unreadable. Run `spendbranch setup` to connect this device again.";
pub const KEYCHAIN_CLOSED: &str = "The system keychain, where the key of this device is kept, is not available now. Nothing was lost: unlock it, or sign in to the desktop, and try again. If it is gone for good, run `spendbranch setup --relogin`.";
pub const KEY_IN_FILE: &str = "No system keychain was found: the device key is kept in a file in the data folder (less safe).";
pub const LOGIN_BAD_PAIRING: &str = "The server's pairing answer was not valid (for example, a verification address on another domain); sign-in was stopped.";
pub const LOGIN_NOT_SERVER: &str = "What answered at this address is not a SpendBranch server: another site, or the sign-in page of the network. Check your connection and the address. To use another address, run `spendbranch setup --server <URL>`.";
pub const AGENT_FILE_BUSY: &str =
    "the agent keeps saving its settings: close it and run this again";
pub const LOGIN_DENIED: &str = "This device was not connected. If you denied it in the browser by mistake, run `spendbranch setup` again. If you approved it, your role may not allow collection (ask an admin for the developer role) or the company may not have authorized collection yet (ask the organization owner).";
pub const LOGIN_EXPIRED: &str = "The code expired before approval. Run `spendbranch setup` again. If the browser refused the approval, the company may not have authorized collection yet.";
pub const LOGIN_CANCELLED: &str = "Cancelled. This device was not connected.";
/// After [`LOGIN_CANCELLED`], when the input ended before an answer.
pub const NO_ANSWER: &str =
    "Nobody answered the question above: run this in a terminal, where you can type the answer.";
pub const LOGIN_LOCK_BUSY: &str = "The new access was approved, but another `spendbranch sync` kept running and it was not saved. Run `spendbranch setup` again after the sync ends.";
pub const OLD_DEVICE_NOT_REVOKED: &str = "The previous device could not be revoked on the server. Revoke it in \"My devices\" on the web.";
/// The approved device that this computer did not keep, when the server did not answer.
pub const NEW_DEVICE_NOT_REVOKED: &str = "The new device could not be taken back, so the server still lists one for this computer. Nothing here can use it. Remove it in \"My devices\" on the web.";
pub const BUFFER_DISCARDED: &str = "This is a different organization or server: what was read for the previous one and not sent was discarded, and collection was turned off.";
/// After [`BUFFER_DISCARDED`], when nothing turns the agents on again by itself.
pub const ENABLE_AGAIN: &str = "Turn it on again with `spendbranch enable <agent>`.";
pub const LOGOUT_REVOKED: &str = "Device revoked on the server.";
pub const LOGOUT_ALREADY_REVOKED: &str =
    "The device was already revoked, expired, or without access.";
pub const LOGOUT_NOT_REVOKED: &str =
    "The device could not be revoked on the server. Revoke it in \"My devices\" on the web.";
pub const LOGOUT_LOCAL_DELETED: &str = "Local credentials deleted.";
pub const KEY_LEFT_IN_KEYCHAIN: &str = "the key is in the system keychain, which is not available now. Run `spendbranch logout` again when it is";
/// For `uninstall`, which removes the program that would run `logout` again.
pub const KEY_LEFT_FOR_GOOD: &str = "it is in the system keychain, which is not available now";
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
        "The company authorized a different {agent} field list. Run `spendbranch update`; if this stays, ask the owner to renew authorization."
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
pub const BAD_INSTALLATION_ID: &str = "The installation id in the local state is not valid, so nothing can be sent. The buffer was kept. Run `spendbranch uninstall`, revoke the device in \"My devices\" on the web, then install again, or report it.";
pub const SESSION_OWNED_STOP: &str = "A session in the buffer belongs to another member, so it was discarded and the upload stopped. Run `spendbranch status` to check that this device is still connected.";

/// `1 event`, `2 events`.
pub fn count(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// `setup` leaves alone an agent the person turned off.
pub fn stays_off(agent: &str, arg: &str) -> String {
    format!(
        "{agent} stays off: you turned it off. To turn it on, run `spendbranch setup --source {arg}`."
    )
}

/// Events that wait because this computer's clock is behind them.
pub fn events_ahead(n: u64) -> String {
    let events = count(n, "event");
    let (is, waits) = if n == 1 {
        ("is", "waits")
    } else {
        ("are", "wait")
    };
    format!(
        "{events} {is} dated ahead of this computer's clock and {waits}, for up to 45 days. Check the date and time."
    )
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
            failure_message(other).trim_end_matches('.')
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
