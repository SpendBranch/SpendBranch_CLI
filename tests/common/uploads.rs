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

/// An `ssh` with a few names in its configuration, that notes each host it was asked about in `<path>.asked`.
#[cfg(unix)]
pub fn fake_ssh(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = r#"#!/bin/sh
[ "$1 $2 $3" = "-o CanonicalizeHostname=no -G" ] || exit 9
shift 3
user=
[ "$1" = -l ] && { user=$2; shift 2; }
echo "${user:+$user@}$1" >> "$0.asked"
case "$user@$1" in deploy@work) set -- corp;; esac
case "$1" in
  work|github.com-work|git_work) real=github.com;;
  gitlab.example.com) real=gitlab-internal.example.com;;
  git.example.com) real=ssh.github.com;;
  corp) real=git.corp.example;;
  odd) real=git.corp.example; port=2201;;
  box) real=10.0.0.7;;
  slow) exec sleep 10;;
  *) real="$1";;
esac
printf 'host %s\nuser git\nhostname %s\nport %s\n' "$1" "$real" "${port:-22}"
"#;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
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
