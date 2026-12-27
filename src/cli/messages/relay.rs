//! What `otel` and `relay` say.
use super::count;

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
