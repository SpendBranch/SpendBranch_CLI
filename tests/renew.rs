//! A device in use changes its own key before it expires, and never signs with the old one again.
use crate::rig;

use rig::{Rig, now_ms};
use spendbranch::{
    contract::Iso,
    infra::keys::{KeyFiles, KeyStore, Slot},
};

const DAY: i64 = 24 * 60 * 60 * 1000;
const KEY: &str = "/api/cli/v1/key";

fn expires_in(rig: &Rig, days: i64) {
    let at = Iso::from_millis(now_ms() + days * DAY).unwrap();
    rig.store().meta_set("expires_at", &at.to_string()).unwrap();
}

/// Connected 35 days ago.
fn due() -> Rig {
    let rig = Rig::ready();
    expires_in(&rig, 55);
    rig
}

fn key(rig: &Rig, slot: Slot) -> Option<String> {
    KeyFiles::new(rig.dir.path())
        .load(slot)
        .unwrap()
        .map(|k| k.public_key())
}

fn taken(rig: &Rig) -> Vec<String> {
    rig.server.state.lock().unwrap().keys.taken.clone()
}

fn asked(rig: &Rig) -> usize {
    rig.paths_seen().iter().filter(|p| *p == KEY).count()
}

fn sync(rig: &Rig) -> String {
    let out = rig.run(&["sync"]);
    assert_eq!(out.code, 0, "{}", out.text);
    out.text
}

fn connected(rig: &Rig) {
    let out = rig.run(&["status"]);
    assert_eq!(out.code, 0, "{}", out.text);
    assert!(!out.text.contains("This device's key is"), "{}", out.text);
    assert_eq!(old_key_used(rig), 0);
}

fn old_key_used(rig: &Rig) -> usize {
    rig.server.state.lock().unwrap().keys.old_key_used
}

#[test]
fn a_sync_changes_the_key_when_a_third_of_the_term_is_gone_and_says_nothing() {
    let rig = due();
    let old = key(&rig, Slot::Active).unwrap();
    let quiet = Rig::ready();
    expires_in(&quiet, 61);

    assert_eq!(sync(&rig), sync(&quiet));

    let new = key(&rig, Slot::Active).unwrap();
    assert_ne!(new, old);
    assert_eq!(taken(&rig), [new]);
    assert_eq!(key(&rig, Slot::Next), None);
    let expires_at = rig.store().meta_get("expires_at").unwrap().unwrap();
    assert!(expires_at.starts_with("2099-06-01"), "{expires_at}");
    connected(&rig);
    sync(&rig);
    assert_eq!(asked(&rig), 1, "once is enough");
    assert_eq!(asked(&quiet), 0, "61 days left is early");
}

#[test]
fn on_a_terminal_it_changes_too() {
    let rig = due();
    assert_eq!(rig.run_with(&["sync"], "", true, &[]).code, 0);
    assert_eq!(taken(&rig).len(), 1);
    connected(&rig);
}

#[test]
fn when_the_answer_is_lost_the_new_key_is_used_and_never_the_old_one() {
    let rig = due();
    rig.server.configure(|s| s.keys.lose_next_answer = true);
    sync(&rig);
    let next = key(&rig, Slot::Next).expect("the new key stays at hand");
    assert_ne!(key(&rig, Slot::Active).unwrap(), next);

    connected(&rig);
    sync(&rig);

    assert_eq!(key(&rig, Slot::Active).unwrap(), next);
    assert_eq!(key(&rig, Slot::Next), None);
    assert_eq!(taken(&rig), [next], "the same key, not another one");
    connected(&rig);
}

#[test]
fn when_the_server_does_not_answer_the_status_the_old_key_is_not_tried() {
    let rig = due();
    rig.server.configure(|s| s.keys.lose_next_answer = true);
    sync(&rig);
    rig.server.configure(|s| s.status_down = true);
    assert_eq!(rig.run(&["status"]).code, 1);
    rig.run(&["sync"]);
    rig.server.configure(|s| s.status_down = false);
    connected(&rig);
}

#[test]
fn when_the_request_never_arrived_the_old_key_goes_on_and_the_same_new_one_is_asked_again() {
    let rig = due();
    rig.server
        .configure(|s| s.keys.fail_next.push_back((503, "UNAVAILABLE".into())));
    sync(&rig);
    let next = key(&rig, Slot::Next).unwrap();

    connected(&rig);
    sync(&rig);

    assert_eq!(taken(&rig), std::slice::from_ref(&next));
    assert_eq!(key(&rig, Slot::Active).unwrap(), next);
    connected(&rig);
}

#[test]
fn a_refused_key_is_dropped_and_the_device_goes_on_as_it_was() {
    let rig = due();
    let old = key(&rig, Slot::Active).unwrap();
    rig.server
        .configure(|s| s.keys.fail_next.push_back((409, "CONFLICT".into())));
    sync(&rig);
    assert_eq!(key(&rig, Slot::Next), None);
    assert_eq!(key(&rig, Slot::Active).unwrap(), old);
    connected(&rig);
}

#[test]
fn a_no_from_something_on_the_way_does_not_cost_the_key_the_server_already_has() {
    let rig = due();
    rig.server.configure(|s| s.keys.lose_next_answer = true);
    sync(&rig);
    let next = key(&rig, Slot::Next).unwrap();
    // A proxy's page: a 404 without any of the server's codes.
    rig.server
        .configure(|s| s.keys.fail_next.push_back((404, String::new())));
    sync(&rig);
    assert_eq!(key(&rig, Slot::Next).as_deref(), Some(next.as_str()));
    connected(&rig);
}

#[test]
fn a_new_key_that_cannot_be_read_stops_the_command_and_the_old_one_does_not_sign() {
    let rig = due();
    rig.server.configure(|s| s.keys.lose_next_answer = true);
    sync(&rig);
    let file = rig.dir.path().join("device.key.next");
    std::fs::write(&file, "not a key").unwrap();
    let before = rig.paths_seen().len();
    for command in ["status", "sync"] {
        let out = rig.run(&[command]);
        assert_eq!(out.code, 1, "{}", out.text);
        assert!(out.text.contains("spendbranch setup"), "{}", out.text);
    }
    assert_eq!(rig.paths_seen().len(), before, "nothing was sent");
    assert!(rig.server.device_active("dev-1"));
}

#[test]
fn a_logout_while_a_key_is_changing_does_not_call_the_device_already_revoked() {
    let rig = due();
    rig.server
        .configure(|s| s.keys.fail_next.push_back((503, "UNAVAILABLE".into())));
    sync(&rig);
    // Nobody can say which key the server has, and it has the old one.
    rig.server.configure(|s| s.status_down = true);
    let out = rig.run(&["logout"]);
    assert!(rig.server.device_active("dev-1"));
    assert!(
        out.text.contains("could not be revoked"),
        "the person must revoke it on the web: {}",
        out.text
    );
}

#[test]
fn a_new_login_and_a_logout_leave_no_key_of_the_old_device() {
    for command in [&["login"][..], &["logout"][..]] {
        let rig = due();
        rig.server.configure(|s| s.keys.lose_next_answer = true);
        sync(&rig);
        assert!(key(&rig, Slot::Next).is_some());
        assert_eq!(rig.run(command).code, 0);
        assert_eq!(key(&rig, Slot::Next), None, "{command:?}");
        assert!(!rig.server.device_active("dev-1"), "{command:?}");
        assert_eq!(old_key_used(&rig), 0, "{command:?}");
    }
}
