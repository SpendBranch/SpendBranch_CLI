//! Who is on the other end of a connection to the relay: only this user gets in.
#[cfg(unix)]
use crate::relay;
#[cfg(unix)]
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
/// door. What cannot be found out is a no, except a system with no such table or tool at all.
// ponytail: Windows (GetExtendedTcpTable) needs FFI, which this crate does not allow.
pub fn same_user(stream: &TcpStream, peer: SocketAddr) -> bool {
    same_user_quick(stream, peer) && same_user_slow(stream, peer)
}

/// The part of `same_user` that only reads a table: Linux's `/proc/net/tcp`.
pub(super) fn same_user_quick(stream: &TcpStream, peer: SocketAddr) -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let (SocketAddr::V4(peer), Ok(SocketAddr::V4(us))) = (peer, stream.local_addr()) else {
            return false;
        };
        match std::fs::read_to_string("/proc/net/tcp") {
            Ok(table) => {
                let me = super::private_fs::my_uid().ok();
                let end = |a: std::net::SocketAddrV4| (a.ip().octets(), a.port());
                me.is_some() && relay::peer_uid(&table, end(peer), end(us)) == me
            }
            Err(e) => e.kind() == io::ErrorKind::NotFound,
        }
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = (stream, peer);
        true
    }
}

/// The part of `same_user` that starts a program and may take seconds: macOS's `lsof`.
pub(super) fn same_user_slow(stream: &TcpStream, peer: SocketAddr) -> bool {
    #[cfg(target_os = "macos")]
    {
        same_user_by_lsof(stream, peer)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (stream, peer);
        true
    }
}

/// macOS keeps no table to read, and the socket call that names a peer works only for local
/// (Unix) sockets. `lsof`, run by its full path with no shell, lists this user's sockets on the
/// client's port: the client's end must be among them, held by a process of this user. Another
/// user's sockets are not listed to us, so they never pass. Bounded by `LSOF_WAIT`.
#[cfg(target_os = "macos")]
fn same_user_by_lsof(stream: &TcpStream, peer: SocketAddr) -> bool {
    use std::process::{Command, Stdio};
    const LSOF: &str = "/usr/sbin/lsof";
    const LSOF_WAIT: Duration = Duration::from_secs(2);
    let (SocketAddr::V4(peer), Ok(SocketAddr::V4(us))) = (peer, stream.local_addr()) else {
        return false;
    };
    let Ok(me) = super::private_fs::my_uid() else {
        return false;
    };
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
        Err(e) => return e.kind() == io::ErrorKind::NotFound,
    };
    let deadline = Instant::now() + LSOF_WAIT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
    let mut listed = String::new();
    let read = child
        .stdout
        .take()
        .map(|out| out.take(64 * 1024).read_to_string(&mut listed));
    let end = |a: std::net::SocketAddrV4| (a.ip().octets(), a.port());
    matches!(read, Some(Ok(_))) && relay::lsof_peer_uid(&listed, end(peer), end(us)) == Some(me)
}
