//! The owner of the job (ADR-DOE-CLUSTER-007 R1 — shim.py: OwnerBoard, owned_lines, worker_gone, take_of, owner_served, owner_listener).
//! Owner 0 is stdin (the worker that started the watcher); later generations take the job over the owner socket by passing their input pipe's
//! read end (SCM_RIGHTS) with the line `take <generation>`. Only the current owner's lines are relayed, and only the current owner's end of
//! file stops the job.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::{FromRawFd, IntoRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::helper::helper_thread;
use crate::job::NoticeRelay;
use crate::sys;

/// The line relayed to the job when its owner vanished and it is let to end by itself (process_host's retirement-line).
pub const RETIRED_LINE: &[u8] = b"retired\n";
const TOOK_LINE: &[u8] = b"took\n";
const REFUSED_LINE: &[u8] = b"refused\n";
const OWNER_LISTENING: &str = "shim: 持ち主の socket で待ち受けを始めた";
/// How long a take connection may wait before sending its line.
const TAKE_SECONDS: Duration = Duration::from_secs(5);

struct BoardState {
    owner: u64,
    gone: bool,
}

/// What every owner reader shares: the board, how the vanishing of the owner is handled, and the relay.
pub struct OwnerLoss {
    board: Mutex<BoardState>,
    leads_group: bool,
    relay: Option<NoticeRelay>,
    orphan_seconds: Option<f64>,
}

impl OwnerLoss {
    pub fn new(leads_group: bool, relay: Option<NoticeRelay>, orphan_seconds: Option<f64>) -> Arc<OwnerLoss> {
        Arc::new(OwnerLoss { board: Mutex::new(BoardState { owner: 0, gone: false }), leads_group, relay, orphan_seconds })
    }

    fn is_current(&self, owner: u64) -> bool {
        self.board.lock().unwrap_or_else(|p| p.into_inner()).owner == owner
    }

    fn vanished(&self, owner: u64) -> bool {
        let mut board = self.board.lock().unwrap_or_else(|p| p.into_inner());
        if board.owner != owner {
            return false;
        }
        board.gone = true;
        true
    }

    fn took(&self) -> Option<u64> {
        let mut board = self.board.lock().unwrap_or_else(|p| p.into_inner());
        if board.gone {
            return None;
        }
        board.owner += 1;
        Some(board.owner)
    }

    fn relayed(&self, line: &[u8]) {
        if let Some(relay) = &self.relay {
            relay.relayed(line);
        }
    }
}

/// TERM to the stop targets: the own group when the watcher leads it (the job gets it too), otherwise the watcher alone (it forwards to the job).
fn stop(leads_group: bool) {
    let me = sys::getpid();
    let _ = if leads_group { sys::killpg(me, libc::SIGTERM) } else { sys::kill(me, libc::SIGTERM) };
}

/// The current owner vanished: stop the job at once, or (with orphan seconds) relay the retirement and stop it only after that many seconds.
fn worker_gone(loss: &OwnerLoss) {
    match loss.orphan_seconds {
        None => {
            eprintln!("shim: worker が消えたので job を止めます");
            stop(loss.leads_group);
        }
        Some(seconds) => {
            eprintln!("shim: worker が消えた — 退いた job として、自分で終わるのを最長 {} 秒待ちます", python_g(seconds));
            loss.relayed(RETIRED_LINE);
            let leads_group = loss.leads_group;
            let _ = helper_thread("orphan-stop", 32 << 10, move || {
                std::thread::sleep(Duration::from_secs_f64(seconds));
                eprintln!("shim: worker が消えてから {} 秒を越えた — job を止めます", python_g(seconds));
                stop(leads_group);
            });
        }
    }
}

/// Seconds written as Python's `{:g}` (no trailing zeros, integers without a point).
fn python_g(seconds: f64) -> String {
    if seconds.fract() == 0.0 && seconds.abs() < 1e16 {
        format!("{}", seconds as i64)
    } else {
        format!("{seconds}")
    }
}

/// Reads one owner's stream line by line: relays the lines while it is the current owner, and on its end of file stops the job if it still is.
fn owned_lines(owner: u64, stream: impl Read, loss: &OwnerLoss) {
    let mut reader = BufReader::with_capacity(4096, stream);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if loss.is_current(owner) {
                    loss.relayed(&line);
                }
            }
        }
    }
    if loss.vanished(owner) {
        worker_gone(loss);
    }
}

/// Starts the reader of stdin (owner 0).
pub fn watch_stdin(loss: &Arc<OwnerLoss>) {
    let loss = Arc::clone(loss);
    let _ = helper_thread("owner-0", 64 << 10, move || {
        // SAFETY: fd 0 stays open for the life of the process; ManuallyDrop keeps it from being closed.
        let stdin = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(0) });
        owned_lines(0, &*stdin, &loss);
    });
}

/// Reads a take request: the first byte carries exactly one fd (the next owner's input pipe), and the line is `take <generation>`.
fn take_of(connection: &UnixStream) -> Result<RawFd, String> {
    connection.set_read_timeout(Some(TAKE_SECONDS)).map_err(|e| format!("頼みを読めない: {e}"))?;
    let (head, fds) = received(connection).map_err(|e| format!("頼みを読めない: {e}"))?;
    let mut text = head;
    if !text.is_empty() && !text.ends_with(b"\n") {
        let mut reader = BufReader::new(connection);
        if let Err(e) = reader.read_until(b'\n', &mut text) {
            fds.iter().for_each(|&fd| sys::close(fd));
            return Err(format!("頼みを読めない: {e}"));
        }
    }
    let words: Vec<String> = String::from_utf8_lossy(&text).split_whitespace().map(str::to_string).collect();
    match (words.as_slice(), fds.as_slice()) {
        ([take, _generation], [fd]) if take == "take" => Ok(*fd),
        _ => {
            fds.iter().for_each(|&fd| sys::close(fd));
            Err(format!("引き取りの頼みの形でない(語 {} 個・fd {} 個)", words.len(), fds.len()))
        }
    }
}

/// recvmsg of one byte with up to two fds.
fn received(connection: &UnixStream) -> std::io::Result<(Vec<u8>, Vec<RawFd>)> {
    use std::os::fd::AsRawFd;
    let mut byte = [0u8; 1];
    // SAFETY: CMSG_SPACE is a size computation.
    let space = unsafe { libc::CMSG_SPACE((2 * std::mem::size_of::<RawFd>()) as u32) } as usize;
    let mut control = vec![0u8; space];
    let mut iov = libc::iovec { iov_base: byte.as_mut_ptr().cast(), iov_len: 1 };
    // SAFETY: msghdr points only at buffers we own; recvmsg fills them.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut iov;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;
    let n = loop {
        let n = unsafe { libc::recvmsg(connection.as_raw_fd(), &mut message, 0) };
        if n >= 0 {
            break n;
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    };
    let mut fds = Vec::new();
    // SAFETY: walking the control messages recvmsg wrote, with the libc helpers.
    unsafe {
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(header) as *const RawFd;
                let count = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / std::mem::size_of::<RawFd>();
                for index in 0..count {
                    let fd = std::ptr::read_unaligned(data.add(index));
                    let flags = libc::fcntl(fd, libc::F_GETFD);
                    libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
                    fds.push(fd);
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    Ok((byte[..n as usize].to_vec(), fds))
}

fn served(listener: UnixListener, loss: Arc<OwnerLoss>) {
    for connection in listener.incoming() {
        let Ok(mut connection) = connection else { continue };
        match take_of(&connection) {
            Ok(fd) => match loss.took() {
                None => {
                    sys::close(fd);
                    let _ = connection.write_all(REFUSED_LINE);
                }
                Some(owner) => {
                    let _ = connection.write_all(TOOK_LINE);
                    eprintln!("shim: 持ち主 {owner} が引き取った");
                    let loss = Arc::clone(&loss);
                    let _ = helper_thread("owner-next", 64 << 10, move || {
                        // SAFETY: the fd came to us over SCM_RIGHTS and is owned by this File from now on.
                        let stream = unsafe { std::fs::File::from_raw_fd(fd) };
                        owned_lines(owner, stream, &loss);
                    });
                }
            },
            Err(reason) => {
                eprintln!("shim: 引き取りを断った({reason})");
                let _ = connection.write_all(REFUSED_LINE);
            }
        }
    }
}

/// Answers the name the owner socket is opened under before it is shown at `path` (`.sock` becomes `.open`), or an InvalidInput error when
/// `path` does not end in `.sock`. The directory and the length stay the same, so a path within the limit of a unix socket name still fits.
fn opening_name(path: &str) -> std::io::Result<String> {
    let stem = path.strip_suffix(".sock").ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path does not end in .sock"))?;
    Ok(format!("{stem}.open"))
}

/// Answers the owner socket listening at `path`, or the error of the step that failed (the name, the bind or the rename) with neither `path` nor
/// its `opening_name` left behind. Stale files of both names are removed first, and the socket is bound under umask 077 and listens under
/// `opening_name` before it is renamed to `path`, so `path` is never there without accepting.
fn opened(path: &str) -> std::io::Result<UnixListener> {
    let opening = opening_name(path)?;
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(&opening);
    // SAFETY: umask takes and returns a mode.
    let previous = unsafe { libc::umask(0o077) };
    let bound = UnixListener::bind(&opening);
    unsafe { libc::umask(previous) };
    let fd = bound?.into_raw_fd();
    // SAFETY: listen on the socket we own (a backlog of 4, as the Python shim).
    unsafe { libc::listen(fd, 4) };
    // SAFETY: the fd is the listener we just took apart.
    let listener = unsafe { UnixListener::from_raw_fd(fd) };
    std::fs::rename(&opening, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&opening);
    })?;
    Ok(listener)
}

/// Serves takes on a thread from the socket `opened` at `path`, or answers the error of the socket or of the thread with no file left at `path`.
/// The listening line on stderr tells a waiting reader that it can connect.
pub fn listen(path: &str, loss: &Arc<OwnerLoss>) -> std::io::Result<()> {
    let listener = opened(path)?;
    let loss = Arc::clone(loss);
    helper_thread("owner-socket", 64 << 10, move || served(listener, loss)).inspect_err(|_| {
        let _ = std::fs::remove_file(path);
    })?;
    eprintln!("{OWNER_LISTENING} {path}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_read_like_python_g() {
        assert_eq!(python_g(3.0), "3");
        assert_eq!(python_g(0.5), "0.5");
    }

    #[test]
    fn a_vanished_owner_refuses_later_takes() {
        let loss = OwnerLoss::new(false, None, Some(1.0));
        assert_eq!(loss.took(), Some(1));
        assert!(!loss.vanished(0));
        assert!(loss.vanished(1));
        assert_eq!(loss.took(), None);
    }

    /// The longest owner socket path the worker hands out (SOCKET_PATH_LIMIT in doeff-cluster's job_owners).
    const LONGEST_PATH: usize = 103;

    /// A fresh directory under /tmp (short, so a path of exactly LONGEST_PATH bytes fits), removed when the test ends.
    struct Place(std::path::PathBuf);

    impl Place {
        fn new(name: &str) -> Place {
            let place = Place(std::path::PathBuf::from(format!("/tmp/dw-{name}-{}", std::process::id())));
            let _ = std::fs::remove_dir_all(&place.0);
            std::fs::create_dir(&place.0).unwrap();
            place
        }

        /// A socket path of exactly LONGEST_PATH bytes, a different one for each serial.
        fn longest(&self, serial: usize) -> String {
            let head = format!("{}/{serial:04}", self.0.display());
            format!("{head}{}.sock", "x".repeat(LONGEST_PATH - head.len() - ".sock".len()))
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_visible_path_of_the_longest_length_accepts_at_once() {
        let place = Place::new("ready");
        for serial in 0..500 {
            let path = place.longest(serial);
            assert_eq!(path.len(), LONGEST_PATH);
            let seen = path.clone();
            // Connects as soon as the path is there: until then the only answer may be "no such file", never a refusal.
            let first = std::thread::spawn(move || loop {
                match UnixStream::connect(&seen) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => std::hint::spin_loop(),
                    answer => return answer.map(|_| ()),
                }
            });
            listen(&path, &OwnerLoss::new(false, None, None)).unwrap();
            assert!(first.join().unwrap().is_ok(), "the path was visible before it accepted (try {serial})");
        }
    }

    #[test]
    fn a_socket_that_cannot_open_leaves_no_path() {
        let place = Place::new("blocked");
        let path = place.longest(0);
        // Something else holds the name the socket is opened under, so the opening fails before anything is shown at the path.
        let held = opening_name(&path).unwrap();
        std::fs::create_dir(&held).unwrap();
        assert!(listen(&path, &OwnerLoss::new(false, None, None)).is_err());
        assert!(!std::path::Path::new(&path).exists());
    }

    #[test]
    fn a_socket_that_cannot_be_shown_leaves_no_opening_name() {
        let place = Place::new("unshown");
        let path = place.longest(0);
        // A directory at the path cannot be replaced by the socket, so the rename fails after the socket listens.
        std::fs::create_dir(&path).unwrap();
        assert!(listen(&path, &OwnerLoss::new(false, None, None)).is_err());
        assert!(!std::path::Path::new(&opening_name(&path).unwrap()).exists());
    }

    #[test]
    fn leftovers_of_an_earlier_watcher_do_not_stop_the_opening() {
        let place = Place::new("stale");
        let path = place.longest(0);
        let opening = opening_name(&path).unwrap();
        for left in [&path, &opening] {
            std::fs::write(left, b"").unwrap();
        }
        listen(&path, &OwnerLoss::new(false, None, None)).unwrap();
        assert!(UnixStream::connect(&path).is_ok());
        assert!(!std::path::Path::new(&opening).exists());
    }
}
