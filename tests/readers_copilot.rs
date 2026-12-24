//! GitHub Copilot reader, against temporary folders only (never the real VS Code data).
use serde_json::json;
use spendbranch::contract::Iso;
use spendbranch::infra::store::{SpoolLimits, Store};
use spendbranch::readers::copilot::{Config, read};
use spendbranch::sources::{
    Source,
    folders::{Folder, Mode, Rule},
    outcome::ReadOutcome,
};
use std::{fs, path::Path, path::PathBuf, process::Command};

const AT: i64 = 1_765_879_200_000;

struct Rig {
    root: tempfile::TempDir,
    store: Store,
    _data: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        Rig {
            root: tempfile::tempdir().unwrap(),
            store: Store::open(data.path()).unwrap(),
            _data: data,
        }
    }

    /// A repository with an `origin`. `None` without git.
    fn repository(&self, name: &str) -> Option<PathBuf> {
        let dir = self.root.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init", "-q"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/portal.git",
            ],
        ] {
            let done = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .ok()?;
            assert!(done.status.success());
        }
        Some(dir)
    }

    /// One chat made in `folder`, as VS Code keeps it.
    fn chat(&self, id: &str, folder: &Path) {
        let storage = self.root.path().join("storage").join(id);
        fs::create_dir_all(storage.join("chatSessions")).unwrap();
        let uri = uri_of(folder);
        fs::write(
            storage.join("workspace.json"),
            json!({"folder": uri}).to_string(),
        )
        .unwrap();
        let lines = [
            json!({"kind": 0, "v": {"sessionId": id}}),
            json!({"kind": 2, "v": [{"requestId": id, "responseId": id, "timestamp": AT,
                "modelId": "gpt-4o", "promptTokens": 10, "completionTokens": 5}]}),
        ];
        fs::write(
            storage.join("chatSessions/chat.jsonl"),
            lines.map(|l| l.to_string()).join("\n"),
        )
        .unwrap();
    }

    fn rule(&mut self, mode: Mode, folder: &Path) {
        let folders = vec![Folder {
            path: folder.to_str().unwrap().to_owned(),
            real: None,
        }];
        self.store
            .set_folder_rule(&Rule { mode, folders }, 0)
            .unwrap();
    }

    fn read(&self) -> ReadOutcome {
        let config = Config {
            root: self.root.path().to_path_buf(),
            chat_roots: vec![self.root.path().join("storage")],
            home: Some(self.root.path().join("home")),
        };
        let state = self.store.reader_state(Source::Copilot).unwrap();
        read(&config, &state, Iso::from_millis(AT + 60_000).unwrap())
    }
}

/// The folder as VS Code writes it: everything but letters, digits, `/` and `-_.~` is escaped.
fn uri_of(folder: &Path) -> String {
    let path = folder.to_str().unwrap().replace('\\', "/");
    let escaped: String = path
        .bytes()
        .map(|b| match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => char::from(b).to_string(),
            b if b.is_ascii_alphanumeric() => char::from(b).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect();
    format!("file:///{}", escaped.trim_start_matches('/'))
}

fn repositories(outcome: &ReadOutcome) -> Vec<Option<String>> {
    outcome
        .observations
        .iter()
        .map(|o| o.repository.as_ref().map(|r| r.as_str().to_owned()))
        .collect()
}

#[test]
fn a_chat_has_the_repository_of_its_folder_whatever_the_name() {
    for name in ["portal", "my work/ação (2)"] {
        let rig = Rig::new();
        let Some(folder) = rig.repository(name) else {
            return; // no git on this machine
        };
        rig.chat("c1", &folder);
        assert_eq!(
            repositories(&rig.read()),
            [Some("github.com/acme/portal".into())],
            "{name}"
        );
    }
}

#[test]
fn a_folder_removed_after_a_read_keeps_its_repository() {
    let mut rig = Rig::new();
    let Some(folder) = rig.repository("tree") else {
        return;
    };
    rig.chat("c1", &folder);
    let first = rig.read();
    rig.store
        .commit_read(&first, SpoolLimits::default())
        .unwrap();
    fs::remove_dir_all(&folder).unwrap();
    assert_eq!(
        repositories(&rig.read()),
        [Some("github.com/acme/portal".into())]
    );
}

#[test]
fn a_folder_left_out_is_neither_collected_nor_asked_about() {
    let mut rig = Rig::new();
    let (Some(work), Some(play)) = (rig.repository("work"), rig.repository("play")) else {
        return;
    };
    rig.chat("w", &work);
    rig.chat("p", &play);
    for (mode, folder) in [(Mode::Except, &play), (Mode::Only, &work)] {
        rig.rule(mode, folder);
        let out = rig.read();
        let sessions: Vec<_> = out
            .observations
            .iter()
            .map(|o| o.external_session_id.as_str())
            .collect();
        assert_eq!(sessions, ["w"]);
        assert_eq!(
            out.repositories.len(),
            1,
            "only the collected folder was asked about"
        );
    }
}

#[test]
fn what_waits_to_be_sent_leaves_when_its_folder_is_left_out() {
    let mut rig = Rig::new();
    let play = rig.root.path().join("play");
    fs::create_dir_all(&play).unwrap();
    rig.chat("p", &play);
    let out = rig.read();
    rig.store.commit_read(&out, SpoolLimits::default()).unwrap();
    assert_eq!(rig.store.pending_counts().unwrap().0, 1);
    rig.rule(Mode::Except, &play);
    assert_eq!(rig.store.pending_counts().unwrap().0, 0);
}
