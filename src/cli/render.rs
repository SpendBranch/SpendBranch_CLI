//! The text of `status`: pure functions from facts to lines.
use super::messages as m;
use super::screen::{DIVIDER, Style, WIDTH, boxed, fit, fit_end, pad, section, width, wrap};
use crate::api::{SourceState, StatusView, UsageSum, UsageView};
use crate::contract::{Iso, Source};
use crate::scheduler::Schedule;
use crate::sources::{folders::Rule, outcome::SourceFacts};
use crate::update::Version;

pub fn agent_name(source: Source) -> &'static str {
    match source {
        Source::ClaudeCode => "Claude Code",
        Source::Codex => "Codex",
        Source::Cursor => "Cursor",
        Source::Copilot => "GitHub Copilot",
    }
}

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// `2027-02-08` from a timestamp.
fn day(at: Iso) -> String {
    at.to_string().chars().take(10).collect()
}

pub fn ago(at: Iso, now: Iso) -> String {
    let hours = (now.millis() - at.millis()) / HOUR_MS;
    match hours {
        h if h >= 48 => format!("{} days ago", h / 24),
        h if h >= 1 => format!("{h} h ago"),
        _ => "less than an hour ago".into(),
    }
}

/// How far ahead `at` is: what a person reads instead of a time in UTC.
pub fn ahead(at: Iso, now: Iso) -> String {
    let minutes = at
        .millis()
        .saturating_sub(now.millis())
        .max(0)
        .unsigned_abs()
        .div_ceil(60_000);
    match minutes {
        0 => "at the next sync".into(),
        m if m >= 120 => format!("in {} h", m.div_ceil(60)),
        m => format!("in {m} min"),
    }
}

/// How the agent's hook stands, and (Codex) when it last ran.
pub struct HookView {
    pub state: crate::hooks::State,
    pub last_firing: Option<Iso>,
}

pub struct LocalSource {
    pub source: Source,
    pub facts: SourceFacts,
    /// When the last event read from it happened.
    pub last_used: Option<Iso>,
    pub hook: HookView,
}

pub struct Local {
    pub items: u64,
    /// Of those, the ones dated ahead of this computer's clock: they wait for it to be right.
    pub ahead: u64,
    pub coverage: u64,
    pub rejected: Vec<(String, u64)>,
    pub last_sent: Option<String>,
    pub last_error: Option<String>,
    pub next_attempt: Option<String>,
    /// The code of the failure it waits for.
    pub next_why: Option<String>,
    /// Items the server keeps failing on, and the code it gave for one of them.
    pub stuck: Option<(u64, String)>,
    pub sources: Vec<LocalSource>,
    /// The system runs `sync` on a schedule.
    pub schedule: Schedule,
    /// Git is on this machine: without it no session has its repository.
    pub git: bool,
    /// Which folders are collected: shown here, never sent.
    pub folders: Rule,
}

/// What the server said, with what this device knows next to it.
pub struct Remote<'a> {
    pub view: &'a StatusView,
    pub server: &'a str,
    pub local_fingerprint: &'a str,
    pub key_in_file: bool,
}

const LABEL: usize = 15;
/// The most columns of a value beside its label.
const VALUE: usize = 60;
const COLUMN: usize = 14;

fn row(label: &str, value: &str) -> String {
    format!(" {}{value}", pad(label, LABEL))
}

/// `status`: the device, one block per agent, the upload, then every warning with what to do.
/// Without `remote` (the server could not be asked) the local part alone.
pub fn status(st: Style, remote: Option<&Remote>, local: &Local, now: Iso) -> String {
    let mut lines = vec![String::new()];
    let mut warnings = Vec::new();
    if let Some(r) = remote {
        lines.extend(device_lines(st, r, now, &mut warnings));
        lines.push(section("Agents"));
    }
    for s in &local.sources {
        lines.extend(agent_lines(
            st,
            s,
            remote.map(|r| r.view),
            now,
            &mut warnings,
        ));
    }
    if !local.git {
        warnings.push(m::NO_GIT.into());
    }
    lines.extend(folder_lines(st, &local.folders));
    lines.push(DIVIDER.into());
    lines.extend(upload_lines(st, local, now, &mut warnings));
    if !warnings.is_empty() {
        lines.push(section("To fix"));
        for w in &warnings {
            // Off a terminal a warning stays on one line, for grep.
            let parts = if st.tty {
                wrap(w, WIDTH - 2 - 6)
            } else {
                vec![w.clone()]
            };
            for (i, part) in parts.into_iter().enumerate() {
                let lead = if i == 0 { st.warn() } else { String::new() };
                lines.push(format!(" {}{part}", pad(&lead, width(&st.warn()) + 1)));
            }
        }
    }
    lines.push(String::new());
    boxed(st, "SpendBranch status", &lines)
}

/// `US$ 0.0004` from nano-dollars, cut (never rounded up) to four decimals.
fn dollars(nano: u64) -> String {
    format!(
        "US$ {}.{:04}",
        nano / 1_000_000_000,
        nano % 1_000_000_000 / 100_000
    )
}

/// The estimate for this device: today, then the month, each naming its period.
pub fn usage_lines(u: &UsageView) -> Vec<String> {
    let month = usage_text(&u.sum, &format!("in {}", &u.month[..7]));
    match &u.today {
        Some(today) if u.sum.sessions > 0 => vec![usage_text(today, "today"), month],
        _ => vec![month],
    }
}

/// With sessions still without a price, the sum is a floor.
fn usage_text(u: &UsageSum, when: &str) -> String {
    let sum = dollars(u.estimated_nano_usd);
    let text = match (u.unpriced, u.sessions) {
        (_, 0) => format!("no sessions sent {when} yet"),
        (0, 1) => format!("{sum} {when}, 1 session"),
        (0, n) => format!("{sum} {when}, {n} sessions"),
        (unpriced, n) => {
            let text = format!("at least {sum} {when}, {unpriced} of {n} sessions unpriced");
            if width(&text) <= VALUE {
                return text;
            }
            format!("at least {sum} {when}, {unpriced} of {n} unpriced")
        }
    };
    fit(&text, VALUE)
}

fn device_lines(st: Style, r: &Remote, now: Iso, warnings: &mut Vec<String>) -> Vec<String> {
    let view = r.view;
    let mut out = vec![row("Organization", &fit(&view.organization_name, 60))];
    if let Some(name) = &view.member_name {
        out.push(row("Member", &fit(name, 60)));
    }
    let expires = view.device.expires_at;
    out.push(row(
        "Device",
        &format!(
            "{} {} {}",
            st.ok(),
            fit(&view.device.label, 30),
            st.dim(&format!("· valid to {}", day(expires)))
        ),
    ));
    out.push(row("Server", &format!("{} {}", st.ok(), fit(r.server, 56))));
    if let Some(usage) = &view.usage {
        for (i, line) in usage_lines(usage).iter().enumerate() {
            out.push(row(if i == 0 { "Estimated" } else { "" }, line));
        }
    }
    if let Some(new) = &view.latest_version
        && Version::parse(super::VERSION).is_some_and(|current| *new > current)
    {
        out.push(row("New version", &m::update_available(&new.to_string())));
    }
    if view.device.key_fingerprint != r.local_fingerprint {
        warnings.push(format!(
            "This device's key is {}, not the one the server has ({}). Run `spendbranch setup --relogin`.",
            r.local_fingerprint, view.device.key_fingerprint
        ));
    }
    if r.key_in_file {
        warnings.push(m::KEY_IN_FILE.into());
    }
    if expires.millis() - now.millis() <= 7 * DAY_MS {
        warnings.push(format!(
            "This device expires soon ({}): run `spendbranch setup --relogin` to renew it.",
            day(expires)
        ));
    }
    if view.sources.is_empty() {
        warnings.push(
            "The company has not authorized collection yet. Ask the organization owner.".into(),
        );
    }
    out
}

/// One agent: reading, hook and (with the server's answer) authorization on one row, then
/// what the server has seen; problems go to `warnings`.
fn agent_lines(
    st: Style,
    s: &LocalSource,
    view: Option<&StatusView>,
    now: Iso,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    use crate::hooks::State;
    let (name, arg) = (agent_name(s.source), s.source.arg());
    let reading = s.facts.enabled_since.is_some();
    let off = || {
        if st.color() {
            st.dim("–")
        } else {
            "[-]".into()
        }
    };
    let mut cells = vec![if reading {
        format!("{} reading", st.ok())
    } else {
        format!("{} off", off())
    }];
    let has_hooks = matches!(s.source, Source::ClaudeCode | Source::Codex);
    cells.push(if !has_hooks {
        format!("{} schedule", off())
    } else {
        match s.hook.state {
            State::Installed => format!("{} hook", st.ok()),
            State::NotInstalled => format!("{} no hook", st.warn()),
            State::Outdated => format!("{} old hook", st.warn()),
            State::Invalid => format!("{} hook file", st.bad()),
        }
    });
    let mut detail = Vec::new();
    let granted = view.and_then(|v| v.sources.iter().find(|g| g.source == s.source));
    // For something else than this build reads: `sync` neither reads nor sends it.
    let outdated = reading
        && granted.is_some_and(|g| {
            !s.source
                .is_authorized_by(g.parser_version.as_str(), &g.fields)
        });
    if let Some(view) = view {
        cells.push(match granted.map(|g| g.state) {
            Some(SourceState::Active) if outdated => format!("{} not authorized", st.bad()),
            Some(SourceState::Active) => format!("{} authorized", st.ok()),
            Some(SourceState::Expired) => format!("{} expired", st.warn()),
            Some(SourceState::Revoked) => format!("{} revoked", st.bad()),
            Some(SourceState::Other) => format!("{} not active", st.warn()),
            None => format!("{} not authorized", st.bad()),
        });
        if reading && granted.is_none_or(|g| g.state != SourceState::Active) {
            warnings.push(format!(
                "{name} is on here but the company has not authorized it; nothing will be accepted. To stop keeping its usage here, run `spendbranch disable {arg}`."
            ));
        }
        if outdated {
            warnings.push(m::different_fields(name));
        }
        if let Some(c) = view.collection.iter().find(|c| c.source == s.source) {
            let seen = c.last_seen_at.map_or("never".to_owned(), |t| ago(t, now));
            detail.push(format!("last contact {seen}"));
            if let Some(t) = c.observed_until {
                detail.push(format!("observed until {t}"));
            }
            for g in &c.open_gaps {
                warnings.push(format!(
                    "{name}: open gap {} to {} ({}): this is not zero spending.",
                    g.starts_at, g.ends_at, g.reason
                ));
            }
        }
    }
    if s.source == Source::Codex && s.hook.state == State::Installed {
        if let Some(at) = s.hook.last_firing {
            detail.push(format!("hook ran {}", ago(at, now)));
        }
        if hook_missed(s) {
            warnings.push(format!(
                "{name} was used and its hook did not run; it may not have trusted it: open {name} and review it under /hooks."
            ));
        }
    }
    if reading && has_hooks {
        match s.hook.state {
            State::NotInstalled => warnings.push(format!(
                "{name} has no hook: run `spendbranch hooks install {arg}`."
            )),
            State::Outdated => warnings.push(format!(
                "{name}'s hook is not the line this build writes (the binary moved?): run `spendbranch hooks install {arg}`."
            )),
            State::Invalid => warnings.push(format!(
                "{name}'s hook file cannot be used (not valid JSON)."
            )),
            State::Installed => {}
        }
    }
    warnings.extend(source_warnings(s, now, outdated));
    let mut out = vec![format!(
        " {}{}",
        pad(name, LABEL),
        cells
            .iter()
            .map(|c| pad(c, COLUMN))
            .collect::<String>()
            .trim_end()
    )];
    out.extend(detail.iter().map(|d| row("", &st.dim(d))));
    out
}

/// Codex was used after its hook last ran, or after it was turned on if the hook never ran.
/// An hour of slack: the hook only runs when a turn ends.
fn hook_missed(s: &LocalSource) -> bool {
    let on = s.facts.enabled_since.as_deref().and_then(Iso::parse);
    let (Some(on), Some(used)) = (on, s.last_used) else {
        return false;
    };
    let since = s.hook.last_firing.map_or(on, |at| at.max(on));
    used.millis() - since.millis() > HOUR_MS
}

/// Which folders are collected. In the box a long path keeps its end, which names it.
fn folder_lines(st: Style, rule: &Rule) -> Vec<String> {
    const PATH: usize = 60;
    let mut out = vec![row("Folders", &m::folders_summary(rule))];
    for folder in &rule.folders {
        let path = if st.tty {
            fit_end(&folder.path, PATH)
        } else {
            folder.path.clone()
        };
        out.push(row("", &st.dim(&path)));
    }
    out
}

/// What this device could not read for an agent.
/// `outdated`: `sync` cannot read the source, so nothing sends the person to run it.
fn source_warnings(s: &LocalSource, now: Iso, outdated: bool) -> Vec<String> {
    let name = agent_name(s.source);
    let mut out = Vec::new();
    if s.facts.unreadable_files > 0 {
        out.push(format!(
            "{name}: {} could not be read (unknown format or no permission): a gap, not zero spending.",
            m::count(s.facts.unreadable_files, "file")
        ));
    }
    if let Some(v) = s
        .facts
        .untested_version
        .as_deref()
        .filter(|v| v.len() <= 32)
    {
        out.push(format!("{name} version {v} is outside the tested range."));
    }
    let stale = s
        .facts
        .last_read_at
        .as_deref()
        .and_then(Iso::parse)
        .is_some_and(|at| now.millis() - at.millis() > DAY_MS);
    if s.facts.enabled_since.is_some() && stale && !outdated {
        out.push(format!(
            "{name} was last read more than 24 hours ago: run `spendbranch sync`."
        ));
    }
    out
}

/// The buffer, when it was last sent, the schedule, and what has gone wrong.
fn upload_lines(st: Style, local: &Local, now: Iso, warnings: &mut Vec<String>) -> Vec<String> {
    let mut waiting = format!("{} waiting", local.items);
    if local.coverage > 0 {
        waiting.push_str(&format!(
            " · {}",
            m::count(local.coverage, "coverage report")
        ));
    }
    let mut out = vec![row("Upload", &waiting)];
    if let Some(v) = local.last_sent.as_deref().and_then(Iso::parse) {
        out.push(row("Last sent", &v.to_string()));
    }
    let next = local.next_attempt.as_deref().and_then(Iso::parse);
    // A wait that is over, or with nothing left to send, says nothing about the next upload.
    let pending = local.items + local.coverage > 0;
    if let Some(v) = next.filter(|v| pending && v.millis() > now.millis()) {
        out.push(row("Next attempt", &ahead(v, now)));
        if let Some(code) = &local.next_why {
            warnings.push(m::last_try_failed(&m::failure_message(code)));
        }
    }
    out.push(row(
        "Schedule",
        &match local.schedule {
            Schedule::On => format!("{} installed", st.ok()),
            Schedule::TurnedOff => format!("{} turned off on this computer", st.warn()),
            Schedule::Missing => format!("{} not installed", st.warn()),
        },
    ));
    if local.schedule == Schedule::Missing {
        warnings.push(m::NO_SCHEDULE.into());
    }
    if local.ahead > 0 {
        warnings.push(m::events_ahead(local.ahead));
    }
    if let Some(code) = local
        .last_error
        .as_deref()
        .filter(|c| crate::api::is_plain_code(c))
    {
        warnings.push(format!("Last upload failed: {}", m::failure_message(code)));
    }
    if let Some((n, code)) = &local.stuck {
        warnings.push(format!(
            "{} ({}): kept in the buffer and tried again.",
            m::stuck_items(*n),
            m::failure_message(code)
        ));
    }
    for (code, n) in &local.rejected {
        warnings.push(format!("{}.", m::rejected_line(code, *n)));
    }
    out
}
