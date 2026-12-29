//! The local state: `state.db`, the `sync` lock and `hook.log`.
use rusqlite::Connection;
use spendbranch::infra::{browser, hook_log, lock, store::Store};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn user_version(dir: &Path) -> i64 {
    Connection::open(dir.join("state.db"))
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_new_database_has_the_schema_wal_and_private_permissions() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    let store = Store::open(&dir).unwrap();
    assert_eq!(user_version(&dir), 9);
    let conn = Connection::open(dir.join("state.db")).unwrap();
    for table in [
        "meta",
        "sync_state",
        "rejected",
        "source",
        "cursor",
        "unsupported_file",
        "seen",
        "spool",
        "pending_coverage",
    ] {
        conn.prepare(&format!("SELECT * FROM {table}"))
            .unwrap_or_else(|e| panic!("{table}: {e}"));
    }
    let journal: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    store.meta_set("k", "v").unwrap(); // makes sure the -wal file exists
    #[cfg(unix)]
    {
        assert_eq!(mode(&dir), 0o700);
        for name in ["state.db", "state.db-wal", "state.db-shm"] {
            let p = dir.join(name);
            if p.exists() {
                assert_eq!(mode(&p), 0o600, "{name}");
            }
        }
    }
}

#[test]
fn reopening_keeps_the_data_and_does_not_migrate_again() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path())
        .unwrap()
        .meta_set("server", "http://localhost:3000")
        .unwrap();
    let again = Store::open(dir.path()).unwrap();
    assert_eq!(
        again.meta_get("server").unwrap().as_deref(),
        Some("http://localhost:3000")
    );
    assert_eq!(again.meta_get("missing").unwrap(), None);
    assert_eq!(user_version(dir.path()), 9);
}

#[test]
fn meta_set_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();
    s.meta_set("k", "1").unwrap();
    s.meta_set("k", "2").unwrap();
    assert_eq!(s.meta_get("k").unwrap().as_deref(), Some("2"));
}

#[test]
fn a_negative_schema_version_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    Connection::open(dir.path().join("state.db"))
        .unwrap()
        .pragma_update(None, "user_version", -1)
        .unwrap();
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(user_version(dir.path()), -1);
}

#[test]
fn a_database_from_a_newer_build_is_refused_untouched() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    Connection::open(dir.path().join("state.db"))
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let err = Store::open(dir.path()).unwrap_err().to_string();
    assert!(
        err.contains("newer spendbranch") && err.contains("99"),
        "{err}"
    );
    assert_eq!(user_version(dir.path()), 99);
}

#[test]
fn installation_id_is_a_stable_uuid_v4() {
    let dir = tempfile::tempdir().unwrap();
    let first = Store::open(dir.path()).unwrap().installation_id().unwrap();
    let id = uuid::Uuid::parse_str(&first).unwrap();
    assert_eq!(id.get_version_num(), 4);
    assert_eq!(
        Store::open(dir.path()).unwrap().installation_id().unwrap(),
        first
    );
    let other = tempfile::tempdir().unwrap();
    assert_ne!(
        Store::open(other.path())
            .unwrap()
            .installation_id()
            .unwrap(),
        first
    );
}

#[test]
fn connected_means_a_device_id_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path()).unwrap();
    assert!(!s.is_connected().unwrap());
    s.meta_set("device_id", "dev_synthetic").unwrap();
    assert!(s.is_connected().unwrap());
}

#[test]
fn two_holders_cannot_share_the_lock_and_release_frees_it() {
    let dir = tempfile::tempdir().unwrap();
    let first = lock::try_acquire(dir.path()).unwrap().expect("free lock");
    assert!(lock::try_acquire(dir.path()).unwrap().is_none());
    drop(first);
    // A program another test is starting holds a copy of the file until it begins to run.
    let deadline = Instant::now() + Duration::from_secs(5);
    while lock::try_acquire(dir.path()).unwrap().is_none() {
        assert!(Instant::now() < deadline, "released, and still taken");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Not a real test: it is the "other process" of the test below, and does nothing otherwise.
#[test]
fn lock_holder_child() {
    let Ok(dir) = std::env::var("SPENDBRANCH_TEST_LOCK_DIR") else {
        return;
    };
    let _held = lock::try_acquire(Path::new(&dir))
        .unwrap()
        .expect("the child must get the lock");
    fs::write(Path::new(&dir).join("ready"), "").unwrap();
    thread::sleep(Duration::from_secs(120));
}

#[test]
fn another_process_holds_the_lock_and_its_death_releases_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["infra::lock_holder_child", "--exact", "--nocapture"])
        .env("SPENDBRANCH_TEST_LOCK_DIR", dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !dir.path().join("ready").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "child exited before locking"
        );
        assert!(Instant::now() < deadline, "child never locked");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        lock::try_acquire(dir.path()).unwrap().is_none(),
        "held by the child"
    );

    child.kill().unwrap(); // no chance to clean up: like a crash or SIGKILL
    child.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while lock::try_acquire(dir.path()).unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the OS did not release the lock of a dead process"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn hook_log_appends_lines_and_rotates_above_1_mib() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("hook.log");
    hook_log::append(dir.path(), r#"{"event":"one"}"#).unwrap();
    hook_log::append(dir.path(), r#"{"event":"two"}"#).unwrap();
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "{\"event\":\"one\"}\n{\"event\":\"two\"}\n"
    );
    #[cfg(unix)]
    assert_eq!(mode(&log), 0o600);

    fs::write(&log, vec![b'x'; hook_log::MAX_BYTES as usize + 1]).unwrap();
    hook_log::append(dir.path(), "fresh").unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap(), "fresh\n");
    assert_eq!(
        fs::metadata(dir.path().join("hook.log.1")).unwrap().len(),
        hook_log::MAX_BYTES + 1
    );

    fs::write(&log, vec![b'y'; hook_log::MAX_BYTES as usize + 1]).unwrap(); // a second rotation replaces .1
    hook_log::append(dir.path(), "again").unwrap();
    assert_eq!(fs::read(dir.path().join("hook.log.1")).unwrap()[0], b'y');
}

#[test]
fn many_processes_opening_a_new_database_at_once_all_succeed() {
    // A hook and the scheduler can start together on a fresh machine. Each opens its own
    // connection, like separate processes would.
    for round in 0..8 {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        let handles: Vec<_> = (0..12)
            .map(|_| {
                let path = path.clone();
                thread::spawn(move || Store::open(&path).map(|_| ()).map_err(|e| e.to_string()))
            })
            .collect();
        for h in handles {
            h.join()
                .unwrap()
                .unwrap_or_else(|e| panic!("round {round}: every opener must succeed: {e}"));
        }
        assert_eq!(user_version(&path), 9);
    }
}

#[test]
fn a_newer_database_is_a_typed_error() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    Connection::open(dir.path().join("state.db"))
        .unwrap()
        .pragma_update(None, "user_version", 10)
        .unwrap();
    assert!(matches!(
        Store::open(dir.path()),
        Err(spendbranch::infra::store::Error::NewerSchema {
            found: 10,
            known: 9
        })
    ));
}

#[cfg(unix)]
mod folders {
    use super::*;
    use spendbranch::infra::private_fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn set(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_new_folder_is_private_and_so_are_the_parents_we_create() {
        let tmp = tempfile::tempdir().unwrap();
        let leaf = tmp.path().join("a/b/data");
        private_fs::create_dir(&leaf).unwrap();
        assert_eq!(mode(&leaf), 0o700);
        assert_eq!(mode(&tmp.path().join("a")), 0o700);
    }

    #[test]
    fn a_folder_that_already_exists_is_never_changed() {
        // SPENDBRANCH_HOME may point at the user's home or a shared folder by mistake.
        let tmp = tempfile::tempdir().unwrap();
        for existing in [0o755, 0o775, 0o770, 0o750, 0o700] {
            let dir = tmp.path().join(format!("d{existing:o}"));
            fs::create_dir(&dir).unwrap();
            set(&dir, existing);
            // Group write is ours only with the user's private group; on macOS a temporary
            // folder's group is the shared `staff`, so there it is refused (and still untouched).
            let meta = fs::metadata(&dir).unwrap();
            let shared = existing & 0o020 != 0 && meta.gid() != meta.uid();
            match private_fs::create_dir(&dir) {
                Ok(()) => assert!(!shared, "{existing:o} with a shared group was accepted"),
                Err(e) => {
                    assert!(shared, "{existing:o}: {e}");
                    assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied);
                }
            }
            assert_eq!(mode(&dir), existing, "must stay {existing:o}");
        }
    }

    #[test]
    fn a_folder_anybody_can_write_to_is_refused_and_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        for open in [0o777, 0o757, 0o702, 0o1777] {
            let dir = tmp.path().join(format!("w{open:o}"));
            fs::create_dir(&dir).unwrap();
            set(&dir, open);
            let err = private_fs::create_dir(&dir).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(
                err.to_string().contains("SPENDBRANCH_HOME"),
                "tells what to do: {err}"
            );
            assert_eq!(
                mode(&dir),
                open & 0o777,
                "refusing must not change it either"
            );
            assert!(
                Store::open(&dir).is_err(),
                "and no database is created in it"
            );
            assert!(!dir.join("state.db").exists());
        }
    }

    #[test]
    fn only_a_folder_this_user_alone_can_write_to_is_trusted() {
        use private_fs::folder_is_private as private;
        let me = 1000;
        assert!(private(0o700, me, me, me));
        assert!(private(0o755, me, 50, me));
        assert!(
            private(0o770, me, me, me),
            "group write with the user's own group"
        );
        assert!(
            !private(0o770, me, 100, me),
            "group write with a shared group"
        );
        assert!(!private(0o775, me, 20, me));
        assert!(!private(0o702, me, me, me), "anybody can write");
        assert!(!private(0o700, 1001, 1001, me), "someone else's folder");
        assert!(!private(0o700, 0, 0, me));
    }

    #[test]
    fn a_folder_writable_by_a_shared_group_is_refused() {
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let mine = fs::metadata(tmp.path()).unwrap().uid();
        // A group this user belongs to that is not its private one, if there is any.
        let ids = std::process::Command::new("id").arg("-G").output().unwrap();
        let Some(shared) = String::from_utf8_lossy(&ids.stdout)
            .split_whitespace()
            .filter_map(|g| g.parse::<u32>().ok())
            .find(|g| *g != mine)
        else {
            return;
        };
        let dir = tmp.path().join("shared");
        fs::create_dir(&dir).unwrap();
        std::os::unix::fs::chown(&dir, None, Some(shared)).unwrap();
        set(&dir, 0o770);
        let err = private_fs::create_dir(&dir).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(mode(&dir), 0o770, "left as it was");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_folder_that_belongs_to_another_account_is_refused() {
        // The other account: this user's subordinate ids, through a user namespace.
        // Made by this user (root in the namespace) and handed to the other uid, so the other
        // account needs no way into the parent folders.
        use std::os::unix::fs::MetadataExt;
        let tmp = tempfile::tempdir().unwrap();
        let theirs = tmp.path().join("theirs");
        let me = fs::metadata(tmp.path()).unwrap().uid();
        let name = std::process::Command::new("id")
            .arg("-un")
            .output()
            .unwrap();
        let name = String::from_utf8_lossy(&name.stdout).trim().to_owned();
        let Some(first) = fs::read_to_string("/etc/subuid").ok().and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix(&format!("{name}:"))?
                    .split(':')
                    .next()
                    .map(str::to_owned)
            })
        }) else {
            return; // no subordinate ids on this machine
        };
        let made = std::process::Command::new("unshare")
            .arg("--user")
            .arg(format!("--map-users=0:{me}:1"))
            .arg(format!("--map-groups=0:{me}:1"))
            .arg(format!("--map-users=1:{first}:1"))
            .arg(format!("--map-groups=1:{first}:1"))
            .args(["sh", "-c", "mkdir -m 700 \"$0\" && chown 1:1 \"$0\""])
            .arg(&theirs)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return; // no subordinate ids on this machine
        }
        let err = private_fs::create_dir(&theirs).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("belongs to someone else"), "{err}");
    }

    #[test]
    fn a_symlink_under_one_of_our_names_is_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        private_fs::create_dir(&data).unwrap();
        let victim = tmp.path().join("victim.txt");
        fs::write(&victim, "keep me").unwrap();
        set(&victim, 0o644);
        std::os::unix::fs::symlink(&victim, data.join("hook.log")).unwrap();
        std::os::unix::fs::symlink(&victim, data.join("otel-claude_code.env")).unwrap();
        assert!(spendbranch::infra::hook_log::append(&data, "{}").is_err());
        assert!(private_fs::write(&data.join("otel-claude_code.env"), "evil").is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        assert_eq!(mode(&victim), 0o644, "not chmodded through the link");
    }

    #[test]
    fn a_file_where_the_folder_should_be_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("not-a-folder");
        fs::write(&file, "x").unwrap();
        assert!(private_fs::create_dir(&file).is_err());
    }
}

fn observation(id: &str) -> spendbranch::contract::UsageObservation {
    serde_json::from_value(serde_json::json!({
        "source": "codex", "externalSessionId": "s", "externalEventId": id,
        "occurredAt": "2026-06-01T10:00:00.000Z", "model": "m",
        "counters": {"inputTokens": 1, "outputTokens": 1, "cacheReadTokens": 0,
                     "cacheWriteTokens": 0, "reasoningTokens": 0},
        "parserVersion": "codex/v2"
    }))
    .unwrap()
}

#[test]
fn several_writers_at_once_neither_fail_nor_lose_anything() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::infra::store::{Commit, SpoolLimits};
    use spendbranch::sources::outcome::ReadOutcome;

    const WRITERS: u64 = 6;
    const ROUNDS: u64 = 15;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    Store::open(&path).unwrap();
    let handles: Vec<_> = (0..WRITERS)
        .map(|w| {
            let path = path.clone();
            thread::spawn(move || {
                let mut store = Store::open(&path).map_err(|e| e.to_string())?;
                let at = Iso::parse("2026-06-01T10:00:00Z").unwrap();
                for round in 0..ROUNDS {
                    let mut out = ReadOutcome::empty(Source::Codex, at);
                    out.observations = (0..3)
                        .map(|k| observation(&format!("e{w}_{round}_{k}")))
                        .collect();
                    out.seen = (0..5).map(|k| ((w << 32) | (round << 8) | k, at)).collect();
                    // the commit counts the buffer first (a read) and then writes: it must take
                    // the write lock up front, or a writer that got in between makes it fail
                    match store.commit_read(&out, SpoolLimits::default()) {
                        Ok(Commit::Stored) => {}
                        other => return Err(format!("writer {w} round {round}: {other:?}")),
                    }
                }
                Ok(())
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().expect("no writer may fail");
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(
        store.pending_counts().unwrap().0,
        WRITERS * ROUNDS * 3,
        "every observation was buffered once"
    );
    assert_eq!(
        store
            .seen_count(spendbranch::contract::Source::Codex)
            .unwrap(),
        WRITERS * ROUNDS * 5
    );
}

#[test]
fn seen_keys_are_kept_for_45_days_and_not_much_less() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::infra::store::SpoolLimits;
    use spendbranch::sources::outcome::ReadOutcome;
    let day = 24 * 60 * 60 * 1000;
    let now = Iso::from_millis(1_800_000_000_000).unwrap();
    let ago = |days: i64| Iso::from_millis(now.millis() - days * day).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut out = ReadOutcome::empty(Source::Codex, now);
    out.seen = vec![(1, now), (2, ago(30)), (3, ago(44)), (4, ago(46))];
    store.commit_read(&out, SpoolLimits::default()).unwrap();
    assert_eq!(
        store.seen_count(Source::Codex).unwrap(),
        3,
        "only the 46-day-old one goes"
    );
    // and a later read forgets what has aged out meanwhile
    let mut later = ReadOutcome::empty(
        Source::Codex,
        Iso::from_millis(now.millis() + 10 * day).unwrap(),
    );
    later.seen = vec![(5, later.read_at)];
    store.commit_read(&later, SpoolLimits::default()).unwrap();
    assert_eq!(
        store.seen_count(Source::Codex).unwrap(),
        3,
        "1, 2 stay (10d and 40d), 3 and 4 go, 5 comes"
    );
}

#[test]
fn migration_2_keeps_what_was_buffered_and_dates_it_as_entering_now() {
    let dir = tempfile::tempdir().unwrap();
    // a database as the first version left it: schema 1, with an item in the buffer
    {
        let db = Connection::open(dir.path().join("state.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
             CREATE TABLE sync_state(key TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
             CREATE TABLE rejected(code TEXT PRIMARY KEY, count INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE source(name TEXT PRIMARY KEY, enabled_since TEXT, observed_until TEXT,
                last_read_at TEXT, untested_version TEXT) WITHOUT ROWID;
             CREATE TABLE cursor(source TEXT, key TEXT, data TEXT, PRIMARY KEY(source, key)) WITHOUT ROWID;
             CREATE TABLE unsupported_file(source TEXT, path TEXT, PRIMARY KEY(source, path)) WITHOUT ROWID;
             CREATE TABLE seen(source TEXT, key_hash INTEGER, occurred_ms INTEGER NOT NULL,
                PRIMARY KEY(source, key_hash)) WITHOUT ROWID;
             CREATE TABLE spool(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE pending_coverage(id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
             INSERT INTO spool VALUES (7, '{\"source\":\"codex\"}');
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(user_version(dir.path()), 9);
    let items = store
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, 7, "the id is kept, so the order is");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!(
        (now - items[0].queued_at).abs() < 60_000,
        "it counts as entering now"
    );
}

#[test]
fn an_item_put_back_after_the_table_was_emptied_still_goes_after_everything_this_run_found() {
    use spendbranch::infra::store::{Change, Queued};
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .commit_read(
            &outcome_of(&["a", "b", "c"]),
            spendbranch::infra::store::SpoolLimits::default(),
        )
        .unwrap();
    let end = store.queue_end().unwrap();
    let all = store
        .queued(&["codex"], end, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(all.len(), 3);
    // everything leaves except that the first goes back: the table is empty in between
    store
        .apply(&Change {
            remove_items: vec![all[1].id, all[2].id],
            requeue: vec![Queued { ..all[0].clone() }],
            ..Change::default()
        })
        .unwrap();
    assert!(
        store
            .queued(&["codex"], end, crate::uploads::any_date(), 10)
            .unwrap()
            .is_empty(),
        "not found again this run"
    );
    let back = store
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    assert_eq!(back.len(), 1);
    assert!(back[0].id > end);
    assert_eq!(back[0].queued_at, all[0].queued_at, "its age is kept");
}

fn outcome_of(ids: &[&str]) -> spendbranch::sources::outcome::ReadOutcome {
    let mut o = spendbranch::sources::outcome::ReadOutcome::empty(
        spendbranch::contract::Source::Codex,
        spendbranch::contract::Iso::from_millis(1_790_000_000_000).unwrap(),
    );
    o.observations = ids.iter().map(|i| observation(i)).collect();
    o
}

fn plan(conn: &Connection, sql: &str) -> String {
    let mut q = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = q.query_map([], |r| r.get::<_, String>(3)).unwrap();
    rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("; ")
}

#[test]
fn the_buffer_is_read_by_source_and_old_keys_deleted_by_age_through_indexes() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    let conn = Connection::open(dir.path().join("state.db")).unwrap();
    for (sql, index) in [
        (
            "SELECT id, payload, queued_at FROM spool WHERE id <= 9 \
             AND json_extract(payload, '$.source') = 'codex' ORDER BY id LIMIT 5",
            "spool_source",
        ),
        (
            "SELECT COUNT(*) FROM spool WHERE json_extract(payload, '$.source') = 'codex'",
            "spool_source",
        ),
        (
            "SELECT id, payload FROM pending_coverage \
             WHERE json_extract(payload, '$.source') = 'codex' ORDER BY id LIMIT 5",
            "pending_coverage_source",
        ),
        (
            "DELETE FROM seen WHERE source = 'codex' AND occurred_ms < 5",
            "seen_age",
        ),
    ] {
        let p = plan(&conn, sql);
        assert!(p.contains(index), "{sql}: {p}");
    }
}

#[test]
fn the_size_of_the_buffer_is_kept_by_the_database_on_every_change() {
    use spendbranch::infra::store::{Change, Queued, SpoolLimits};
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let conn = Connection::open(dir.path().join("state.db")).unwrap();
    let check = || {
        let kept: (i64, i64) = conn
            .query_row("SELECT items, bytes FROM spool_size", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        let real: (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(payload) + 1), 0) FROM spool",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(kept, real);
        kept
    };
    assert_eq!(check(), (0, 0));
    store
        .commit_read(&outcome_of(&["a", "b", "c", "d"]), SpoolLimits::default())
        .unwrap();
    assert_eq!(check().0, 4);
    let all = store
        .queued(&["codex"], i64::MAX, crate::uploads::any_date(), 10)
        .unwrap();
    store
        .apply(&Change {
            remove_items: vec![all[1].id],
            requeue: vec![Queued { ..all[0].clone() }],
            ..Change::default()
        })
        .unwrap();
    assert_eq!(check().0, 3);
    store
        .apply(&Change {
            discard_sessions: [("codex".into(), "s".into())].into(),
            ..Change::default()
        })
        .unwrap();
    check();
    // The ceiling goes by the kept size: a buffer one byte short of room refuses the read.
    store
        .commit_read(&outcome_of(&["d"]), SpoolLimits::default())
        .unwrap();
    let (_, bytes) = check();
    let room = SpoolLimits {
        items: 100,
        bytes: bytes as u64,
    };
    assert_eq!(
        store.commit_read(&outcome_of(&["e"]), room).unwrap(),
        spendbranch::infra::store::Commit::Full
    );
}

/// The most the buffer takes in these tests: two items.
const TWO: spendbranch::infra::store::SpoolLimits = spendbranch::infra::store::SpoolLimits {
    items: 2,
    bytes: u64::MAX,
};

#[test]
fn a_read_bigger_than_the_whole_buffer_goes_in_when_nothing_of_its_agent_waits() {
    use spendbranch::infra::store::{Commit, SpoolLimits};
    let by_size = SpoolLimits {
        items: u64::MAX,
        bytes: 10,
    };
    for limits in [TWO, by_size] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let first = outcome_of(&["a", "b", "c"]);
        assert_eq!(store.commit_read(&first, limits).unwrap(), Commit::Stored);
        assert_eq!(store.pending_counts().unwrap().0, 3);
        // What comes next waits for room, big or small.
        for next in [&["d"][..], &["d", "e", "f"]] {
            let next = outcome_of(next);
            assert_eq!(store.commit_read(&next, limits).unwrap(), Commit::Full);
        }
        assert_eq!(store.pending_counts().unwrap().0, 3);
    }
}

#[test]
fn what_waits_of_another_agent_does_not_keep_a_big_read_out_forever() {
    use spendbranch::contract::Source;
    use spendbranch::infra::store::Commit;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    // Waiting for an authorization that may never come.
    assert_eq!(
        store.commit_read(&outcome_of(&["a", "b"]), TWO).unwrap(),
        Commit::Stored
    );
    let of_claude = |ids: &[&str]| {
        let mut read = outcome_of(ids);
        read.source = Source::ClaudeCode;
        for o in &mut read.observations {
            o.source = Source::ClaudeCode;
        }
        read
    };
    // A read that would fit in an empty buffer waits for its turn, as always.
    assert_eq!(
        store.commit_read(&of_claude(&["c"]), TWO).unwrap(),
        Commit::Full
    );
    assert_eq!(
        store
            .commit_read(&of_claude(&["c", "d", "e"]), TWO)
            .unwrap(),
        Commit::Stored
    );
    assert_eq!(store.pending_counts().unwrap().0, 5);
}

#[test]
fn migration_3_counts_what_was_already_buffered() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut store = Store::open(dir.path()).unwrap();
        store
            .commit_read(
                &outcome_of(&["a", "b"]),
                spendbranch::infra::store::SpoolLimits::default(),
            )
            .unwrap();
    }
    // back to schema 2, as the previous build left it
    {
        let db = Connection::open(dir.path().join("state.db")).unwrap();
        db.execute_batch(
            "DROP TRIGGER spool_size_insert; DROP TRIGGER spool_size_delete;
             DROP TRIGGER spool_size_update; DROP TABLE spool_size;
             DROP INDEX spool_source; DROP INDEX pending_coverage_source; DROP INDEX seen_age;
             ALTER TABLE source DROP COLUMN paused; ALTER TABLE source DROP COLUMN skip_before;
             ALTER TABLE source DROP COLUMN turned_off;
             DROP TABLE folder_rule; ALTER TABLE spool DROP COLUMN folder;
             ALTER TABLE spool DROP COLUMN begun_in;
             DROP TABLE folder_repository; DROP TABLE session_account;
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(user_version(dir.path()), 9);
    assert_eq!(store.pending_counts().unwrap().0, 2);
    let conn = Connection::open(dir.path().join("state.db")).unwrap();
    let items: i64 = conn
        .query_row("SELECT items FROM spool_size", [], |r| r.get(0))
        .unwrap();
    assert_eq!(items, 2);
}

#[test]
fn windows_gets_the_address_to_open_in_quotes_and_nothing_that_could_leave_them() {
    // Without them `explorer` takes a `?code=` for options of its own and opens Documents.
    assert_eq!(
        browser::quoted("https://spend.example/devices/pair?code=BCDF-GHJK").as_deref(),
        Some(r#""https://spend.example/devices/pair?code=BCDF-GHJK""#)
    );
    for url in [
        r#"https://spend.example/"/select,C:"#,
        "https://spend.example/a b",
        "https://spend.example/a\tb",
        "https://spend.example/a\nb",
        "https://spend.example/a\u{0}b",
        "file:///C:/Windows",
        "calc.exe",
    ] {
        assert_eq!(browser::quoted(url), None, "{url:?}");
    }
}

#[test]
fn a_read_that_ends_after_the_logout_does_not_bring_the_repositories_back() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::infra::store::SpoolLimits;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let at = Iso::parse("2026-12-01T10:00:00Z").unwrap();
    let mut outcome = spendbranch::sources::outcome::ReadOutcome::empty(Source::Codex, at);
    outcome.repositories = vec![(7, Some("acme/portal".to_owned()))];
    for (connected, kept) in [(true, 1), (false, 0)] {
        if connected {
            store.meta_set("device_id", "dev-1").unwrap();
        } else {
            store.meta_delete("device_id").unwrap();
            store.forget_repositories().unwrap();
        }
        store.commit_read(&outcome, SpoolLimits::default()).unwrap();
        assert_eq!(store.repositories().unwrap().len(), kept, "{connected}");
    }
}

#[test]
fn a_repository_found_too_late_is_not_remembered() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::sources::folders::Rule;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let at = Iso::parse("2026-12-01T10:00:00Z").unwrap();
    let found = [(7, Some("acme/portal".to_owned()))];
    let kept = |store: &mut Store, version: i64| {
        store
            .remember_repositories(Source::Codex, version, &found, at)
            .unwrap();
        let kept = !store.repositories().unwrap().is_empty();
        store.forget_repositories().unwrap();
        kept
    };
    assert!(!kept(&mut store, 0), "not connected");
    store.meta_set("device_id", "dev-1").unwrap();
    assert!(kept(&mut store, 0));
    store
        .set_folder_rule(&Rule::default(), at.millis())
        .unwrap();
    assert!(!kept(&mut store, 0), "the filter changed meanwhile");
    let version = store.folder_filter().unwrap().version();
    store.pause_source(Source::Codex).unwrap();
    assert!(!kept(&mut store, version), "turned off meanwhile");
}

#[test]
fn the_account_of_a_session_goes_with_what_forgets_the_folders() {
    use spendbranch::contract::{Iso, Source};
    use spendbranch::sources::folders::Rule;
    use spendbranch::sources::outcome::LocalAccount;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let at = Iso::parse("2026-12-01T10:00:00Z").unwrap();
    let account = LocalAccount {
        account: "org_a".into(),
        subscription: false,
    };
    let kept = |store: &Store| {
        let state = store.reader_state(Source::ClaudeCode).unwrap();
        state.session_accounts.len()
    };
    store
        .remember_session_account(0, "s1", &account, at)
        .unwrap();
    assert_eq!(kept(&store), 0, "not connected");
    store.meta_set("device_id", "dev-1").unwrap();
    store
        .remember_session_account(0, "s1", &account, at)
        .unwrap();
    assert_eq!(kept(&store), 1);
    let later = Iso::from_millis(at.millis() + 46 * 24 * 60 * 60 * 1000).unwrap();
    store
        .remember_session_account(0, "s2", &account, later)
        .unwrap();
    assert_eq!(kept(&store), 1, "the old one expired");
    store
        .set_folder_rule(&Rule::default(), at.millis())
        .unwrap();
    assert_eq!(kept(&store), 0, "the filter changed");
    store
        .remember_session_account(0, "s3", &account, later)
        .unwrap();
    assert_eq!(kept(&store), 0, "seen under the old filter");
    let version = store.folder_filter().unwrap().version();
    store
        .remember_session_account(version, "s3", &account, later)
        .unwrap();
    store.pause_source(Source::ClaudeCode).unwrap();
    assert_eq!(kept(&store), 0, "turned off");
}

#[test]
fn what_is_kept_on_this_computer_has_these_limits() {
    use spendbranch::infra::{hook_log, store::SEEN_KEEP_MS, store::SpoolLimits};
    let spool = SpoolLimits::default();
    assert_eq!(SEEN_KEEP_MS, 45 * 24 * 60 * 60 * 1000);
    assert_eq!((spool.items, spool.bytes), (100_000, 50 * 1024 * 1024));
    assert_eq!(hook_log::MAX_BYTES, 1024 * 1024);
}

#[cfg(unix)]
#[test]
fn a_system_tool_that_hangs_is_stopped_and_a_talkative_one_is_heard_in_full() {
    use spendbranch::infra::system::run_within;
    use std::time::{Duration, Instant};
    let began = Instant::now();
    // The tool leaves a child behind that keeps its output open.
    let hung = run_within(
        Duration::from_millis(200),
        "sh",
        &["-c", "sleep 30 & sleep 30"],
        None,
    );
    assert_eq!(hung.err().unwrap().kind(), std::io::ErrorKind::TimedOut);
    assert!(began.elapsed() < Duration::from_secs(5));
    let text = "x".repeat(300_000);
    let ran = run_within(
        Duration::from_secs(30),
        "sh",
        &["-c", "tee /dev/stderr; exit 3"],
        Some(&text),
    )
    .unwrap();
    assert_eq!((ran.code, ran.stdout.len()), (3, 300_000));
    assert_eq!(ran.stderr.len(), 300_000);
}

#[test]
fn what_sqlite_says_becomes_what_the_person_can_do() {
    use spendbranch::infra::store::Error;
    let said = |code: i32| {
        let code = rusqlite::ffi::Error::new(code);
        Error::Sqlite(rusqlite::Error::SqliteFailure(code, None)).to_string()
    };
    assert!(said(rusqlite::ffi::SQLITE_BUSY).contains("try again in a moment"));
    assert!(said(rusqlite::ffi::SQLITE_FULL).contains("disk is full"));
    assert!(said(rusqlite::ffi::SQLITE_READONLY).contains("permissions"));
    assert!(said(rusqlite::ffi::SQLITE_CORRUPT).contains("damaged"));
}

#[test]
fn a_damaged_state_says_that_the_program_goes_and_the_device_stays() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("state.db"), "not a database".repeat(400)).unwrap();
    let said = match spendbranch::infra::store::Store::open(dir.path()) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("opened"),
    };
    assert!(said.contains("My devices"), "{said}");
    assert!(said.contains("install again"), "{said}");
}

#[test]
fn what_was_refused_goes_a_week_after_the_last_refusal() {
    use spendbranch::contract::Iso;
    use spendbranch::infra::store::Change;
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let refused = Change {
        rejected: vec![("VALIDATION_FAILED".into(), 2)],
        ..Change::default()
    };
    store.apply(&refused).unwrap();
    let now = spendbranch::infra::clock::now_ms();
    // What every upload does first.
    let upload = |store: &mut Store, at: i64| {
        store
            .drop_ahead(Iso::from_millis(at).unwrap(), at, DAY)
            .unwrap();
        store.rejected_counts().unwrap()
    };
    let two = [("VALIDATION_FAILED".to_owned(), 2)];
    assert_eq!(upload(&mut store, now + 6 * DAY), two);
    assert!(upload(&mut store, now + 8 * DAY).is_empty());
    // It starts from zero, not from what was forgotten.
    store.apply(&refused).unwrap();
    assert_eq!(upload(&mut store, now), two);
    // Counted by a version that did not say when: a week from the first upload that sees it.
    store.sync_delete(&["rejectedAt"]).unwrap();
    assert_eq!(upload(&mut store, now + 30 * DAY), two);
    assert_eq!(upload(&mut store, now + 36 * DAY), two);
    assert!(upload(&mut store, now + 38 * DAY).is_empty());
}
