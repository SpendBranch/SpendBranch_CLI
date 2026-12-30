//! Who is on the other end of a connection to the relay: only this user gets in.
#[cfg(unix)]
use crate::relay;
use std::io;
use std::net::{SocketAddr, TcpStream};
#[cfg(target_os = "macos")]
use std::{
    io::Read,
    thread,
    time::{Duration, Instant},
};

/// Whether the client runs as this user. Linux says so in `/proc/net/tcp`, macOS through
/// `lsof`; where neither exists (Windows) every local client passes and the token is the only
/// door. An error when it cannot be found out (no file left to open the table with): that client
/// does not get in either.
// ponytail: Windows (GetExtendedTcpTable) needs FFI, which this crate does not allow.
pub fn same_user(stream: &TcpStream, peer: SocketAddr) -> io::Result<bool> {
    Ok(same_user_quick(stream, peer)? && same_user_slow(stream, peer)?)
}

/// The part of `same_user` that only reads a table: Linux's `/proc/net/tcp`.
pub(super) fn same_user_quick(stream: &TcpStream, peer: SocketAddr) -> io::Result<bool> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let (SocketAddr::V4(peer), SocketAddr::V4(us)) = (peer, stream.local_addr()?) else {
            return Ok(false);
        };
        match std::fs::read_to_string("/proc/net/tcp") {
            Ok(table) => {
                let me = super::private_fs::my_uid()?;
                let end = |a: std::net::SocketAddrV4| (a.ip().octets(), a.port());
                Ok(relay::peer_uid(&table, end(peer), end(us)) == Some(me))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => Err(e),
        }
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = (stream, peer);
        Ok(true)
    }
}

/// The part of `same_user` that starts a program and may take seconds: macOS's `lsof`.
pub(super) fn same_user_slow(stream: &TcpStream, peer: SocketAddr) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        same_user_by_lsof(stream, peer)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (stream, peer);
        Ok(true)
    }
}

/// macOS keeps no table to read, and the socket call that names a peer works only for local
/// (Unix) sockets. `lsof`, run by its full path with no shell, lists this user's sockets on the
/// client's port: the client's end must be among them, held by a process of this user. Another
/// user's sockets are not listed to us, so they never pass. Bounded by `LSOF_WAIT`.
#[cfg(target_os = "macos")]
fn same_user_by_lsof(stream: &TcpStream, peer: SocketAddr) -> io::Result<bool> {
    use std::process::{Command, Stdio};
    const LSOF: &str = "/usr/sbin/lsof";
    const LSOF_WAIT: Duration = Duration::from_secs(2);
    let (SocketAddr::V4(peer), SocketAddr::V4(us)) = (peer, stream.local_addr()?) else {
        return Ok(false);
    };
    let me = super::private_fs::my_uid()?;
    let spawned = Command::new(LSOF)
        .args(["-n", "-P", "-Fpun"])
        .arg(format!("-iTCP@{}:{}", peer.ip(), peer.port()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        // No such tool on this system: like Linux without its table, the token is the door.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    let deadline = Instant::now() + LSOF_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::ErrorKind::TimedOut.into());
            }
        }
    }
    let mut listed = String::new();
    if let Some(out) = child.stdout.take() {
        out.take(64 * 1024).read_to_string(&mut listed)?;
    }
    let end = |a: std::net::SocketAddrV4| (a.ip().octets(), a.port());
    Ok(relay::lsof_peer_uid(&listed, end(peer), end(us)) == Some(me))
}
