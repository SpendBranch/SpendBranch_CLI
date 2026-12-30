//! The relay's sockets: a small HTTP/1.1 server for one path on this machine. It reads a
//! bounded head and a bounded body, asks `relay` what to do, and answers. Nothing it reads is
//! written to disk or to a log; it hands the filtered payload to `forward` and forgets it.
use super::{clock, peer};
use crate::relay::{self, Head, RateLimit};
use serde_json::Value;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_CONNECTIONS: usize = 32;
const READ_WAIT: Duration = Duration::from_secs(5);
/// A client that has not sent its whole request by now is cut off.
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// The headers come at once from an exporter; whoever trickles them gives the slot back soon.
const HEAD_WAIT: Duration = Duration::from_secs(2);
/// How long to wait before the next try when the system has nothing left for one more connection.
const STARVED_PAUSE: Duration = Duration::from_millis(100);
/// After an early answer, how much of the unread body is taken in, and for how long, so the
/// close is a clean end of stream and not a reset that would lose the answer.
const DRAIN_MAX: u64 = 256 * 1024;
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// What happened to a batch, for the screen.
pub enum Event {
    /// The batch went on; `malformed` declared values were left out of it (a count, never a value).
    Forwarded { malformed: usize },
    /// The batch was lost: why, in words that repeat nothing the agent sent.
    Dropped(String),
    /// The person's settings, or what the company authorized, keep the batch on this machine:
    /// why.
    Held(String),
}

/// Sends a filtered payload on. `Ok` carries how many records the server did not take.
pub type Forward<'a> = &'a (dyn Fn(&Value) -> Result<u64, String> + Sync);

/// Listens on this machine only: the address is fixed, never taken from the command line.
pub fn bind(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

/// Ends the wait of `serve` for the next connection, once `stop` is set.
pub fn wake(port: u16) {
    let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
}

/// Whether a client runs as this user. An error when it cannot be found out now.
pub type PeerCheck<'a> = &'a (dyn Fn(&TcpStream, SocketAddr) -> io::Result<bool> + Sync);

/// The user checks, split by cost: `at_accept` is quick and runs before a connection takes a
/// slot; `on_connection` may take seconds and runs on the connection's own thread, holding its
/// slot, so a slow answer never holds up the next connection. A refused client is closed on
/// before a byte is read or written; one that could not be checked is told to come back.
#[derive(Clone, Copy)]
pub struct PeerChecks<'a> {
    pub at_accept: PeerCheck<'a>,
    pub on_connection: PeerCheck<'a>,
}

impl PeerChecks<'static> {
    /// Only clients of this user get in.
    pub fn this_user() -> Self {
        Self {
            at_accept: &peer::same_user_quick,
            on_connection: &peer::same_user_slow,
        }
    }
}

/// Serves until `stop` is set; after setting it, connect to the listener once, so the wait for
/// the next connection ends. Connections are handled on their own threads, at most 32 at once.
/// Only a request that carries `token` gets past the door.
pub fn serve(
    listener: &TcpListener,
    stop: &AtomicBool,
    token: &str,
    forward: Forward,
    events: &Sender<Event>,
) -> io::Result<()> {
    serve_with(
        listener,
        stop,
        token,
        forward,
        events,
        PeerChecks::this_user(),
        Timeouts::default(),
    )
}

/// How long a connection may take.
#[derive(Clone, Copy)]
pub struct Timeouts {
    pub read: Duration,
    pub request: Duration,
    pub head: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            read: READ_WAIT,
            request: REQUEST_WAIT,
            head: HEAD_WAIT,
        }
    }
}

/// `serve`, with the user checks and the timeouts given.
pub fn serve_with(
    listener: &TcpListener,
    stop: &AtomicBool,
    token: &str,
    forward: Forward,
    events: &Sender<Event>,
    checks: PeerChecks,
    timeouts: Timeouts,
) -> io::Result<()> {
    let limit = Mutex::new(RateLimit::default());
    let active = AtomicUsize::new(0);
    thread::scope(|scope| {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match (checks.at_accept)(&stream, peer) {
                        Ok(true) => {}
                        Ok(false) => continue, // another account: closed before a byte is read
                        Err(e) => {
                            not_served(&stream, events, &e);
                            continue;
                        }
                    }
                    // Counted from here: a connection still being checked holds its slot.
                    if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        active.fetch_sub(1, Ordering::SeqCst);
                        let _ = reply(&stream, 503);
                        continue;
                    }
                    // Shared: when no thread starts, the client still has to hear it.
                    let stream = Arc::new(stream);
                    let (client, sender) = (stream.clone(), events.clone());
                    let (limit, active) = (&limit, &active);
                    let started = thread::Builder::new().spawn_scoped(scope, move || {
                        match (checks.on_connection)(&client, peer) {
                            Ok(true) => {
                                let _ =
                                    handle(&client, peer, token, limit, forward, &sender, timeouts);
                            }
                            Ok(false) => {} // another account: closed before a byte is read
                            Err(e) => not_served(&client, &sender, &e),
                        }
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                    if let Err(e) = started {
                        active.fetch_sub(1, Ordering::SeqCst);
                        not_served(&stream, events, &e);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                // A connection that died before it was accepted is not the listener's problem.
                Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => {}
                // It passes when some connection or program ends, however long that takes: the
                // agent keeps sending, and `stop` is read again at each try.
                Err(e) if out_of_resources(&e) => thread::sleep(STARVED_PAUSE),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    })
}

/// The system had nothing left to check or serve this client with: it is told to come back, and
/// the screen that its batch did not go on.
fn not_served(stream: &TcpStream, events: &Sender<Event>, why: &io::Error) {
    let why = format!("the system could not take the connection ({why})");
    let _ = events.send(Event::Dropped(why));
    let _ = reply_early(stream, 503, None, 0);
}

/// The system has no more open files or memory for one more connection.
fn out_of_resources(e: &io::Error) -> bool {
    #[cfg(unix)]
    let codes = [libc::EMFILE, libc::ENFILE, libc::ENOBUFS, libc::ENOMEM];
    #[cfg(windows)]
    let codes = [10024, 10055]; // WSAEMFILE, WSAENOBUFS
    e.raw_os_error().is_some_and(|code| codes.contains(&code))
}

fn reply(mut stream: &TcpStream, status: u16) -> io::Result<()> {
    let body = if status == 200 {
        "{}".to_owned()
    } else {
        format!("{{\"error\":\"{}\"}}", relay::reason(status))
    };
    reply_with(stream, status, &body)?;
    stream.flush()
}

fn reply_with(mut stream: &TcpStream, status: u16, body: &str) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        relay::reason(status),
        body.len()
    )
}

/// Answers before the body was read, then lets the client finish sending (up to `DRAIN_MAX` of
/// what it announced, within `DRAIN_WAIT`) and discards it. Closing with unread bytes, or with
/// bytes still on their way, makes the system reset the connection, and the client loses the
/// status (a refused batch would look like a network failure and be sent again at once).
fn reply_early(
    stream: &TcpStream,
    status: u16,
    announced: Option<u64>,
    had: usize,
) -> io::Result<()> {
    let sent = reply(stream, status);
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let left = announced
        .unwrap_or(DRAIN_MAX)
        .min(DRAIN_MAX)
        .saturating_sub(had as u64);
    let deadline = Instant::now() + DRAIN_WAIT;
    let mut taken = 0u64;
    let mut chunk = [0u8; 8192];
    while taken < left {
        let Some(n) = read_by(stream, &mut chunk, deadline, READ_WAIT) else {
            break;
        };
        taken += n as u64;
    }
    sent
}

/// One read that never waits past `deadline`: a client that trickles bytes cannot hold a slot
/// longer than the request's whole allowance. `None` when gone, too slow or out of time.
fn read_by(
    mut stream: &TcpStream,
    buf: &mut [u8],
    deadline: Instant,
    read_wait: Duration,
) -> Option<usize> {
    let left = deadline.checked_duration_since(Instant::now())?;
    stream
        .set_read_timeout(Some(left.min(read_wait).max(Duration::from_millis(1))))
        .ok()?;
    match stream.read(buf) {
        Ok(0) | Err(_) => None,
        Ok(n) => Some(n),
    }
}

/// The request line and headers as text, and the body bytes that came with them.
fn read_head(
    stream: &TcpStream,
    deadline: Instant,
    read_wait: Duration,
) -> Result<(String, Vec<u8>), u16> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8(buf[..end].to_vec()).map_err(|_| 400u16)?;
            return Ok((head, buf[end + 4..].to_vec()));
        }
        if buf.len() > MAX_HEAD {
            return Err(400);
        }
        // Gone, too slow or out of time: nothing to answer.
        let n = read_by(stream, &mut chunk, deadline, read_wait).ok_or(0u16)?;
        buf.extend_from_slice(&chunk[..n]);
    }
}

struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Request {
    /// `Err` for what no sane client sends: a malformed line, too many headers, or a header
    /// that the checks depend on given twice (the way requests are smuggled past a filter).
    fn parse(head: &str) -> Option<Self> {
        let mut lines = head.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, path, version) = (first.next()?, first.next()?, first.next()?);
        if first.next().is_some() || !version.starts_with("HTTP/1.") {
            return None;
        }
        let mut headers = Vec::new();
        for line in lines {
            let (name, value) = line.split_once(':')?;
            if name.is_empty() || name.contains(' ') || headers.len() >= MAX_HEADERS {
                return None;
            }
            headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        for name in [
            "host",
            "origin",
            relay::TOKEN_HEADER,
            "content-type",
            "content-encoding",
            "content-length",
            "transfer-encoding",
        ] {
            if headers.iter().filter(|(n, _)| n == name).count() > 1 {
                return None;
            }
        }
        Some(Self {
            method: method.to_owned(),
            path: path.to_owned(),
            headers,
        })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// `Err` for a `Content-Length` that is not plain digits; `Ok(None)` when there is none.
fn content_length(request: &Request) -> Result<Option<u64>, ()> {
    let Some(text) = request.get("content-length") else {
        return Ok(None);
    };
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    text.parse().map(Some).map_err(|_| ())
}

/// The announced body: what came with the head, then the rest. `None` if the client is gone
/// or too slow.
fn read_body(
    stream: &TcpStream,
    mut body: Vec<u8>,
    wanted: usize,
    deadline: Instant,
    read_wait: Duration,
) -> Option<Vec<u8>> {
    body.truncate(wanted); // bytes sent after the body (pipelining) are not ours
    let mut chunk = [0u8; 8192];
    while body.len() < wanted {
        let room = (wanted - body.len()).min(chunk.len());
        let n = read_by(stream, &mut chunk[..room], deadline, read_wait)?;
        body.extend_from_slice(&chunk[..n]);
    }
    Some(body)
}

fn handle(
    stream: &TcpStream,
    peer: SocketAddr,
    token: &str,
    limit: &Mutex<RateLimit>,
    forward: Forward,
    events: &Sender<Event>,
    timeouts: Timeouts,
) -> io::Result<()> {
    stream.set_write_timeout(Some(timeouts.read))?;
    let started = Instant::now();
    let deadline = started + timeouts.request;
    let (head, body) = match read_head(stream, started + timeouts.head, timeouts.read) {
        Ok(h) => h,
        Err(0) => return Ok(()),
        Err(status) => return reply_early(stream, status, None, 0),
    };
    let Some(request) = Request::parse(&head) else {
        return reply_early(stream, 400, None, body.len());
    };
    let announced = content_length(&request).ok().flatten();
    // The token is checked here, before the rate limit counts anything.
    let wanted = match screen(&request, peer, token) {
        Ok(n) => n,
        Err(status) => return reply_early(stream, status, announced, body.len()),
    };
    if !limit
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allow(clock::now_ms())
    {
        return reply_early(stream, 429, announced, body.len());
    }
    let Some(body) = read_body(stream, body, wanted, deadline, timeouts.read) else {
        return Ok(()); // gone or too slow: nothing to answer
    };
    let prepared = match relay::prepare(&body) {
        Ok(p) => p,
        Err(status) => return reply(stream, status),
    };
    drop(body);
    if prepared.kept == 0 {
        return reply_with(stream, 200, &relay::answer(prepared.refused));
    }
    match forward(&prepared.payload) {
        Ok(by_server) => {
            let _ = events.send(Event::Forwarded {
                malformed: prepared.malformed,
            });
            reply_with(stream, 200, &relay::answer(prepared.refused + by_server))
        }
        Err(why) => {
            let _ = events.send(Event::Dropped(why));
            reply(stream, 502)
        }
    }
}

/// The request's head against the relay's table of answers: the length of the body to read, or
/// the status to answer with.
fn screen(request: &Request, peer: SocketAddr, token: &str) -> Result<usize, u16> {
    let length = content_length(request);
    let checked = relay::check(
        &Head {
            peer_is_loopback: peer.ip().to_canonical().is_loopback(),
            method: &request.method,
            path: &request.path,
            host: request.get("host"),
            origin: request.get("origin"),
            token: request.get(relay::TOKEN_HEADER),
            content_type: request.get("content-type"),
            content_encoding: request.get("content-encoding"),
            transfer_encoding: request.get("transfer-encoding"),
            content_length: length.unwrap_or(None),
        },
        token,
    );
    // A bad length is a 400, but only for a request that got past the door.
    match (checked, length) {
        (Err(403), _) => Err(403),
        (_, Err(())) => Err(400),
        (checked, _) => checked,
    }
}
