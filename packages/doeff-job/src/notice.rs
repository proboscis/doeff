//! The retirement notice a worker writes to a job that is replaced by a new generation (`retired`, and `handoff-abandoned` when the replacement is given up).
//!
//! The worker's watcher (`doeff-watch --notice-env N`) makes a pipe, gives the job its read end and tells the job the fd in the variable `N` as
//! `<fd number>:<pipe inode>`. The variable alone proves nothing (a descendant that inherited the environment but not the fd would read some other
//! file), so the reader uses the fd only when `fstat` says it is a FIFO with that inode. A variable that is absent, or names an fd that is not that pipe,
//! gives a reader that never yields a word (the job simply is not retired by a worker); a variable that cannot be read is an error that names it.
//!
//! The words are spelled once, here ([`Retirement::word`]): the same spelling as the worker's stop reasons (`retired`, `handoff-abandoned`). An unknown
//! word is an error, never replaced by a default notice. The end of the pipe yields nothing: a stop and an end come through the stop signal
//! ([`crate::stop`]), not through this pipe.

use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::{FromRawFd, RawFd};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

use crate::context::var;

/// The variable that carries the notice pipe's `<fd>:<inode>` (the worker's host contract names it, and `--notice-env` of the watcher is given it).
pub const NOTICE_ENV: &str = var::NOTICE_FD;

/// What the worker tells a job it has replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retirement {
    /// The new generation is up: this process retires (it is stopped once the new one is counted Ready, unless it holds the retirement lease).
    Retired,
    /// The replacement was given up: this process stays the running one.
    HandoffAbandoned,
}

impl Retirement {
    /// The word on the pipe (one line).
    pub const fn word(self) -> &'static str {
        match self {
            Retirement::Retired => "retired",
            Retirement::HandoffAbandoned => "handoff-abandoned",
        }
    }

    /// Reads a word (without its line end). An unknown word is refused by name.
    pub fn of_word(word: &str) -> Result<Retirement, NoticeError> {
        [Retirement::Retired, Retirement::HandoffAbandoned]
            .into_iter()
            .find(|notice| notice.word() == word)
            .ok_or_else(|| NoticeError::UnknownWord(word.to_string()))
    }
}

/// Why a notice cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeError {
    /// The variable's value is not `<fd>:<inode>`.
    BadVariable { name: String, value: String },
    /// A line on the pipe is not a retirement word.
    UnknownWord(String),
    /// The operating system refused (fstat, fcntl, starting the reading thread).
    Os(String),
}

impl fmt::Display for NoticeError {
    /// The sentence that says why the notice pipe cannot be used.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoticeError::BadVariable { name, value } => write!(f, "{name} = {value:?} is not <fd>:<inode> (two decimal numbers)"),
            NoticeError::UnknownWord(word) => write!(f, "{word:?} is not a retirement word (retired, handoff-abandoned)"),
            NoticeError::Os(what) => write!(f, "the notice pipe: {what}"),
        }
    }
}

impl std::error::Error for NoticeError {}

/// The pipe the worker named: its read end's fd and the inode it must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticePipe {
    pub fd: RawFd,
    pub inode: u64,
}

impl NoticePipe {
    /// Reads the variable `name`'s value `given` (`<fd>:<inode>`).
    pub fn parse(name: &str, given: &str) -> Result<NoticePipe, NoticeError> {
        let bad = || NoticeError::BadVariable { name: name.to_string(), value: given.to_string() };
        let (fd, inode) = given.split_once(':').ok_or_else(bad)?;
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        if !digits(fd) || !digits(inode) {
            return Err(bad());
        }
        Ok(NoticePipe { fd: fd.parse().map_err(|_| bad())?, inode: inode.parse().map_err(|_| bad())? })
    }

    /// Whether the fd is open in this process and is a FIFO with the named inode. A closed fd is not an error (a descendant that did not inherit it).
    pub fn is_own(&self) -> Result<bool, NoticeError> {
        // SAFETY: `stat` is plain data that fstat fills; the fd is only looked at.
        let mut seen: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `seen` is a valid out pointer for the whole call.
        if unsafe { libc::fstat(self.fd, &mut seen) } != 0 {
            let error = std::io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::EBADF) { Ok(false) } else { Err(NoticeError::Os(format!("fstat {}: {error}", self.fd))) };
        }
        Ok((seen.st_mode & libc::S_IFMT) == libc::S_IFIFO && seen.st_ino as u64 == self.inode)
    }

    /// The read end must not be inherited by what this process starts.
    fn close_on_exec(&self) -> Result<(), NoticeError> {
        // SAFETY: fcntl on an fd this process owns, with integer arguments.
        let flags = unsafe { libc::fcntl(self.fd, libc::F_GETFD) };
        // SAFETY: as above.
        if flags < 0 || unsafe { libc::fcntl(self.fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
            return Err(NoticeError::Os(format!("fcntl {}: {}", self.fd, std::io::Error::last_os_error())));
        }
        Ok(())
    }
}

/// The words that reach this process, in order. Without a pipe of its own it never yields (it is not an error to be a job nobody retires).
pub struct Notices {
    receiver: Receiver<Result<Retirement, NoticeError>>,
    /// Keeps the channel open when there is no pipe or the pipe ended, so a wait times out instead of reporting a disconnect.
    _keep: Sender<Result<Retirement, NoticeError>>,
}

impl Notices {
    /// Reads the variable [`NOTICE_ENV`] from this process's environment.
    pub fn from_process() -> Result<Notices, NoticeError> {
        Notices::from_lookup(NOTICE_ENV, &|name| std::env::var(name).ok())
    }

    /// Reads the notice pipe that the variable `name` names, through `lookup`. An absent variable means no pipe, and one that is present but unreadable is
    /// an error that names it. When the fd is that pipe, a thread reads its lines.
    pub fn from_lookup(name: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Notices, NoticeError> {
        let (sender, receiver) = channel();
        let notices = Notices { receiver, _keep: sender.clone() };
        let Some(given) = lookup(name) else { return Ok(notices) };
        let pipe = NoticePipe::parse(name, &given)?;
        if !pipe.is_own()? {
            return Ok(notices);
        }
        pipe.close_on_exec()?;
        // SAFETY: `is_own` showed the fd is open and a pipe; from here on this reader is its only user and closes it at the end.
        let reader = BufReader::new(unsafe { File::from_raw_fd(pipe.fd) });
        std::thread::Builder::new()
            .name("notice-pipe".to_string())
            .spawn(move || read_lines(reader, &sender))
            .map_err(|error| NoticeError::Os(format!("starting the reading thread: {error}")))?;
        Ok(notices)
    }

    /// The next word, or `None` when none came within `wait`.
    pub fn recv_timeout(&self, wait: Duration) -> Option<Result<Retirement, NoticeError>> {
        self.receiver.recv_timeout(wait).ok()
    }

    /// The next word if one is already there.
    pub fn try_recv(&self) -> Option<Result<Retirement, NoticeError>> {
        self.receiver.try_recv().ok()
    }
}

/// Reads lines until the end of the pipe: a line is trimmed, an empty one is dropped, a word that is not a retirement word is sent as an error.
fn read_lines(mut reader: BufReader<File>, sender: &Sender<Result<Retirement, NoticeError>>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let word = String::from_utf8_lossy(&line);
                let word = word.trim();
                if !word.is_empty() && sender.send(Retirement::of_word(word)).is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::IntoRawFd;

    /// A pipe: (read fd, write end as a file, the read end's inode).
    fn pipe() -> (RawFd, File, u64) {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two fds pipe fills.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let pipe = NoticePipe { fd: fds[0], inode: 0 };
        // SAFETY: the write end is owned by this test and used once.
        let writer = unsafe { File::from_raw_fd(fds[1]) };
        let mut seen: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::fstat(pipe.fd, &mut seen) }, 0);
        (fds[0], writer, seen.st_ino as u64)
    }

    fn variable(value: String) -> impl Fn(&str) -> Option<String> {
        move |name| (name == "N").then(|| value.clone())
    }

    #[test]
    fn the_words_are_spelled_once_and_read_back() {
        for notice in [Retirement::Retired, Retirement::HandoffAbandoned] {
            assert_eq!(Retirement::of_word(notice.word()), Ok(notice));
        }
        assert_eq!((Retirement::Retired.word(), Retirement::HandoffAbandoned.word()), ("retired", "handoff-abandoned"));
    }

    #[test]
    fn a_word_that_is_not_a_retirement_word_is_refused_by_name() {
        for word in ["", "Retired", "retired ", "spec-changed", "cut-off"] {
            assert_eq!(Retirement::of_word(word), Err(NoticeError::UnknownWord(word.to_string())));
        }
    }

    #[test]
    fn the_variable_is_two_decimal_numbers() {
        assert_eq!(NoticePipe::parse("N", "7:12345"), Ok(NoticePipe { fd: 7, inode: 12345 }));
        for value in ["", "7", "7:", ":5", "7:5:3", "x:5", "7:y", "-1:5", "7:-5", "7 :5", "7:5 ", "+7:5", "99999999999999999999:1", "7:99999999999999999999"] {
            let error = NoticePipe::parse("N", value).unwrap_err();
            assert_eq!(error, NoticeError::BadVariable { name: "N".to_string(), value: value.to_string() }, "{value:?}");
            assert!(error.to_string().contains('N'), "{error}");
        }
    }

    #[test]
    fn an_fd_is_ours_only_when_it_is_a_pipe_with_the_named_inode() {
        let (fd, _writer, inode) = pipe();
        assert_eq!(NoticePipe { fd, inode }.is_own(), Ok(true));
        assert_eq!(NoticePipe { fd, inode: inode + 1 }.is_own(), Ok(false));
        // a regular file is not the pipe, whatever its inode
        let file = File::open("/dev/null").unwrap().into_raw_fd();
        assert_eq!(NoticePipe { fd: file, inode }.is_own(), Ok(false));
        // SAFETY: closing the fd this test opened.
        unsafe { libc::close(file) };
        // a closed fd is not an error: it is a descendant that did not inherit the pipe
        assert_eq!(NoticePipe { fd: file, inode }.is_own(), Ok(false));
    }

    #[test]
    fn without_the_variable_nothing_ever_comes() {
        let notices = Notices::from_lookup("N", &|_| None).unwrap();
        assert!(notices.recv_timeout(Duration::from_millis(50)).is_none());
    }

    #[test]
    fn a_variable_that_cannot_be_read_is_an_error_not_an_empty_box() {
        let error = Notices::from_lookup("N", &variable("seven".to_string())).err().unwrap();
        assert_eq!(error, NoticeError::BadVariable { name: "N".to_string(), value: "seven".to_string() });
    }

    #[test]
    fn the_lines_of_its_own_pipe_come_as_words_in_order() {
        let (fd, mut writer, inode) = pipe();
        let notices = Notices::from_lookup("N", &variable(format!("{fd}:{inode}"))).unwrap();
        writer.write_all(b"retired\n\n  handoff-abandoned  \nretired\n").unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(notices.recv_timeout(wait), Some(Ok(Retirement::Retired)));
        assert_eq!(notices.recv_timeout(wait), Some(Ok(Retirement::HandoffAbandoned)));
        assert_eq!(notices.recv_timeout(wait), Some(Ok(Retirement::Retired)));
        assert!(notices.recv_timeout(Duration::from_millis(50)).is_none());
    }

    #[test]
    fn an_unknown_word_comes_as_an_error_and_the_next_word_still_comes() {
        let (fd, mut writer, inode) = pipe();
        let notices = Notices::from_lookup("N", &variable(format!("{fd}:{inode}"))).unwrap();
        writer.write_all(b"spec-changed\nretired\n").unwrap();
        let wait = Duration::from_secs(5);
        assert_eq!(notices.recv_timeout(wait), Some(Err(NoticeError::UnknownWord("spec-changed".to_string()))));
        assert_eq!(notices.recv_timeout(wait), Some(Ok(Retirement::Retired)));
    }

    #[test]
    fn a_pipe_that_is_not_the_named_one_is_never_read() {
        let (named_fd, _named_writer, named_inode) = pipe();
        let (other_fd, mut other_writer, _) = pipe();
        // the variable names an fd number that is another pipe (an inherited environment with a different fd table)
        let notices = Notices::from_lookup("N", &variable(format!("{other_fd}:{}", named_inode + 1000))).unwrap();
        other_writer.write_all(b"retired\n").unwrap();
        assert!(notices.recv_timeout(Duration::from_millis(100)).is_none());
        // the fd it did not read is still open and holds the line
        let mut kept = [0u8; 8];
        // SAFETY: reading from an fd this test owns into a buffer of the given size.
        let count = unsafe { libc::read(other_fd, kept.as_mut_ptr().cast(), kept.len()) };
        assert_eq!(&kept[..usize::try_from(count).unwrap()], b"retired\n");
        let _ = named_fd;
    }

    #[test]
    fn the_end_of_the_pipe_yields_nothing() {
        let (fd, writer, inode) = pipe();
        let notices = Notices::from_lookup("N", &variable(format!("{fd}:{inode}"))).unwrap();
        drop(writer);
        assert!(notices.recv_timeout(Duration::from_millis(100)).is_none());
    }
}
