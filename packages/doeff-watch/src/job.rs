//! Starting the job in the watcher's process group (shim.py: PopenSpawner and open_relay). The child gets stdin from /dev/null, only fds 0-2 and
//! the notice pipe's read end, default SIGPIPE and SIGXFSZ (as subprocess.Popen's restore_signals), and the environment plus the notice variable.

use std::ffi::CString;
use std::os::fd::RawFd;

use crate::sys;

/// The notice relay (#3672): the job inherits the read end and learns its number from an environment variable; the watcher writes stdin's lines
/// to the write end, which never blocks (a job that never reads notices must not stop the stdin reader).
pub struct NoticeRelay {
    pub env_name: String,
    read_fd: RawFd,
    pub write_fd: RawFd,
}

impl NoticeRelay {
    pub fn open(env_name: &str) -> std::io::Result<NoticeRelay> {
        let (read_fd, write_fd) = sys::pipe_cloexec()?;
        sys::set_nonblocking(write_fd);
        Ok(NoticeRelay { env_name: env_name.to_string(), read_fd, write_fd })
    }

    /// The write end an adopting caller already set up (the job holds the read end; this process never starts the job).
    pub fn given(write_fd: RawFd) -> NoticeRelay {
        sys::set_nonblocking(write_fd);
        NoticeRelay { env_name: String::new(), read_fd: -1, write_fd }
    }

    /// The variable's value: `<fd number>:<pipe inode>` (the reader uses the fd only when it is the same pipe).
    fn variable(&self) -> String {
        let inode = sys::fstat(self.read_fd).map(|s| s.st_ino as u64).unwrap_or(0);
        format!("{}={}:{inode}", self.env_name, self.read_fd)
    }

    /// Writes one line from the owner to the job (lines after the job closed the pipe, and lines into a full pipe, are dropped).
    pub fn relayed(&self, line: &[u8]) {
        sys::write_once(self.write_fd, line);
    }
}

fn environment(relay: Option<&NoticeRelay>) -> Vec<CString> {
    let skip = relay.map(|r| format!("{}=", r.env_name));
    let mut entries: Vec<CString> = std::env::vars_os()
        .map(|(name, value)| {
            let mut entry = name.into_encoded_bytes();
            entry.push(b'=');
            entry.extend(value.into_encoded_bytes());
            entry
        })
        .filter(|entry| skip.as_ref().map_or(true, |prefix| !entry.starts_with(prefix.as_bytes())))
        .filter_map(|entry| CString::new(entry).ok())
        .collect();
    if let Some(relay) = relay {
        entries.push(sys::cstring(&relay.variable()));
    }
    entries
}

/// In the child: close every fd from 3 up except the ones in `keep`.
fn close_others(keep: &[RawFd]) {
    let mut kept: Vec<RawFd> = keep.iter().copied().filter(|&fd| fd >= 3).collect();
    kept.sort_unstable();
    #[cfg(target_os = "linux")]
    {
        let mut first: u32 = 3;
        let mut ok = true;
        for &fd in kept.iter().chain(std::iter::once(&RawFd::MAX)) {
            let last = if fd == RawFd::MAX { u32::MAX } else { fd as u32 - 1 };
            // SAFETY: close_range takes integers; a kernel without it answers ENOSYS and the loop below runs.
            if first <= last && unsafe { libc::syscall(libc::SYS_close_range, first, last, 0) } != 0 {
                ok = false;
            }
            first = (fd as u32).saturating_add(1);
        }
        if ok {
            return;
        }
    }
    // SAFETY: sysconf and close take integers only.
    let max = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) }.clamp(256, 65_536) as RawFd;
    for fd in 3..max {
        if !kept.contains(&fd) {
            unsafe { libc::close(fd) };
        }
    }
}

/// Starts the job in the watcher's group and answers its pid. Must be called while the watcher has one thread (fork). A command that cannot be
/// executed is reported through a close-on-exec pipe and answered as Err (the job never ran).
pub fn spawn(command: &[String], relay: Option<&NoticeRelay>) -> Result<libc::pid_t, String> {
    let program = sys::cstring(&command[0]);
    let arguments: Vec<CString> = command.iter().map(|word| sys::cstring(word)).collect();
    let mut argv: Vec<*const libc::c_char> = arguments.iter().map(|a| a.as_ptr()).collect();
    argv.push(std::ptr::null());
    let environment = environment(relay);
    let mut envp: Vec<*const libc::c_char> = environment.iter().map(|e| e.as_ptr()).collect();
    envp.push(std::ptr::null());
    let path_value = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    let candidates: Vec<CString> = if command[0].contains('/') {
        vec![program]
    } else {
        path_value.split(':').map(|dir| sys::cstring(&format!("{}/{}", if dir.is_empty() { "." } else { dir }, command[0]))).collect()
    };
    let devnull = sys::cstring("/dev/null");
    let (report_read, report_write) = sys::pipe_cloexec().map_err(|e| format!("shim: pipe を作れない: {e}"))?;
    let keep = relay.map(|r| r.read_fd);
    // SAFETY: fork while single-threaded; the child only calls async-signal-safe functions on memory prepared before the fork.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(format!("shim: fork できない: {}", std::io::Error::last_os_error()));
    }
    if pid == 0 {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
            libc::signal(libc::SIGXFSZ, libc::SIG_DFL);
            let null = libc::open(devnull.as_ptr(), libc::O_RDONLY);
            if null >= 0 {
                libc::dup2(null, 0);
                if null != 0 {
                    libc::close(null);
                }
            }
            if let Some(fd) = keep {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            }
            close_others(&[keep.unwrap_or(-1), report_write]);
            let mut error: libc::c_int = libc::ENOENT;
            for candidate in &candidates {
                libc::execve(candidate.as_ptr(), argv.as_ptr(), envp.as_ptr());
                let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::ENOENT);
                if errno != libc::ENOENT && errno != libc::ENOTDIR {
                    error = errno;
                }
            }
            libc::write(report_write, (&error as *const libc::c_int).cast(), std::mem::size_of::<libc::c_int>());
            libc::_exit(127);
        }
    }
    sys::close(report_write);
    let mut buffer = [0u8; std::mem::size_of::<libc::c_int>()];
    let read = sys::read(report_read, &mut buffer);
    sys::close(report_read);
    if read == buffer.len() {
        let errno = libc::c_int::from_ne_bytes(buffer);
        let mut status: libc::c_int = 0;
        // SAFETY: reaps the child that failed to exec.
        unsafe { libc::waitpid(pid, &mut status, 0) };
        return Err(format!("shim: job を起こせない {:?}: {}", command[0], std::io::Error::from_raw_os_error(errno)));
    }
    if let Some(fd) = keep {
        sys::close(fd);
    }
    Ok(pid)
}
