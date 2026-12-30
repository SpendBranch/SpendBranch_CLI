//! The rules of the hook itself: what it may log, and when it starts a `sync`. Pure.
use crate::contract::Iso;
use serde::Deserialize;
use serde_json::{Value, json};

/// A `Stop` (or anything that is not the end of a session) starts a `sync` at most this often.
pub const INTERVAL_MS: i64 = 10 * 60 * 1000;
/// The end of a session starts a `sync` at most this often: several sessions ending together
/// start one.
pub const SESSION_END_INTERVAL_MS: i64 = 2 * 60 * 1000;
/// The most the hook reads of the agent's stdin: past it the event is not understood. The end
/// of a turn brings the agent's whole last answer.
pub const MAX_INPUT: usize = 1024 * 1024;
const MAX_FIELD: usize = 64;

/// Letters, digits and `-_.:` only, at most 64: what gets into `hook.log`. Anything else is
/// not logged, so nothing the agent says can end up there.
pub fn plain(text: &str) -> Option<String> {
    let ok = !text.is_empty()
        && text.len() <= MAX_FIELD
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c));
    ok.then(|| text.to_owned())
}

/// What the hook looks at in Claude's stdin JSON. The rest of it (the transcript path, the
/// prompt, the last answer) is passed over without being kept.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub event: Option<String>,
    pub session: Option<String>,
    /// The folder the agent is working in. It is never logged.
    pub folder: Option<String>,
}

#[derive(Deserialize)]
struct Fields {
    hook_event_name: Option<Value>,
    session_id: Option<Value>,
    cwd: Option<Value>,
}

impl Input {
    pub fn parse(bytes: &[u8]) -> Self {
        let bytes = &bytes[..bytes.len().min(MAX_INPUT)];
        // An array of three texts would pass for the fields in order.
        let object = bytes.trim_ascii_start().starts_with(b"{");
        let fields = object.then(|| serde_json::from_slice::<Fields>(bytes).ok());
        let Some(fields) = fields.flatten() else {
            return Self::default();
        };
        let text = |field: Option<Value>| match field {
            Some(Value::String(text)) => Some(text),
            _ => None,
        };
        Self {
            event: text(fields.hook_event_name).as_deref().and_then(plain),
            session: text(fields.session_id).as_deref().and_then(plain),
            folder: text(fields.cwd),
        }
    }
}

/// A line of `hook.log`.
pub fn log_line(at: Iso, event: &str, session: Option<&str>) -> String {
    let mut line = json!({ "at": at.to_string(), "event": event });
    if let (Some(s), Some(map)) = (session, line.as_object_mut()) {
        map.insert("session".into(), json!(s));
    }
    line.to_string()
}

/// The last time the log says `event_prefix` ran (a Codex line has `"event":"codex:...`).
pub fn last_firing(log: &str, event_prefix: &str) -> Option<Iso> {
    log.lines().rev().find_map(|line| {
        let value: Value = serde_json::from_str(line).ok()?;
        value
            .get("event")?
            .as_str()?
            .starts_with(event_prefix)
            .then(|| value.get("at")?.as_str().and_then(Iso::parse))?
    })
}

/// Whether the hook starts a `sync`: when the interval since the last one has passed, two
/// minutes for the end of a session and ten for anything else. A last sync in the future (the
/// clock went back) does not block forever.
pub fn due(event: Option<&str>, last_sync: Option<Iso>, now: Iso) -> bool {
    let interval = if event == Some("SessionEnd") {
        SESSION_END_INTERVAL_MS
    } else {
        INTERVAL_MS
    };
    last_sync.is_none_or(|last| !(0..interval).contains(&(now.millis() - last.millis())))
}
