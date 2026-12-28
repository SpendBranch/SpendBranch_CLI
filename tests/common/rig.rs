//! The in-process harness shared by the journey tests: a fake server, a data folder, and a
//! `run` that gives the command its keyboard, sleep and browser. Nothing waits, opens a
//! browser or touches the real keychain.
#![allow(dead_code)]
use crate::fake_server::FakeServer;
use serde_json::json;
use spendbranch::cli::{self, Io};
use spendbranch::infra::{
    keys::{KeyFiles, KeyStore, Slot},
    store::Store,
    system::{Platform, Ran, Real, System},
};
use spendbranch::sources::{claude_code, codex};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    io::{self, Cursor},
    path::{Path, PathBuf},
};

pub struct Out {
    pub code: i32,
    pub text: String,
    /// Every pause the command asked for, in seconds.
    pub sleeps: Vec<u64>,
    pub opened: Vec<String>,
}

/// Processes that never run: what was asked of them is recorded, and the tools answer as told
/// (everything succeeds with no output unless said otherwise).
/// (program, arguments, stdin)
pub type ToolCall = (String, Vec<String>, Option<String>);

pub struct FakeSystem {
    pub exe: PathBuf,
    pub stdin: RefCell<Option<Vec<u8>>>,
    pub stdin_reads: Cell<u32>,
    /// (program, arguments, log file) of every detached start.
    pub spawned: RefCell<Vec<(PathBuf, Vec<String>, PathBuf)>>,
    /// (program, arguments, stdin) of every tool run.
    pub ran: RefCell<Vec<ToolCall>>,
    /// Answers by the start of `"program arguments"`: the code and what it says, on standard
    /// error when it fails.
    pub answers: RefCell<HashMap<String, (i32, String)>>,
    /// Programs that do not exist on this machine.
    pub missing: RefCell<HashSet<String>>,
    /// The system this pretends to be; Linux unless a test says otherwise, whatever runs it.
    pub platform: Platform,
    /// Every program file `uninstall` asked to delete (nothing is deleted).
    pub removed: RefCell<Vec<PathBuf>>,
}

impl FakeSystem {
    pub fn new() -> Self {
        Self {
            exe: PathBuf::from(EXE),
            stdin: RefCell::new(None),
            stdin_reads: Cell::new(0),
            spawned: RefCell::default(),
            ran: RefCell::default(),
            answers: RefCell::new(HashMap::from([(
                "whoami /user".to_owned(),
                (0, format!("\"pc\\\\me\",\"{SID}\"\r\n")),
            )])),
            missing: RefCell::default(),
            platform: Platform::Linux,
            removed: RefCell::default(),
        }
    }

    pub fn answer(&self, key: &str, code: i32, stdout: &str) {
        self.answers
            .borrow_mut()
            .insert(key.to_owned(), (code, stdout.to_owned()));
    }

    pub fn tool_calls(&self, program: &str) -> Vec<Vec<String>> {
        self.ran
            .borrow()
            .iter()
            .filter(|(p, ..)| p == program)
            .map(|(_, a, _)| a.clone())
            .collect()
    }
}

/// The Windows user this pretends to be.
pub const SID: &str = "S-1-5-21-1-2-3-1001";

impl System for FakeSystem {
    fn platform(&self) -> Platform {
        self.platform
    }
    fn exe(&self) -> io::Result<PathBuf> {
        Ok(self.exe.clone())
    }
    fn stdin_brief(&self) -> Option<Vec<u8>> {
        self.stdin_reads.set(self.stdin_reads.get() + 1);
        self.stdin.borrow().clone()
    }
    fn spawn_detached(&self, exe: &Path, args: &[&str], log: &Path) -> io::Result<()> {
        self.spawned.borrow_mut().push((
            exe.to_path_buf(),
            args.iter().map(|a| a.to_string()).collect(),
            log.to_path_buf(),
        ));
        Ok(())
    }
    fn stopped(&self) -> bool {
        true
    }
    fn remove_program(&self, exe: &Path) -> io::Result<()> {
        self.removed.borrow_mut().push(exe.to_path_buf());
        Ok(())
    }
    fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> io::Result<Ran> {
        if self.missing.borrow().contains(program) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "not found"));
        }
        // A task definition is a file that is gone afterwards: what it held is kept as the input.
        let task = args
            .iter()
            .position(|a| *a == "/XML")
            .filter(|_| args[0] == "/Create")
            .map(|at| utf16(&std::fs::read(args[at + 1]).unwrap()));
        self.ran.borrow_mut().push((
            program.to_owned(),
            args.iter().map(|a| a.to_string()).collect(),
            task.or(stdin.map(str::to_owned)),
        ));
        // Unpacking is the one tool that really runs: what it leaves on disk is what is tested.
        if args.first() == Some(&"-xf") {
            return Real.run(program, args, stdin);
        }
        // The longest key that starts the command line wins; a program asked only for its
        // version answers to "--version", since its path is not known beforehand.
        let line = match args {
            ["--version"] => "--version".to_owned(),
            _ => format!("{program} {}", args.join(" ")),
        };
        let (code, stdout) = self
            .answers
            .borrow()
            .iter()
            .filter(|(k, _)| line.starts_with(k.as_str()))
            .max_by_key(|(k, _)| k.len())
            .map_or((0, String::new()), |(_, v)| v.clone());
        let (stdout, stderr) = match code {
            0 => (stdout, String::new()),
            _ => (String::new(), stdout),
        };
        Ok(Ran {
            code,
            stdout,
            stderr,
        })
    }
}

/// The text of a UTF-16 file with its mark, as Windows reads a task definition.
fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    assert_eq!(units.first(), Some(&0xFEFF), "no UTF-16 mark");
    String::from_utf16(&units[1..]).unwrap()
}

/// Something done to the data folder.
pub type Change = Box<dyn FnOnce(&Path)>;

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub server: FakeServer,
    pub system: FakeSystem,
    /// What happens on the machine while the command waits, once.
    pub meanwhile: RefCell<Option<Change>>,
    /// How wide its terminal is; wide enough when not said.
    pub columns: Cell<Option<u16>>,
}

impl Rig {
    pub fn new() -> Self {
        let server = FakeServer::start();
        server.configure(|s| s.script.approve_at_poll = Some(2));
        Self {
            dir: tempfile::tempdir().unwrap(),
            server,
            system: FakeSystem::new(),
            meanwhile: RefCell::default(),
            columns: Cell::new(None),
        }
    }

    /// A `sync` that finds the lock held is run again for a short while. The tests share one
    /// process: a child another test forks (before its `exec`) holds a copy of every open file,
    /// so it can keep this test's `sync.lock` locked a moment after the command dropped it.
    /// The lock rule itself is proven in `tests/cli.rs`, which does not use this harness.
    pub fn run_with(&self, args: &[&str], input: &str, tty: bool, extra: &[(&str, &str)]) -> Out {
        let busy = format!("{}\n", spendbranch::cli::messages::SYNC_RUNNING);
        let mut out = self.run_once(args, input, tty, extra);
        for _ in 0..40 {
            if args.first() != Some(&"sync") || out.code != 0 || out.text != busy {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            out = self.run_once(args, input, tty, extra);
        }
        out
    }

    fn run_once(&self, args: &[&str], input: &str, tty: bool, extra: &[(&str, &str)]) -> Out {
        let mut env: HashMap<String, String> = [
            ("SPENDBRANCH_HOME", self.dir.path().to_str().unwrap()),
            ("SPENDBRANCH_KEY_STORE", "file"),
            ("SPENDBRANCH_SERVER", &self.server.base),
            ("HOME", self.dir.path().to_str().unwrap()),
            ("USERPROFILE", self.dir.path().to_str().unwrap()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let (sleeps, opened) = (RefCell::new(vec![]), RefCell::new(vec![]));
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut out = Vec::new();
        let mut keyboard = Cursor::new(input.as_bytes().to_vec());
        let code = cli::run_with(
            &args,
            &|k| env.get(k).cloned(),
            &mut Io {
                out: &mut out,
                input: &mut keyboard,
                sleep: &|d| {
                    sleeps.borrow_mut().push(d.as_secs());
                    if let Some(change) = self.meanwhile.borrow_mut().take() {
                        change(self.dir.path());
                    }
                },
                open_url: &|u| opened.borrow_mut().push(u.to_owned()),
                interactive: tty,
                columns: self.columns.get(),
                system: &self.system,
                name_wait: Some(std::time::Duration::from_millis(120)),
            },
        );
        Out {
            code,
            text: String::from_utf8(out).unwrap(),
            sleeps: sleeps.into_inner(),
            opened: opened.into_inner(),
        }
    }

    pub fn run(&self, args: &[&str]) -> Out {
        self.run_with(args, "y\n", false, &[])
    }

    pub fn store(&self) -> Store {
        Store::open(self.dir.path()).unwrap()
    }

    pub fn key_file(&self, slot: Slot) -> bool {
        KeyFiles::new(self.dir.path()).load(slot).unwrap().is_some()
    }

    pub fn paths_seen(&self) -> Vec<String> {
        self.server.seen().into_iter().map(|s| s.path).collect()
    }
}

pub fn authorize(rig: &Rig) {
    let granted = |source: &str, parser: &str, fields: &[&str]| {
        json!({"source": source, "state": "active", "parserVersion": parser,
               "fields": fields, "windowStart": "2026-11-01T00:00:00Z"})
    };
    rig.server.configure(|s| {
        s.sources = vec![
            granted("claude_code", claude_code::PARSER, &claude_code::FIELDS),
            granted("codex", codex::PARSER, &codex::FIELDS),
        ];
    });
}

/// A valid observation for `source`, in `session`, at `at` (ISO).
pub fn observation(
    source: &str,
    session: &str,
    event: &str,
    at: &str,
) -> spendbranch::contract::UsageObservation {
    let parser = if source == "codex" {
        "codex/v3"
    } else {
        "claude-code/v3"
    };
    serde_json::from_value(json!({
        "source": source, "externalSessionId": session, "externalEventId": event,
        "occurredAt": at, "model": "m", "agentRole": "main",
        "counters": {"inputTokens": 1, "outputTokens": 1, "cacheReadTokens": 0,
                     "cacheWriteTokens": 0, "reasoningTokens": 0},
        "counterOrigin": "reported_delta", "parserVersion": parser
    }))
    .unwrap()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

impl Rig {
    /// Logged in, both sources authorized and turned on.
    pub fn ready() -> Self {
        let rig = Rig::new();
        authorize(&rig);
        assert_eq!(rig.run(&["login"]).code, 0);
        for source in ["claude-code", "codex"] {
            assert_eq!(rig.run(&["enable", source]).code, 0);
        }
        rig
    }

    /// Puts observations in the buffer as if a read at `read_at_ms` had found them.
    pub fn buffer(&self, read_at_ms: i64, items: Vec<spendbranch::contract::UsageObservation>) {
        use spendbranch::contract::{Iso, Source};
        use spendbranch::infra::store::SpoolLimits;
        use spendbranch::sources::outcome::ReadOutcome;
        let mut outcome = ReadOutcome::empty(Source::Codex, Iso::from_millis(read_at_ms).unwrap());
        outcome.observations = items;
        outcome.filter_version = self.store().folder_filter().unwrap().version();
        self.store()
            .commit_read(&outcome, SpoolLimits::default())
            .unwrap();
    }

    pub fn buffered(&self) -> u64 {
        self.store().pending_counts().unwrap().0
    }

    pub fn sync_state(&self, key: &str) -> Option<String> {
        self.store().sync_get(key).unwrap()
    }

    /// Where the systemd units of this rig's home go.
    pub fn unit_dir(&self) -> PathBuf {
        self.dir.path().join(".config/systemd/user")
    }

    /// The environment of this rig's home, plus `extra` variables.
    pub fn env_of(&self, extra: &[(&str, &str)]) -> HashMap<String, String> {
        // Both names of the home folder: which one is read depends on the machine, not the pretend system
        // (and so does where the data folder usually is).
        let home = self.dir.path().to_str().unwrap();
        let names = ["HOME", "USERPROFILE", "APPDATA"];
        let mut env: HashMap<String, String> = names
            .map(|name| (name, home))
            .map(|(k, v)| (k.into(), v.into()))
            .into();
        env.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        env
    }

    /// The scheduler's install, with this rig's `HOME` (and `extra` variables) as the environment.
    pub fn install_schedule(
        &self,
        platform: spendbranch::infra::scheduler::Platform,
        extra: &[(&str, &str)],
    ) -> Result<spendbranch::infra::scheduler::Method, String> {
        let env = self.env_of(extra);
        spendbranch::infra::scheduler::install(
            &self.system,
            &|k| env.get(k).cloned(),
            platform,
            EXE,
            &spendbranch::env::moved_agents(&|k| env.get(k).cloned()),
        )
    }

    /// What Claude Code puts on the hook's stdin for `event`.
    pub fn claude_event(&self, event: &str) {
        *self.system.stdin.borrow_mut() = Some(
            json!({
                "hook_event_name": event, "session_id": "sess-1",
                "transcript_path": "/home/me/PRIVATE-PATH.jsonl", "prompt": "PRIVATE-PROMPT",
            })
            .to_string()
            .into_bytes(),
        );
    }
}

/// The executable the fake `System` reports.
pub const EXE: &str = "/opt/spend branch/spendbranch";

/// A port nothing listens on right now.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// One OTLP log record.
pub fn record(name: &str, attributes: serde_json::Value) -> serde_json::Value {
    json!({"eventName": name, "timeUnixNano": "1767261601000000000", "attributes": attributes})
}

/// An OTLP export with `records`, and the kind of resource attributes that must never leave.
pub fn payload(records: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"resourceLogs": [{"resource": {"attributes": [{"key": "user.email", "value": {"stringValue": "a@b.c"}}]},
                             "scopeLogs": [{"logRecords": records}]}]})
}

/// What a terminal shows at the end: each line from its last `\r` on (a redrawn line is gone).
pub fn on_screen(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.rsplit('\r').next().unwrap_or("").trim_end().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}
