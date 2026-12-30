//! `update`: the newest release, checked against its SHA-256 and put where the program runs from.
//! The archives are real ones, packed and unpacked by the system's own `tar`, like a release's.
use crate::rig::Rig;
use sha2::{Digest, Sha256};
use spendbranch::cli::VERSION;
use spendbranch::infra::{
    system::{Platform, Real, System},
    update::{swap, target},
};
use spendbranch::update::{Version, find};
use std::{
    fs,
    path::{Path, PathBuf},
};

const NEW: &str = "99.1.0";

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "spendbranch.exe"
    } else {
        "spendbranch"
    }
}

/// A rig whose program is a real file, and a release folder next to it.
struct Release {
    rig: Rig,
    folder: PathBuf,
    archive: String,
}

impl Release {
    /// A release of `version` holding a program whose bytes are `new program`.
    fn of(version: &str) -> Self {
        Self::with(version, &[])
    }

    /// The same, with `more` files next to the program.
    fn with(version: &str, more: &[&str]) -> Self {
        let mut rig = Rig::new();
        let bin = rig.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        rig.system.exe = bin.join(exe_name());
        rig.system.platform = Platform::current();
        fs::write(&rig.system.exe, "old program").unwrap();
        rig.system.answer("--version", 0, &format!("{version}\n"));

        let folder = rig.dir.path().join("release");
        fs::create_dir(&folder).unwrap();
        let name = format!("spendbranch-{version}-{}", target(Platform::current()));
        let stage = rig.dir.path().join("stage");
        let archive = if cfg!(windows) {
            fs::create_dir(&stage).unwrap();
            for file in more.iter().chain(&[exe_name()]) {
                fs::write(stage.join(file), "new program").unwrap();
            }
            format!("{name}.zip")
        } else {
            fs::create_dir_all(stage.join(&name)).unwrap();
            fs::write(stage.join(&name).join(exe_name()), "new program").unwrap();
            format!("{name}.tar.gz")
        };
        let target = folder.join(&archive);
        let mut args = vec![
            "-a",
            "-cf",
            target.to_str().unwrap(),
            "-C",
            stage.to_str().unwrap(),
            if cfg!(windows) { exe_name() } else { &name },
        ];
        args.extend(more);
        let packed = Real
            .run(
                &spendbranch::infra::update::tar(&|k| std::env::var(k).ok()),
                &args,
                None,
            )
            .unwrap();
        assert_eq!(packed.code, 0, "{}", packed.stderr);
        let release = Self {
            rig,
            folder,
            archive,
        };
        release.sums(&hash(&release.folder.join(&release.archive)));
        release
    }

    fn sums(&self, sha: &str) {
        let text = format!(
            "{}  spendbranch-{NEW}-plan9-x64.tar.gz\n{sha}  {}\n{}  install.sh\n",
            "0".repeat(64),
            self.archive,
            "1".repeat(64)
        );
        fs::write(self.folder.join("SHA256SUMS"), text).unwrap();
    }

    fn update(&self) -> crate::rig::Out {
        let from = self.folder.to_str().unwrap();
        self.rig.run_with(
            &["update"],
            "",
            false,
            &[("SPENDBRANCH_DOWNLOAD_URL", from)],
        )
    }

    fn program(&self) -> String {
        fs::read_to_string(&self.rig.system.exe).unwrap()
    }

    /// What the program's folder holds: an update leaves nothing of its own behind.
    fn beside(&self) -> Vec<String> {
        fs::read_dir(self.rig.system.exe.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn untouched(&self, out: &crate::rig::Out, why: &str) {
        assert_eq!(out.code, 1, "{}", out.text);
        assert!(out.text.contains(why), "{}", out.text);
        assert_eq!(self.program(), "old program");
        assert_eq!(self.beside(), [exe_name()]);
    }
}

fn hash(file: &Path) -> String {
    Sha256::digest(fs::read(file).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn a_newer_release_is_checked_and_takes_the_place_of_the_program() {
    let r = Release::of(NEW);
    let out = r.update();
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(r.program(), "new program");
    assert_eq!(r.beside(), [exe_name()]);
    for line in [
        format!("[ok] Download    {}", r.archive),
        "[ok] Verify      checksum verified (SHA-256)".into(),
        format!("· {NEW} (was {VERSION})"),
    ] {
        assert!(out.text.contains(&line), "no {line:?} in\n{}", out.text);
    }
}

/// The program the schedule runs on Windows comes along, whether or not it was there before.
#[cfg(windows)]
#[test]
fn the_program_of_the_schedule_is_updated_too() {
    const HELPER: &str = "spendbranchw.exe";
    for before in [None, Some("old helper")] {
        let r = Release::with(NEW, &[HELPER]);
        let helper = r.rig.system.exe.with_file_name(HELPER);
        if let Some(text) = before {
            fs::write(&helper, text).unwrap();
        }
        let out = r.update();
        assert_eq!(out.code, 0, "{}", out.text);
        assert_eq!(r.program(), "new program");
        assert_eq!(fs::read_to_string(&helper).unwrap(), "new program");
        assert_eq!(r.beside().len(), 2, "{:?}", r.beside());
    }
}

/// An update cut short (the computer turned off) leaves its folder; one that runs now has its own.
#[test]
fn what_an_update_cut_short_left_behind_goes_with_the_next_one() {
    let r = Release::of(NEW);
    let bin = r.rig.system.exe.parent().unwrap().to_owned();
    let left = |name: &str, hours: u64| {
        let folder = bin.join(name);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("half"), "x").unwrap();
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
        #[cfg(unix)]
        fs::File::open(&folder).unwrap().set_modified(then).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            fs::OpenOptions::new()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&folder)
                .unwrap()
                .set_modified(then)
                .unwrap();
        }
    };
    left(".spendbranch-update-1", 48);
    left(".spendbranch-update-2", 0);
    left(".spendbranch-update-mine", 48);
    assert_eq!(r.update().code, 0);
    let mut beside = r.beside();
    beside.sort();
    assert_eq!(
        beside,
        [
            ".spendbranch-update-2",
            ".spendbranch-update-mine",
            exe_name()
        ]
    );
}

#[test]
fn a_wrong_checksum_changes_nothing() {
    let r = Release::of(NEW);
    r.sums(&"a".repeat(64));
    let out = r.update();
    r.untouched(&out, "checksum");
    assert!(
        r.rig.system.ran.borrow().is_empty(),
        "nothing unverified is unpacked or run"
    );
}

#[test]
fn a_program_that_does_not_run_here_or_is_another_version_changes_nothing() {
    for (code, says) in [(126, ""), (0, "98.0.0\n")] {
        let r = Release::of(NEW);
        r.rig.system.answer("--version", code, says);
        let out = r.update();
        r.untouched(&out, "does not run on this computer");
    }
}

#[test]
fn the_newest_version_already_here_downloads_nothing() {
    for version in [VERSION, "0.1.0"] {
        let r = Release::of(version);
        fs::remove_file(r.folder.join(&r.archive)).unwrap();
        let out = r.update();
        assert_eq!(out.code, 0, "{}", out.text);
        assert_eq!(
            out.text,
            format!("spendbranch {VERSION} is the newest version.\n")
        );
        assert_eq!(r.program(), "old program");
    }
}

#[test]
fn a_release_without_a_build_for_this_computer_says_so() {
    let r = Release::of(NEW);
    fs::write(
        r.folder.join("SHA256SUMS"),
        format!("{}  spendbranch-{NEW}-plan9-x64.tar.gz\n", "0".repeat(64)),
    )
    .unwrap();
    let out = r.update();
    r.untouched(&out, target(Platform::current()).as_str());
}

#[test]
fn a_download_that_is_not_https_is_refused() {
    let r = Release::of(NEW);
    let out = r.rig.run_with(
        &["update"],
        "",
        false,
        &[("SPENDBRANCH_DOWNLOAD_URL", "http://127.0.0.1:9/x")],
    );
    r.untouched(&out, "only https://");
}

#[test]
fn status_names_a_newer_version_and_nothing_else_about_versions() {
    use serde_json::json;
    let line = format!("New version    {NEW} is available: run `spendbranch update`");
    let rig = Rig::ready();
    for (cli, shown) in [
        (Some(json!({ "latestVersion": NEW })), true),
        (Some(json!({ "latestVersion": VERSION })), false),
        (Some(json!({ "latestVersion": "0.1.0" })), false),
        (Some(json!({ "latestVersion": "99\u{1b}[2J" })), false),
        (Some(json!({ "latestVersion": 99 })), false),
        (Some(json!({})), false),
        (Some(json!(null)), false),
        (Some(json!("99.1.0")), false),
        (None, false),
    ] {
        rig.server.configure(|s| s.script.cli = cli.clone());
        let out = rig.run(&["status"]);
        assert_eq!(out.code, 0, "{cli:?}: {}", out.text);
        assert_eq!(out.text.contains(&line), shown, "{cli:?}: {}", out.text);
        assert_eq!(out.text.contains("New version"), shown, "{cli:?}");
    }
}

#[test]
fn versions_are_ordered_like_releases() {
    let v = |t: &str| Version::parse(t).unwrap();
    let ordered = [
        "0.2.0-rc.2",
        "0.2.0-rc.10",
        "0.2.0",
        "0.3.0-rc.1",
        "0.3.0",
        "0.10.0",
        "1.0.0",
    ];
    for pair in ordered.windows(2) {
        assert!(v(pair[0]) < v(pair[1]), "{pair:?}");
    }
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "v1.2.3",
        "1.2.x",
        "1.2.3-",
        "1.2.3-a/b",
        "1.2.3 ",
        "+1.2.3",
        "1.2.3\n",
        "1.2.99999999999999999999999",
    ] {
        assert!(Version::parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn only_a_whole_line_of_the_sums_names_an_archive() {
    let sha = "AB".repeat(32);
    let found = find(
        &format!("{sha} *spendbranch-0.3.0-linux-x64.tar.gz\n"),
        "linux-x64",
    )
    .unwrap();
    assert_eq!(found.version.to_string(), "0.3.0");
    assert_eq!(found.sha256, "ab".repeat(32));
    for line in [
        "abc  spendbranch-0.3.0-linux-x64.tar.gz".to_owned(),
        format!("{sha}  ../spendbranch-0.3.0-linux-x64.tar.gz"),
        format!("{sha}  spendbranch-0.3.0/../x-linux-x64.tar.gz"),
        format!("{sha}  spendbranch-0.3.0-linux-x64.tar.gz.sig"),
        format!("{sha}  spendbranch-0.3.0-linux-arm64.tar.gz"),
    ] {
        assert!(find(&line, "linux-x64").is_none(), "{line}");
    }
}

/// Windows cannot overwrite a running .exe, only rename it.
#[cfg(windows)]
#[test]
fn a_running_program_is_swapped() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("spendbranch.exe");
    let root = std::env::var("SystemRoot").unwrap();
    fs::copy(format!(r"{root}\System32\PING.EXE"), &exe).unwrap();
    let mut running = std::process::Command::new(&exe)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let new = dir.path().join("new.exe");
    fs::write(&new, "first").unwrap();
    let first = swap(&new, &exe);
    running.kill().unwrap();
    running.wait().unwrap();
    first.unwrap();
    assert_eq!(fs::read_to_string(&exe).unwrap(), "first");
    // The one moved aside was running: the next update is who deletes it.
    let old = dir.path().join("spendbranch.exe.old");
    assert!(old.exists());
    fs::write(&new, "second").unwrap();
    swap(&new, &exe).unwrap();
    assert_eq!(fs::read_to_string(&exe).unwrap(), "second");
    assert!(!old.exists());
}

/// `relay` stays open for days: the program an earlier update moved aside may still be running, and
/// then this one has nowhere to go.
#[cfg(windows)]
#[test]
fn when_the_program_moved_aside_still_runs_the_update_says_to_close_the_relay() {
    let r = Release::of(NEW);
    let old = r.rig.system.exe.with_file_name("spendbranch.exe.old");
    let root = std::env::var("SystemRoot").unwrap();
    fs::copy(format!(r"{root}\System32\PING.EXE"), &old).unwrap();
    let mut running = std::process::Command::new(&old)
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let out = r.update();
    running.kill().unwrap();
    running.wait().unwrap();
    assert_eq!(out.code, 1, "{}", out.text);
    assert!(
        out.text.contains("close `spendbranch relay`"),
        "{}",
        out.text
    );
    assert_eq!(r.program(), "old program");
    assert_eq!(r.update().code, 0);
    assert_eq!(r.program(), "new program");
}

#[test]
fn a_swap_that_fails_leaves_the_program_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(exe_name());
    fs::write(&exe, "old program").unwrap();
    assert!(swap(&dir.path().join("missing"), &exe).is_err());
    assert_eq!(fs::read_to_string(&exe).unwrap(), "old program");
}
