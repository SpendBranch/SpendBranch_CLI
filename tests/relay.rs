//! The relay over a real socket, and the real program forwarding, signed, to the fake server.
use crate::rig;

use rig::{Rig, authorize, free_port, payload, record};
use serde_json::{Value, json};
use spendbranch::infra::relay_server::{self, Event, PeerChecks, Timeouts};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

// --- the server over a real socket ----------------------------------------------------

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const AUTH: &str =
    "X-SpendBranch-Token: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\r\n";

type SlowCheck = Box<dyn Fn() -> bool + Send + Sync>;

struct Relay {
    port: u16,
    stop: Arc<AtomicBool>,
    sent: Arc<Mutex<Vec<Value>>>,
    events: mpsc::Receiver<Event>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Relay {
    /// `answer` is what the forward step does with a payload.
    fn start(answer: impl Fn(&Value) -> Result<u64, String> + Sync + Send + 'static) -> Self {
        Self::start_with(answer, None)
    }

    /// With `slow` standing in for the user check that runs on each connection's thread (the
    /// check at the door lets everyone in).
    fn start_with(
        answer: impl Fn(&Value) -> Result<u64, String> + Sync + Send + 'static,
        slow: Option<SlowCheck>,
    ) -> Self {
        Self::start_configured(answer, slow, Timeouts::default())
    }

    fn start_with_timeouts(
        timeouts: Timeouts,
        answer: impl Fn(&Value) -> Result<u64, String> + Sync + Send + 'static,
    ) -> Self {
        Self::start_configured(answer, None, timeouts)
    }

    fn start_configured(
        answer: impl Fn(&Value) -> Result<u64, String> + Sync + Send + 'static,
        slow: Option<SlowCheck>,
        timeouts: Timeouts,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, sent) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(Mutex::new(Vec::new())),
        );
        let (tx, events) = mpsc::channel();
        let (stop2, sent2) = (stop.clone(), sent.clone());
        let thread = thread::spawn(move || {
            let forward = move |p: &Value| {
                sent2.lock().unwrap().push(p.clone());
                answer(p)
            };
            match slow {
                None => relay_server::serve_with(
                    &listener,
                    &stop2,
                    TOKEN,
                    &forward,
                    &tx,
                    PeerChecks::this_user(),
                    timeouts,
                )
                .unwrap(),
                Some(slow) => {
                    let slow = move |_: &TcpStream, _: std::net::SocketAddr| Ok(slow());
                    let checks = PeerChecks {
                        at_accept: &|_, _| Ok(true),
                        on_connection: &slow,
                    };
                    relay_server::serve_with(
                        &listener, &stop2, TOKEN, &forward, &tx, checks, timeouts,
                    )
                    .unwrap()
                }
            }
        });
        Self {
            port,
            stop,
            sent,
            events,
            thread: Some(thread),
        }
    }

    /// Sends raw bytes and returns (status, body) of the answer.
    fn raw(&self, request: &[u8]) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = stream.write_all(request);
        let mut text = Vec::new();
        let _ = stream.read_to_end(&mut text);
        let text = String::from_utf8_lossy(&text).into_owned();
        let status = text
            .split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        (
            status,
            text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned(),
        )
    }

    /// A post with the token, as the agent sends it.
    fn post(&self, headers: &str, body: &str) -> (u16, String) {
        self.post_as(&format!("{AUTH}{headers}"), body)
    }

    fn post_as(&self, headers: &str, body: &str) -> (u16, String) {
        let req = format!(
            "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            self.port,
            body.len()
        );
        self.raw(req.as_bytes())
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port)); // ends the wait for a connection
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn sample() -> String {
    payload(vec![record(
        "api_request",
        json!([{"key": "session.id", "value": {"stringValue": "s"}}, {"key": "prompt", "value": {"stringValue": "SECRET-PROMPT"}}]),
    )])
    .to_string()
}

#[test]
fn a_good_batch_is_filtered_forwarded_and_answered_200() {
    let relay = Relay::start(|_| Ok(0));
    let (status, body) = relay.post("", &sample());
    assert_eq!((status, body.as_str()), (200, "{}"));
    let sent = relay.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].to_string().contains("SECRET"), "{}", sent[0]);
    assert!(matches!(
        relay.events.try_recv(),
        Ok(Event::Forwarded { malformed: 0 })
    ));
}

#[test]
fn a_forwarded_batch_says_how_many_declared_values_were_left_out() {
    let relay = Relay::start(|_| Ok(0));
    let body = payload(vec![record(
        "api_request",
        json!([
            {"key": "session.id", "value": {"stringValue": "s"}},
            {"key": "input_tokens", "value": {"intValue": "-5"}},
            {"key": "model", "value": {"stringValue": "not a model"}},
        ]),
    )]);
    let (status, _) = relay.post("", &body.to_string());
    assert_eq!(status, 200);
    assert!(matches!(
        relay.events.try_recv(),
        Ok(Event::Forwarded { malformed: 2 })
    ));
}

#[test]
fn the_malformed_count_repeats_nothing_the_agent_sent_and_fits_80_columns() {
    let line = spendbranch::cli::messages::relay_malformed(1_000_000);
    assert!(line.chars().count() <= 80, "{line}");
    assert!(line.contains("1000000"), "{line}");
}

#[test]
fn records_that_are_not_an_api_request_are_counted_and_not_forwarded_when_none_is_left() {
    let relay = Relay::start(|_| Ok(0));
    let only_other = payload(vec![record("user_prompt", json!([]))]).to_string();
    let (status, body) = relay.post("", &only_other);
    assert_eq!(status, 200);
    assert_eq!(body, r#"{"partialSuccess":{"rejectedLogRecords":1}}"#);
    assert!(
        relay.sent.lock().unwrap().is_empty(),
        "nothing to forward, no connection to the server"
    );
    let mixed = payload(vec![
        record("user_prompt", json!([])),
        record("api_request", json!([])),
    ])
    .to_string();
    let (_, body) = relay.post("", &mixed);
    assert_eq!(body, r#"{"partialSuccess":{"rejectedLogRecords":1}}"#);
    assert_eq!(relay.sent.lock().unwrap().len(), 1);
}

#[test]
fn what_the_server_refuses_is_added_to_the_answer() {
    let relay = Relay::start(|_| Ok(2));
    let (_, body) = relay.post("", &sample());
    assert_eq!(body, r#"{"partialSuccess":{"rejectedLogRecords":2}}"#);
}

#[test]
fn a_failed_forward_is_a_502_and_nothing_is_kept() {
    let relay = Relay::start(|_| Err("Could not reach the server.".into()));
    let (status, body) = relay.post("", &sample());
    assert_eq!(status, 502);
    assert!(!body.contains("SECRET"));
    match relay.events.try_recv() {
        Ok(Event::Dropped(why)) => assert_eq!(why, "Could not reach the server."),
        _ => panic!("the drop was not reported"),
    }
}

#[test]
fn bad_requests_get_their_status_and_never_reach_the_forward_step() {
    let relay = Relay::start(|_| Ok(0));
    let p = relay.port;
    let line = |l: &str| {
        format!(
            "{l}\r\nHost: 127.0.0.1:{p}\r\n{AUTH}Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        )
    };
    let answers = [
        ("GET", relay.raw(line("GET /v1/logs HTTP/1.1").as_bytes()).0, 405),
        ("other path", relay.raw(line("POST /v1/metrics HTTP/1.1").as_bytes()).0, 404),
        ("not HTTP", relay.raw(b"hello\r\n\r\n").0, 400),
        ("bad version", relay.raw(line("POST /v1/logs SPDY/3").as_bytes()).0, 400),
        ("rebinding", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: evil.example\r\n{AUTH}Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}").as_bytes()).0, 403),
        ("origin", relay.post("Origin: http://localhost\r\n", "{}").0, 403),
        ("gzip", relay.post("Content-Encoding: gzip\r\n", "{}").0, 415),
        ("bad json", relay.post("", "{nope").0, 400),
        ("empty", relay.post("", "").0, 400),
        ("chunked", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{AUTH}Content-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n").as_bytes()).0, 411),
        ("huge announced", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{AUTH}Content-Type: application/json\r\nContent-Length: 99999999\r\n\r\n").as_bytes()).0, 413),
        ("two lengths", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{AUTH}Content-Type: application/json\r\nContent-Length: 2\r\nContent-Length: 5\r\n\r\n{{}}").as_bytes()).0, 400),
        ("signed length", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{AUTH}Content-Type: application/json\r\nContent-Length: +2\r\n\r\n{{}}").as_bytes()).0, 400),
        ("endless head", relay.raw(&[b"POST /v1/logs HTTP/1.1\r\nX: ".as_slice(), &vec![b'a'; 20_000]].concat()).0, 400),
        ("many headers", relay.raw(format!("POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{}\r\n", "A: b\r\n".repeat(100)).as_bytes()).0, 400),
    ];
    for (name, got, want) in answers {
        assert_eq!(got, want, "{name}");
    }
    assert!(relay.sent.lock().unwrap().is_empty());
}

#[test]
fn bytes_after_the_body_are_not_read_as_part_of_it() {
    let relay = Relay::start(|_| Ok(0));
    let body = sample();
    let (status, _) = relay.post("", &format!("{body}GARBAGE-AFTER-THE-BODY"));
    assert_eq!(
        status, 400,
        "the announced length is shorter than what was sent: the JSON is cut"
    );
    // ...and exactly the announced length is read when it is right.
    let req = format!(
        "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{AUTH}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}TRAILING",
        relay.port,
        body.len()
    );
    assert_eq!(relay.raw(req.as_bytes()).0, 200);
}

#[test]
fn the_61st_batch_in_a_minute_is_refused() {
    let relay = Relay::start(|_| Ok(0));
    let mut last = 0;
    for _ in 0..61 {
        last = relay.post("", "{}").0;
        if last == 429 {
            break;
        }
    }
    assert_eq!(last, 429);
}

#[test]
fn without_the_token_nothing_is_signed_and_nothing_is_counted() {
    let relay = Relay::start(|_| Ok(0));
    for headers in [
        "",
        "X-SpendBranch-Token: nope\r\n",
        "Authorization: Bearer 0123\r\n",
    ] {
        assert_eq!(relay.post_as(headers, &sample()).0, 403, "{headers:?}");
    }
    // Two tokens, one of them right: refused, never "the first one wins".
    assert_eq!(relay.post(AUTH, &sample()).0, 400);
    // A flood without the token does not use up the agent's 60 a minute.
    let p = relay.port;
    for _ in 0..80 {
        let head = format!(
            "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nContent-Type: application/json\r\nContent-Length: 1048576\r\n\r\n"
        );
        assert_eq!(relay.raw(head.as_bytes()).0, 403);
    }
    assert!(relay.sent.lock().unwrap().is_empty());
    assert_eq!(relay.post("", &sample()).0, 200);
}

#[test]
fn a_request_refused_early_still_gets_its_status_when_the_body_comes_late() {
    let relay = Relay::start(|_| Ok(0));
    let p = relay.port;
    let body = vec![b'x'; 200 * 1024];
    for (auth, length, status) in [
        ("X-SpendBranch-Token: nope\r\n", body.len(), 403),
        (AUTH, 2 * 1024 * 1024, 413),
    ] {
        let mut stream = TcpStream::connect(("127.0.0.1", p)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let head = format!(
            "POST /v1/logs HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{auth}Content-Type: application/json\r\nContent-Length: {length}\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).unwrap();
        // The relay has answered and moved on before the body leaves the client.
        thread::sleep(Duration::from_millis(200));
        let _ = stream.write_all(&body);
        let mut text = Vec::new();
        let read = stream.read_to_end(&mut text);
        let text = String::from_utf8_lossy(&text);
        assert!(
            text.starts_with(&format!("HTTP/1.1 {status} ")),
            "{status}: {read:?} {text:?}"
        );
    }
}

#[test]
fn a_client_that_trickles_is_cut_off_when_its_time_is_up() {
    let relay = Relay::start_with_timeouts(
        Timeouts {
            read: Duration::from_millis(80),
            request: Duration::from_millis(160),
            head: Duration::from_millis(80),
        },
        |_| Ok(0),
    );
    let mut slow = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
    let mut writer = slow.try_clone().unwrap();
    // A byte every 40 ms: each read is within its own wait, but the request never ends.
    thread::spawn(move || {
        while writer.write_all(b"P").is_ok() {
            thread::sleep(Duration::from_millis(40));
        }
    });
    slow.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let started = Instant::now();
    let _ = slow.read(&mut [0u8; 64]); // returns when the relay answers or closes
    let closed = started.elapsed();
    assert!(
        closed < Duration::from_millis(600),
        "cut off after {closed:?}"
    );
}

#[test]
fn a_client_that_trickles_its_headers_gives_its_slot_back_within_seconds() {
    let relay = Relay::start_with_timeouts(
        Timeouts {
            read: Duration::from_millis(80),
            request: Duration::from_millis(250),
            head: Duration::from_millis(90),
        },
        |_| Ok(0),
    );
    let mut slow = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
    let mut writer = slow.try_clone().unwrap();
    thread::spawn(move || {
        while writer.write_all(b"X").is_ok() {
            thread::sleep(Duration::from_millis(25));
        }
    });
    slow.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let started = Instant::now();
    let _ = slow.read(&mut [0u8; 64]);
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "{:?}",
        started.elapsed()
    );
}

#[test]
#[cfg(target_os = "macos")]
fn on_macos_a_client_of_this_user_is_recognised() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _client = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (stream, peer) = listener.accept().unwrap();
    let started = Instant::now();
    assert!(spendbranch::infra::peer::same_user(&stream, peer).unwrap());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
#[cfg(target_os = "linux")]
fn another_account_is_closed_on_even_with_the_right_token() {
    // A second account: this user's subordinate ids, through a user namespace. Skipped where
    // the machine has none (no /etc/subuid entry or no newuidmap).
    let other = |port: u16, body: &str| {
        let py = format!(
            "import socket;b={body:?}.encode();s=socket.create_connection(('127.0.0.1',{port}));\
             s.sendall(b'POST /v1/logs HTTP/1.1\\r\\nHost: localhost\\r\\n{AUTH}Content-Type: application/json\\r\\nContent-Length: '+str(len(b)).encode()+b'\\r\\n\\r\\n'+b);\
             s.settimeout(10);print(repr(s.recv(4096)))",
            AUTH = AUTH.trim_end().replace("\r", "")
        );
        Command::new("unshare")
            .args(["--user", "--map-auto", "--setuid", "1", "--setgid", "1"])
            .args(["python3", "-I", "-c", &py])
            .output()
    };
    let probe = Command::new("unshare")
        .args(["--user", "--map-auto", "--setuid", "1", "true"])
        .status();
    if !probe.is_ok_and(|s| s.success()) {
        return;
    }
    let relay = Relay::start(|_| Ok(0));
    let out = other(relay.port, &sample()).unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        !said.contains("HTTP/1.1"),
        "answered another account: {said}"
    );
    assert!(relay.sent.lock().unwrap().is_empty());
    assert_eq!(
        relay.post("", &sample()).0,
        200,
        "this account still gets in"
    );
}

#[test]
fn a_client_that_stalls_does_not_block_the_others() {
    let relay = Relay::start(|_| Ok(0));
    let mut slow = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
    slow.write_all(b"POST /v1/logs HTTP/1.1\r\nHost: 1")
        .unwrap(); // and nothing more
    let started = Instant::now();
    assert_eq!(relay.post("", &sample()).0, 200);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A user check that holds every connection until `open` is set (at most 10 s), then says `pass`.
fn held_check(open: &Arc<AtomicBool>, waiting: &Arc<AtomicUsize>, pass: bool) -> SlowCheck {
    let (open, waiting) = (open.clone(), waiting.clone());
    Box::new(move || {
        waiting.fetch_add(1, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_secs(10);
        while !open.load(Ordering::SeqCst) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        pass
    })
}

fn wait_for(count: &AtomicUsize, n: usize) {
    let until = Instant::now() + Duration::from_secs(5);
    while count.load(Ordering::SeqCst) < n {
        assert!(
            Instant::now() < until,
            "only {} of {n}",
            count.load(Ordering::SeqCst)
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_slow_user_check_runs_on_the_connection_and_does_not_hold_up_the_next_one() {
    let (open, waiting) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let first = Arc::new(AtomicBool::new(true));
    let held = held_check(&open, &waiting, true);
    // Only the first connection is held; the ones after it pass at once.
    let check: SlowCheck = Box::new(move || !first.swap(false, Ordering::SeqCst) || held());
    let relay = Relay::start_with(|_| Ok(0), Some(check));
    let _held = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
    wait_for(&waiting, 1);
    let started = Instant::now();
    assert_eq!(relay.post("", &sample()).0, 200);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        !open.load(Ordering::SeqCst),
        "answered while the first was still being checked"
    );
    open.store(true, Ordering::SeqCst);
}

#[test]
fn a_client_the_user_check_refuses_is_closed_on_without_a_byte() {
    let (open, waiting) = (
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicUsize::new(0)),
    );
    let relay = Relay::start_with(|_| Ok(0), Some(held_check(&open, &waiting, false)));
    assert_eq!(relay.post("", &sample()), (0, String::new()));
    assert!(relay.sent.lock().unwrap().is_empty());
    assert_eq!(waiting.load(Ordering::SeqCst), 1);
}

#[test]
fn connections_waiting_for_the_user_check_count_against_the_limit() {
    let (open, waiting) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let relay = Relay::start_with(|_| Ok(0), Some(held_check(&open, &waiting, true)));
    let held: Vec<TcpStream> = (0..32)
        .map(|_| TcpStream::connect(("127.0.0.1", relay.port)).unwrap())
        .collect();
    wait_for(&waiting, 32);
    // The full relay answers from its accept loop without reading the request, so the 33rd
    // client reads before it writes: bytes it had sent and nobody read would make the OS reset
    // the connection (macOS does) and lose the status.
    let mut extra = TcpStream::connect(("127.0.0.1", relay.port)).unwrap();
    extra
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut text = String::new();
    let _ = extra.read_to_string(&mut text);
    assert!(
        text.starts_with("HTTP/1.1 503"),
        "the 33rd waits for no check: {text:?}"
    );
    assert_eq!(waiting.load(Ordering::SeqCst), 32);
    open.store(true, Ordering::SeqCst);
    drop(held);
}

#[test]
fn a_client_whose_user_cannot_be_found_out_is_told_to_come_back() {
    let yes = |_: &TcpStream, _: std::net::SocketAddr| Ok(true);
    let starved =
        |_: &TcpStream, _: std::net::SocketAddr| Err(std::io::Error::other("no file left"));
    let checks = [
        PeerChecks {
            at_accept: &starved,
            on_connection: &yes,
        },
        PeerChecks {
            at_accept: &yes,
            on_connection: &starved,
        },
    ];
    for checks in checks {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = AtomicBool::new(false);
        let (tx, events) = mpsc::channel();
        thread::scope(|scope| {
            let forward = |_: &Value| panic!("nothing goes on");
            let (listener, stop) = (&listener, &stop);
            scope.spawn(move || {
                let wait = Timeouts::default();
                relay_server::serve_with(listener, stop, TOKEN, &forward, &tx, checks, wait)
            });
            let (status, _) = post_to(port, TOKEN, &sample());
            stop.store(true, Ordering::SeqCst);
            relay_server::wake(port);
            assert_eq!(status, 503);
        });
        let said = events
            .try_iter()
            .any(|e| matches!(e, Event::Dropped(why) if why.contains("no file left")));
        assert!(said, "and the screen says so");
    }
}

// --- the real program -----------------------------------------------------------------

struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_program(rig: &Rig, port: u16) -> Child {
    let child: std::process::Child = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
        .args(["relay", "--port", &port.to_string()])
        .env("SPENDBRANCH_HOME", rig.dir.path())
        .env("SPENDBRANCH_KEY_STORE", "file")
        .env("HOME", rig.dir.path())
        .env("USERPROFILE", rig.dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let child = Child(child);
    let until = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "the relay did not start");
        thread::sleep(Duration::from_millis(50));
    }
    child
}

/// Stops the program once `expected` is on its screen, and returns all it printed. It prints
/// after it answers the agent, so stopping it on the answer alone can cut the line off.
fn stop_after(child: &mut Child, expected: &str) -> String {
    let pipe = child.0.stdout.take().unwrap();
    let (send, lines) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            let _ = send.send(line + "\n");
        }
    });
    let until = Instant::now() + Duration::from_secs(10);
    let mut out = String::new();
    while !out.contains(expected) {
        match lines.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(line) => out.push_str(&line),
            Err(_) => panic!("never printed {expected:?}:\n{out}"),
        }
    }
    child.0.kill().unwrap();
    out.extend(lines);
    out
}

/// What `otel` handed the agent: (port, token).
fn agent_endpoint(rig: &Rig) -> (u16, String) {
    assert_eq!(rig.run(&["enable", "claude-code"]).code, 0);
    assert_eq!(rig.run(&["otel", "claude-code"]).code, 0);
    let store = rig.store();
    let port = store
        .meta_get("relay_port")
        .unwrap()
        .unwrap()
        .parse()
        .unwrap();
    (port, store.meta_get("relay_token").unwrap().unwrap())
}

fn post_to(port: u16, token: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    // One buffer, one write: the head and the body leave together, as an exporter sends them.
    let request = format!(
        "POST /v1/logs HTTP/1.1\r\nHost: localhost:{port}\r\nX-SpendBranch-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    (
        text.split(' ')
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned(),
    )
}

fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_in(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[test]
fn a_key_changed_while_the_relay_runs_is_the_one_it_signs_with() {
    let rig = Rig::ready();
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let _child = start_program(&rig, port);
    assert_eq!(post_to(port, &token, &sample()).0, 200);

    let soon = spendbranch::contract::Iso::from_millis(rig::now_ms() + 24 * 60 * 60 * 1000);
    let soon = soon.unwrap().to_string();
    rig.store().meta_set("expires_at", &soon).unwrap();
    // The answer is lost the first time: only the key that waits is the server's. Then it settles.
    rig.server.configure(|s| s.keys.lose_next_answer = true);
    for _ in 0..2 {
        assert_eq!(rig.run(&["sync"]).code, 0);
        assert_eq!(rig.server.state.lock().unwrap().keys.taken.len(), 1);
        assert_eq!(post_to(port, &token, &sample()).0, 200);
    }
    assert_eq!(rig.server.state.lock().unwrap().keys.old_key_used, 0);
}

#[test]
fn a_state_that_cannot_be_read_leaves_the_batch_with_the_agent_and_an_uninstall_stays_done() {
    let rig = Rig::ready();
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let child = start_program(&rig, port);
    let state = rig.dir.path().join("state.db");
    let set_version = |version: i64| {
        let conn = rusqlite::Connection::open(&state).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
    };
    let version: i64 = rusqlite::Connection::open(&state)
        .unwrap()
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    set_version(version + 1); // of a newer build: refused when opened
    assert_eq!(post_to(port, &token, &sample()).0, 502);
    set_version(version);
    assert_eq!(post_to(port, &token, &sample()).0, 200);

    // A file held open cannot be removed on Windows, and an uninstall removes this one.
    #[cfg(target_os = "linux")]
    {
        let open = fs::read_dir(format!("/proc/{}/fd", child.0.id())).unwrap();
        let held = open.filter_map(|fd| fs::read_link(fd.unwrap().path()).ok());
        assert_eq!(held.filter(|file| *file == state).count(), 0);
    }
    fs::remove_file(&state).unwrap();
    assert_eq!(post_to(port, &token, &sample()).0, 502);
    assert!(!state.exists(), "the relay does not bring it back");
    drop(child);
}

#[test]
fn after_a_login_to_another_organization_the_relay_sends_nothing_until_it_is_started_again() {
    let rig = Rig::ready();
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let _child = start_program(&rig, port);
    assert_eq!(post_to(port, &token, &sample()).0, 200);
    let sent = || {
        let paths = rig.paths_seen();
        paths.iter().filter(|p| p.contains("otlp")).count()
    };
    let before = sent();
    assert!(before > 0);

    rig.server
        .configure(|s| s.script.organization_id = Some("org_2".into()));
    assert_eq!(rig.run(&["login"]).code, 0);

    post_to(port, &token, &sample());
    assert_eq!(sent(), before, "nothing went to the other organization");
    // Turned on for the new one, this relay is still the one started for the old one...
    assert_eq!(rig.run(&["enable", "claude-code"]).code, 0);
    assert_ne!(post_to(port, &token, &sample()).0, 200);
    assert_eq!(sent(), before);
    // ...and another only starts once the person points the agent at it again.
    let out = rig.run(&["relay"]);
    assert_eq!(out.code, 1);
    assert!(
        out.text
            .contains(spendbranch::cli::messages::RELAY_NEEDS_OTEL),
        "{}",
        out.text
    );
}

#[test]
fn the_program_forwards_signed_what_passed_the_filter_and_keeps_nothing() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let child = start_program(&rig, port);

    let (status, body) = post_to(port, &token, &sample());
    assert_eq!((status, body.as_str()), (200, "{}"));
    // The fake server only answers 200 to a request whose signature checks out.
    let received = rig.server.state.lock().unwrap().otlp.received.clone();
    assert_eq!(received.len(), 1);
    let text = received[0].1.to_string();
    assert!(
        text.contains("\"session.id\"") && !text.contains("SECRET"),
        "{text}"
    );
    let seen = rig.server.seen();
    let sent = seen
        .iter()
        .find(|s| s.path == "/api/ingest/otlp/v1/logs")
        .unwrap();
    assert_eq!(
        sent.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert!(sent.headers.contains_key("x-sb-signature"));

    // A server that answers with an error: 502 to the agent, and the drop is announced.
    rig.server
        .configure(|s| s.otlp.fail_next.push_back((503, "UNAVAILABLE".into())));
    assert_eq!(post_to(port, &token, &sample()).0, 502);
    assert_eq!(
        post_to(port, "forged", &sample()).0,
        403,
        "another process, no token"
    );

    let mut child = child;
    let out = stop_after(&mut child, "Dropped 1 batch so far:");
    let mut err = String::new();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut err)
        .unwrap();
    assert!(
        out.contains(&format!(
            "Relay listening on http://127.0.0.1:{port}/v1/logs"
        )),
        "{out}"
    );
    for screen in [&out, &err] {
        assert!(
            !screen.contains("SECRET") && !screen.contains("session.id"),
            "{screen}"
        );
    }
    // No payload on disk, anywhere in the data folder.
    for file in files_in(rig.dir.path()) {
        let bytes = fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains("SECRET-PROMPT"),
            "{}",
            file.display()
        );
    }
}

#[test]
fn the_program_discards_what_comes_from_a_paused_agent_and_says_so() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let mut child = start_program(&rig, port);
    // Paused while the relay is already running.
    assert_eq!(rig.run(&["disable", "claude-code"]).code, 0);

    let (status, body) = post_to(port, &token, &sample());
    assert_eq!(status, 200, "the agent is not asked to send it again");
    assert!(body.contains("rejectedLogRecords"), "{body}");
    assert!(rig.server.state.lock().unwrap().otlp.received.is_empty());

    stop_after(&mut child, "Discarded 1 batch so far:");
}

#[test]
fn the_program_discards_once_it_saw_that_the_company_ended_the_authorization() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let mut child = start_program(&rig, port);
    // Seen while the relay is already running.
    rig.server.configure(|s| {
        s.sources[0]["state"] = serde_json::json!("revoked");
    });
    rig.run(&["status"]);

    let (status, body) = post_to(port, &token, &sample());
    assert_eq!(status, 200, "the agent is not asked to send it again");
    assert!(body.contains("rejectedLogRecords"), "{body}");
    assert!(rig.server.state.lock().unwrap().otlp.received.is_empty());

    // Authorized again, and seen.
    authorize(&rig);
    assert_eq!(rig.run(&["status"]).code, 0);
    assert_eq!(post_to(port, &token, &sample()), (200, "{}".to_owned()));

    stop_after(&mut child, "Discarded 1 batch so far:");
}

#[test]
fn the_program_discards_while_the_last_authorization_it_saw_is_outdated() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let mut child = start_program(&rig, port);
    // Seen while the relay is already running.
    rig.server.configure(|s| {
        s.sources[0]["parserVersion"] = serde_json::json!("claude-code/v2");
    });
    assert_eq!(rig.run(&["status"]).code, 0);

    let (status, body) = post_to(port, &token, &sample());
    assert_eq!(status, 200, "the agent is not asked to send it again");
    assert!(body.contains("rejectedLogRecords"), "{body}");
    assert!(rig.server.state.lock().unwrap().otlp.received.is_empty());

    // Renewed, and seen again.
    authorize(&rig);
    assert_eq!(rig.run(&["status"]).code, 0);
    assert_eq!(post_to(port, &token, &sample()), (200, "{}".to_owned()));

    let why = spendbranch::cli::messages::different_fields("Claude Code");
    stop_after(&mut child, &format!("Discarded 1 batch so far: {why}"));
}

#[test]
fn the_program_discards_everything_while_a_folder_filter_is_set_and_says_so() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    let port = free_port();
    let mut child = start_program(&rig, port);
    // Chosen while the relay is already running. OpenTelemetry does not say the folder, so
    // nothing of it can be told apart.
    let home = rig.dir.path().to_str().unwrap().to_owned();
    assert_eq!(rig.run(&["projects", "except", &home]).code, 0);

    let (status, body) = post_to(port, &token, &sample());
    assert_eq!(status, 200, "the agent is not asked to send it again");
    assert!(body.contains("rejectedLogRecords"), "{body}");
    assert!(rig.server.state.lock().unwrap().otlp.received.is_empty());

    assert_eq!(rig.run(&["projects", "all"]).code, 0);
    assert_eq!(post_to(port, &token, &sample()), (200, "{}".to_owned()));

    stop_after(&mut child, "a folder filter is set");
}

#[test]
fn the_program_sends_gzip_signed_over_one_reused_connection() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (_, token) = agent_endpoint(&rig);
    rig.server.configure(|s| s.otlp.keep_alive = true);
    let port = free_port();
    let _child = start_program(&rig, port);

    for _ in 0..3 {
        // 200 only when the signature checks out against the bytes that were sent.
        let (status, body) = post_to(port, &token, &sample());
        assert_eq!((status, body.as_str()), (200, "{}"));
    }
    let sent: Vec<_> = rig
        .server
        .seen()
        .into_iter()
        .filter(|s| s.path == "/api/ingest/otlp/v1/logs")
        .collect();
    assert_eq!(sent.len(), 3);
    for s in &sent {
        assert_eq!(
            s.headers.get("content-encoding").map(String::as_str),
            Some("gzip")
        );
        assert_eq!(s.body[..2], [0x1f, 0x8b], "a gzip stream");
    }
    assert!(
        sent.iter().all(|s| s.conn == sent[0].conn),
        "one client, one connection: {:?}",
        sent.iter().map(|s| s.conn).collect::<Vec<_>>()
    );
    assert_eq!(rig.server.state.lock().unwrap().otlp.received.len(), 3);
}

#[test]
fn the_program_refuses_a_busy_port_an_unpaired_device_and_a_missing_otel() {
    let rig = Rig::new();
    let run = |port: Option<u16>| {
        let mut args = vec!["relay".to_owned()];
        if let Some(p) = port {
            args.extend(["--port".into(), p.to_string()]);
        }
        let out = Command::new(env!("CARGO_BIN_EXE_spendbranch"))
            .args(&args)
            .env("SPENDBRANCH_HOME", rig.dir.path())
            .env("SPENDBRANCH_KEY_STORE", "file")
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let (code, said) = run(Some(4999));
    assert_eq!(code, Some(1));
    assert!(said.contains("not connected"), "{said}");

    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    assert_eq!(rig.run(&["enable", "claude-code"]).code, 0);
    let (code, said) = run(None);
    assert_eq!(code, Some(1));
    assert!(
        said.contains("Run `spendbranch otel claude-code` first"),
        "{said}"
    );

    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let (_, _) = agent_endpoint(&rig);
    let (code, said) = run(Some(port));
    assert_eq!(code, Some(1));
    assert!(
        said.contains(&format!("Cannot listen on 127.0.0.1:{port}")) && said.contains("--port"),
        "{said}"
    );
    // The agent's own port taken by someone else: said plainly, with the way out.
    rig.store()
        .meta_set("relay_port", &port.to_string())
        .unwrap();
    let (code, said) = run(None);
    assert_eq!(code, Some(1));
    assert!(
        said.contains("Another program holds the port Claude Code sends to")
            && said.contains("run `spendbranch otel claude-code` again"),
        "{said}"
    );
}

/// The system has no file left for one more connection: the relay waits and goes on.
#[cfg(target_os = "linux")]
#[test]
fn running_out_of_open_files_does_not_end_the_relay() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (port, token) = agent_endpoint(&rig);
    let mut child = start_program(&rig, port);
    let pid = child.0.id().to_string();
    let may_open = |files: &str| {
        let set = Command::new("prlimit")
            .args(["--pid", &pid, &format!("--nofile={files}:")])
            .status();
        assert!(set.unwrap().success());
    };
    may_open("3");
    let waiting = TcpStream::connect(("127.0.0.1", port)).unwrap();
    thread::sleep(Duration::from_millis(500));
    assert!(child.0.try_wait().unwrap().is_none(), "the relay ended");
    drop(waiting);
    may_open("256");
    assert_eq!(post_to(port, &token, &sample()).0, 200);
}

/// The system gives no thread for one more connection: the batch goes back, and the relay goes on.
#[cfg(target_os = "linux")]
#[test]
fn running_out_of_threads_does_not_end_the_relay() {
    let rig = Rig::new();
    authorize(&rig);
    assert_eq!(rig.run(&["login"]).code, 0);
    let (port, token) = agent_endpoint(&rig);
    let mut child = start_program(&rig, port);
    let pid = child.0.id().to_string();
    let may_start = |threads: &str| {
        let set = Command::new("prlimit")
            .args(["--pid", &pid, &format!("--nproc={threads}:")])
            .status();
        assert!(set.unwrap().success());
    };
    may_start("1");
    let (status, _) = post_to(port, &token, &sample());
    if status == 200 {
        return; // running as root: the limit does not apply
    }
    assert!(child.0.try_wait().unwrap().is_none(), "the relay ended");
    assert_eq!(status, 503);
    may_start("4096");
    assert_eq!(post_to(port, &token, &sample()).0, 200);
}
