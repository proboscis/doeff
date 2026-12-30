//! One question and one answer between two processes of one user that know the same name, over Linux's abstract socket namespace.

use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Duration;

/// How long one side waits for the other on the socket. A host answers after its own judgment, which the land gate stops within seconds; a guest sends at once.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
const ASK_WAIT: Duration = Duration::from_millis(500);
/// The most bytes one side reads of the other: a question is a few paths, an answer the printed hits of one gate.
const MAX_ASK_BYTES: u64 = 1 << 20;
const MAX_ANSWER_BYTES: u64 = 16 << 20;

/// A name two processes may meet at.
pub(super) struct SocketName(SocketAddr);

impl SocketName {
    /// The name spelled `name` (None when it is not one the namespace can have).
    pub(super) fn of(name: &str) -> Option<Self> {
        SocketAddr::from_abstract_name(name).ok().map(Self)
    }

    /// The holder of the name from now on (None when another process holds it, or it cannot be taken).
    pub(super) fn hold(&self) -> Option<Listener> {
        let listener = UnixListener::bind_addr(&self.0).ok()?;
        // Looked at between other work, never waited for: a socket that cannot be asked without waiting is not held.
        listener.set_nonblocking(true).ok()?;
        Some(Listener(listener))
    }

    /// The answer of the name's holder to `asked`, waited for up to `ANSWER_WAIT` (empty when the holder declined).
    pub(super) fn call(&self, asked: &[u8]) -> Result<Vec<u8>, Unanswered> {
        let stream = UnixStream::connect_addr(&self.0).map_err(|error| if error.kind() == ErrorKind::ConnectionRefused { Unanswered::Released } else { Unanswered::Failed })?;
        answer_over(stream, asked).ok_or(Unanswered::Failed)
    }
}

/// Why a call has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unanswered {
    /// Nobody listens at the name any more: it is free, or free as soon as the last copy of the listener's descriptor is closed.
    Released,
    /// The holder is another user, the connection failed, or the answer is over `MAX_ANSWER_BYTES`.
    Failed,
}

/// The answer to `asked` from the other end of `stream` (None when that is another user, the connection failed, or the answer is over `MAX_ANSWER_BYTES`).
fn answer_over(mut stream: UnixStream, asked: &[u8]) -> Option<Vec<u8>> {
    if !same_user(&stream) {
        return None;
    }
    stream.set_read_timeout(Some(ANSWER_WAIT)).ok()?;
    stream.write_all(asked).ok()?;
    stream.shutdown(Shutdown::Write).ok()?;
    read_whole(stream, MAX_ANSWER_BYTES)
}

/// The holder of a name (the name goes away with it).
///
/// Letting go is an explicit shutdown, not only the close: a child process another thread is starting holds a copy of the descriptor from its fork to its exec. The name stays bound until that copy
/// is gone, and without the shutdown a caller would still be let in to wait for a host that has left.
pub(super) struct Listener(UnixListener);

impl Drop for Listener {
    /// Refuses every later caller, whoever else holds a copy of the descriptor.
    fn drop(&mut self) {
        // SAFETY: the descriptor is open until this value is gone. If the call fails, the close that follows still lets the name go once no copy is left.
        unsafe { libc::shutdown(self.0.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

impl Listener {
    /// A copy of the descriptor, as a child process inherits it between its fork and its exec.
    #[cfg(test)]
    pub(super) fn copy(&self) -> UnixListener {
        self.0.try_clone().unwrap()
    }

    /// The next caller that waits for an answer (None when none does now).
    pub(super) fn next_caller(&self) -> Option<Caller> {
        self.0.accept().ok().map(|(stream, _)| Caller(stream))
    }
}

/// A process that called the name and waits for its answer (dropped unanswered, its connection is closed).
pub(super) struct Caller(UnixStream);

impl Caller {
    /// The caller's question, waited for up to `ASK_WAIT` (None when it runs as another user, the connection failed, or the question is over `MAX_ASK_BYTES`).
    pub(super) fn asked(&mut self) -> Option<Vec<u8>> {
        let Self(stream) = self;
        if !same_user(stream) {
            return None;
        }
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(ASK_WAIT)).ok()?;
        read_whole(&*stream, MAX_ASK_BYTES)
    }

    /// Sends the caller `reply` and closes the connection (None when it could not be sent).
    pub(super) fn reply(self, reply: &[u8]) -> Option<()> {
        let Self(mut stream) = self;
        stream.write_all(reply).ok()
    }
}

/// All that `from` has to its end (None when that is over `max` bytes, or the read failed).
fn read_whole(from: impl Read, max: u64) -> Option<Vec<u8>> {
    let mut read = Vec::new();
    from.take(max + 1).read_to_end(&mut read).ok()?;
    (read.len() as u64 <= max).then_some(read)
}

/// Whether the other end runs as this process's user (the abstract namespace has no file permissions).
fn same_user(stream: &UnixStream) -> bool {
    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the descriptor is open for the call, and `peer` and `size` are a ucred and its size, as SO_PEERCRED writes.
    let read = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, std::ptr::from_mut(&mut peer).cast(), &mut size) };
    // SAFETY: getuid takes nothing and cannot fail.
    read == 0 && peer.uid == unsafe { libc::getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_over_the_most_bytes_is_not_read_as_a_whole() {
        assert_eq!(read_whole(&b"1234"[..], 4), Some(b"1234".to_vec()));
        assert_eq!(read_whole(&b"12345"[..], 4), None);
        assert_eq!(read_whole(&b""[..], 4), Some(Vec::new()));
    }
}
