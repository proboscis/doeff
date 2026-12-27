//! One child process as the operating system sees it: its pid, the signals sent to it, its end.

use std::io;
use std::mem::MaybeUninit;
use std::time::Duration;

use super::watched::Watched;

/// The signals that take a process down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
    Kill,
}

impl Signal {
    /// The name and the number of the signal.
    fn name_and_number(self) -> (&'static str, libc::c_int) {
        match self {
            Signal::Interrupt => ("SIGINT", libc::SIGINT),
            Signal::Terminate => ("SIGTERM", libc::SIGTERM),
            Signal::Kill => ("SIGKILL", libc::SIGKILL),
        }
    }
}

/// What is known of the process.
#[derive(Default)]
struct Known {
    exit: Option<i32>,
    signal_answers: Vec<String>,
}

/// A child of this process that nobody else reaps.
///
/// It is reaped under the lock its signals are sent under, so a signal cannot reach another process that was given the same pid.
pub struct Process {
    pid: libc::pid_t,
    known: Watched<Known>,
}

impl Process {
    /// The running child `pid`.
    pub fn new(pid: u32) -> Self {
        Process { pid: pid as libc::pid_t, known: Watched::new(Known::default()) }
    }

    /// The process id.
    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// The exit code, `-n` for a process ended by signal n, or `None` while it runs.
    pub fn exit_code(&self) -> Option<i32> {
        self.known.read(|known| known.exit)
    }

    /// Each signal sent with what the operating system answered, oldest first.
    pub fn signal_answers(&self) -> Vec<String> {
        self.known.read(|known| known.signal_answers.clone())
    }

    /// Send `signal`, noting what the operating system answered. Returns whether it was sent (`false` for a process that is down).
    pub fn signal(&self, signal: Signal) -> bool {
        self.known.change(|known| {
            if known.exit.is_some() {
                return false;
            }
            let (name, number) = signal.name_and_number();
            // SAFETY: kill(2) takes no pointers. The child is not reaped while the lock is held, so the pid is its own.
            let refused = (unsafe { libc::kill(self.pid, number) } != 0).then(io::Error::last_os_error);
            known.signal_answers.push(refused.as_ref().map_or_else(|| format!("{name}=sent"), |error| format!("{name}={error}")));
            refused.is_none()
        })
    }

    /// Whether the process is down, waiting for at most `limit` until it is.
    pub fn down_within(&self, limit: Duration) -> bool {
        self.known.wait(limit, |known| known.exit.is_some())
    }

    /// Block until the process ended, noting its exit code. One thread calls it, once.
    pub fn reap(&self) {
        wait_without_reaping(self.pid);
        self.known.change(|known| known.exit = Some(reaped_code(self.pid)));
    }
}

/// Block until the child `pid` ended, leaving it to be reaped.
fn wait_without_reaping(pid: libc::pid_t) {
    loop {
        let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: waitid fills the siginfo it is given. WNOWAIT leaves the child for `reaped_code`.
        let answer = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT) };
        if answer == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

/// Reap the ended child `pid`. Returns its exit code: `-n` when signal n ended it, 0 when someone else reaped it.
fn reaped_code(pid: libc::pid_t) -> i32 {
    let mut status = 0;
    // SAFETY: waitpid fills the integer it is given.
    match unsafe { libc::waitpid(pid, &mut status, 0) } {
        reaped if reaped != pid => 0,
        _ if libc::WIFSIGNALED(status) => -libc::WTERMSIG(status),
        _ => libc::WEXITSTATUS(status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::zombie_processes)] // `reap` waits for it, which is what is tested
    fn a_process_that_is_down_gets_no_signal() {
        let child = std::process::Command::new("/bin/sh").args(["-c", "exit 7"]).spawn().unwrap();
        let process = Process::new(child.id());
        process.reap();
        assert_eq!(process.exit_code(), Some(7));
        assert!(!process.signal(Signal::Kill));
        assert!(process.signal_answers().is_empty());
    }
}
