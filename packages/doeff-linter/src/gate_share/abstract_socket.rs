//! One question and one answer between two processes of one user that know the same name, over Linux's abstract socket namespace.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Duration;

/// How long one side waits for the other on the socket. A host answers after its own judgment, which the land gate stops within seconds; a guest sends at once.
const ANSWER_WAIT: Duration = Duration::from_secs(20);
const ASK_WAIT: Duration = Duration::from_millis(500);

/// A name two processes may meet at.
pub(super) struct SocketName(SocketAddr);

impl SocketName {
    /// The name spelled `name` (None when it is not one the namespace can have).
    pub(super) fn of(name: &str) -> Option<Self> {
        SocketAddr::from_abstract_name(name).ok().map(Self)
    }

    /// The holder of the name from now on (None when another process holds it, or it cannot be taken).
    pub(super) fn hold(&self) -> Option<Listener> {
        UnixListener::bind_addr(&self.0).ok().map(Listener)
    }

    /// The answer of the name's holder to `asked`, waited for up to `ANSWER_WAIT` (None when nobody of this user holds it, or the connection failed; empty when the holder declined).
    pub(super) fn call(&self, asked: &[u8]) -> Option<Vec<u8>> {
        let mut stream = UnixStream::connect_addr(&self.0).ok()?;
        if !same_user(&stream) {
            return None;
        }
        stream.set_read_timeout(Some(ANSWER_WAIT)).ok()?;
        stream.write_all(asked).ok()?;
        stream.shutdown(Shutdown::Write).ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).ok()?;
        Some(answer)
    }
}

/// The holder of a name (the name goes away with it).
pub(super) struct Listener(UnixListener);

impl Listener {
    /// The callers waiting for an answer, up to the moment none is left (it never waits for one: a socket that cannot be asked without waiting has none).
    pub(super) fn waiting_callers(self) -> impl Iterator<Item = Caller> {
        let ready = self.0.set_nonblocking(true).is_ok();
        std::iter::from_fn(move || if ready { self.0.accept().ok() } else { None }).map(|(stream, _)| Caller(stream))
    }
}

/// A process that called the name and waits for its answer (dropped unanswered, its connection is closed).
pub(super) struct Caller(UnixStream);

impl Caller {
    /// Sends the caller what `answer` makes of its question (None when it got no answer: it runs as another user, the connection failed, or `answer` made none).
    pub(super) fn answer(self, answer: impl FnOnce(&[u8]) -> Option<Vec<u8>>) -> Option<()> {
        let Self(mut stream) = self;
        if !same_user(&stream) {
            return None;
        }
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(ASK_WAIT)).ok()?;
        let mut asked = Vec::new();
        stream.read_to_end(&mut asked).ok()?;
        stream.write_all(&answer(&asked)?).ok()
    }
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
