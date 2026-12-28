//! What the tests of `sync` share: events to send, and what the server is told to answer.
use crate::rig;

use rig::{Rig, now_ms, observation};
use serde_json::json;
use spendbranch::contract::Iso;

pub const HOUR: i64 = 3_600_000;

pub const DAY: i64 = 24 * HOUR;

pub fn at_now() -> String {
    Iso::from_millis(now_ms() - HOUR).unwrap().to_string()
}

/// Later than any event: nothing waits for the clock.
pub fn any_date() -> Iso {
    Iso::parse("9999-12-01T00:00:00Z").unwrap()
}

pub fn events(n: usize) -> Vec<spendbranch::contract::UsageObservation> {
    (0..n)
        .map(|i| observation("codex", "s1", &format!("e{i:03}"), &at_now()))
        .collect()
}

pub fn coverage(
    db: &rusqlite::Connection,
    source: &str,
    from: &str,
    to: &str,
    state: &str,
    reason: Option<&str>,
) {
    let mut v = json!({"source": source, "from": from, "to": to, "state": state});
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    db.execute(
        "INSERT INTO pending_coverage(payload) VALUES(?1)",
        [v.to_string()],
    )
    .unwrap();
}

pub fn sizes(rig: &Rig) -> Vec<(usize, usize)> {
    let s = rig.server.state.lock().unwrap();
    s.batches.iter().map(|b| (b.0, b.1)).collect()
}

pub fn log_out(dir: &std::path::Path) {
    spendbranch::infra::store::Store::open(dir)
        .unwrap()
        .meta_delete("device_id")
        .unwrap();
}
