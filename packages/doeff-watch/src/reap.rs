//! Stop signals, waiting for the job, and the clean-up of every descendant (shim.py: StopClock, signal_wakeups, harvested, awaited, swept,
//! settled). Reaping is done only by the main thread.

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::time::Duration;

use crate::sys::{self, PollOutcome};

/// Pause between clean-up rounds after KILL reached a child, and the longer pause when no child took KILL (another uid's child).
const SWEEP_PAUSE: Duration = Duration::from_millis(1);
const SWEEP_IDLE: Duration = Duration::from_millis(50);

/// The stop deadline as monotonic nanoseconds (0 = no stop yet). Only the TERM handler sets it, once: a second TERM does not extend it.
static DEADLINE_NS: AtomicU64 = AtomicU64::new(0);
static GRACE_NS: AtomicU64 = AtomicU64::new(0);
/// The write end of the self-pipe the handlers poke (-1 before it exists).
static WAKE_WRITE: AtomicI32 = AtomicI32::new(-1);

fn monotonic_ns() -> u64 {
    // SAFETY: clock_gettime fills the timespec we own; it is async-signal-safe.
    let mut now: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    (now.tv_sec as u64) * 1_000_000_000 + now.tv_nsec as u64
}

extern "C" fn on_term(_signal: libc::c_int) {
    let deadline = monotonic_ns() + GRACE_NS.load(Ordering::Relaxed);
    let _ = DEADLINE_NS.compare_exchange(0, deadline.max(1), Ordering::SeqCst, Ordering::SeqCst);
    poke();
}

extern "C" fn on_child(_signal: libc::c_int) {
    poke();
}

fn poke() {
    let fd = WAKE_WRITE.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: write is async-signal-safe; the pipe is non-blocking so a full pipe never blocks the handler.
        unsafe { libc::write(fd, c"".as_ptr().cast(), 1) };
    }
}

/// Unblocks TERM (after signal_wakeups installed its handler): an adopting caller blocked it before forking the job and exec'd with it blocked,
/// so a stop sent in the exec window is delivered now to the handler.
pub fn unblock_term() {
    // SAFETY: sigset operations on a local set, then one pthread_sigmask call on the calling (main) thread.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
    }
}

fn handled(signal: libc::c_int, handler: extern "C" fn(libc::c_int)) {
    // SAFETY: installs a plain handler (no SA_SIGINFO) for a signal; the action struct is ours.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        libc::sigaction(signal, &action, std::ptr::null_mut());
    }
}

/// Installs the TERM and SIGCHLD handlers that poke a self-pipe; answers the pipe's read end (the main thread's wait wakes on it).
/// SIGCHLD is handled (not ignored) — ignoring it would make children unreapable.
pub fn signal_wakeups(grace: f64) -> std::io::Result<RawFd> {
    GRACE_NS.store((grace.max(0.0) * 1e9) as u64, Ordering::Relaxed);
    let (read, write) = sys::pipe_cloexec()?;
    sys::set_nonblocking(read);
    sys::set_nonblocking(write);
    WAKE_WRITE.store(write, Ordering::SeqCst);
    handled(libc::SIGCHLD, on_child);
    handled(libc::SIGTERM, on_term);
    Ok(read)
}

fn deadline_left() -> Option<Duration> {
    match DEADLINE_NS.load(Ordering::SeqCst) {
        0 => None,
        deadline => Some(Duration::from_nanos(deadline.saturating_sub(monotonic_ns()))),
    }
}

fn drained(wake: RawFd) {
    let mut buffer = [0u8; 512];
    while sys::read(wake, &mut buffer) > 0 {}
}

/// Status of a finished child as Python's waitstatus_to_exitcode: the exit code, or minus the signal number.
fn exit_code(status: libc::c_int) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        -libc::WTERMSIG(status)
    } else {
        0
    }
}

/// What reaping without waiting found: the job's exit code if the job was among them, and whether no child is left (ECHILD).
struct Harvest {
    job_code: Option<i32>,
    childless: bool,
}

fn harvested(job: libc::pid_t) -> Harvest {
    let mut job_code = None;
    loop {
        let mut status: libc::c_int = 0;
        // SAFETY: waitpid writes the status we own.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Harvest { job_code, childless: true };
        }
        if pid == 0 {
            return Harvest { job_code, childless: false };
        }
        if pid == job {
            job_code = Some(exit_code(status));
        }
    }
}

/// Waits until the job ends or the stop deadline passes, reaping finished children meanwhile. Answers the job's exit code (None when the
/// deadline came first). A watcher that does not lead its group passes TERM on to the job once the stop began (a leader's group got it already).
pub fn awaited(job: libc::pid_t, wake: RawFd, leads_group: bool) -> Result<Option<i32>, String> {
    let mut forwarded = leads_group;
    loop {
        drained(wake);
        let harvest = harvested(job);
        if harvest.job_code.is_some() {
            return Ok(harvest.job_code);
        }
        if harvest.childless {
            return Err(format!("shim: job {job} を回収する前に子が居なくなった"));
        }
        let left = deadline_left();
        if left.is_some() && !forwarded {
            let _ = sys::kill(job, libc::SIGTERM);
            forwarded = true;
        }
        if left.is_some_and(|l| l.is_zero()) {
            return Ok(None);
        }
        match sys::poll_readable(&[wake], left) {
            // Each of these only wakes the loop, which reads the pipe, the children and the deadline again.
            PollOutcome::Ready(_) | PollOutcome::TimedOut | PollOutcome::Interrupted => {}
            // Without the wake pipe the loop still sees the job's end and the deadline, by looking again after a pause.
            PollOutcome::Failed(_) => std::thread::sleep(SWEEP_IDLE),
        }
    }
}

/// Makes this process the reaper of its descendants (before the job starts). Answers why it cannot (no /proc, or the call refused).
pub fn become_subreaper() -> Result<(), String> {
    if !std::path::Path::new("/proc/self/stat").exists() {
        return Err("/proc を読めない".into());
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: prctl with integer arguments only.
        if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
            return Err(format!("prctl(PR_SET_CHILD_SUBREAPER) が errno {} で断った", std::io::Error::last_os_error().raw_os_error().unwrap_or(0)));
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("libc の prctl を読めない: この OS に PR_SET_CHILD_SUBREAPER が無い".into())
    }
}

fn parent_of(pid: &str) -> Option<libc::pid_t> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.iter().rposition(|&b| b == b')')?;
    let rest = std::str::from_utf8(&stat[close + 1..]).ok()?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn children_of(parent: libc::pid_t) -> Vec<libc::pid_t> {
    let Ok(entries) = std::fs::read_dir("/proc") else { return Vec::new() };
    entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.bytes().all(|b| b.is_ascii_digit()))
        .filter(|name| parent_of(name) == Some(parent))
        .filter_map(|name| name.parse().ok())
        .collect()
}

fn released_line(pid: libc::pid_t) -> String {
    let uid = std::fs::metadata(format!("/proc/{pid}")).ok().map(|m| std::os::unix::fs::MetadataExt::uid(&m).to_string());
    let command = std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|raw| String::from_utf8_lossy(&raw).replace('\0', " ").trim().to_string())
        .unwrap_or_default();
    let command: String = command.chars().take(300).collect();
    format!("shim: KILL を断った子を手放した pid={pid} uid={} command={command}", uid.as_deref().unwrap_or("None"))
}

/// The clean-up while adopting: KILL every child found by PPid in /proc and reap, round after round, until no child is left (ECHILD). Scan →
/// KILL → reap in this order (a dead child holds its pid as a zombie until reaped — a reused pid is never killed). Once the job's code is known,
/// a round where every remaining child refused KILL ends the clean-up and names those children (waiting would never end them).
fn swept(job: libc::pid_t, job_code: Option<i32>) -> Result<i32, String> {
    let me = sys::getpid();
    let mut code = job_code;
    loop {
        let children = children_of(me);
        let delivered = children.iter().filter(|&&pid| sys::kill(pid, libc::SIGKILL).map_or_else(|e| e.raw_os_error() != Some(libc::EPERM), |_| true)).count();
        let harvest = harvested(job);
        code = harvest.job_code.or(code);
        if harvest.childless {
            break;
        }
        if code.is_some() && !children.is_empty() && delivered == 0 {
            for pid in &children {
                eprintln!("{}", released_line(*pid));
            }
            break;
        }
        std::thread::sleep(if delivered > 0 { SWEEP_PAUSE } else { SWEEP_IDLE });
    }
    code.ok_or_else(|| format!("shim: 片づけの後も job {job} の終了コードが無い"))
}

/// Without adoption, at the deadline: a group leader KILLs its group (the watcher too — the old behavior), otherwise only the job is killed and reaped.
fn group_killed(job: libc::pid_t, leads_group: bool) -> i32 {
    if leads_group {
        let _ = sys::killpg(sys::getpid(), libc::SIGKILL);
    } else {
        let _ = sys::kill(job, libc::SIGKILL);
    }
    let mut status: libc::c_int = 0;
    // SAFETY: waitpid writes the status we own.
    unsafe { libc::waitpid(job, &mut status, 0) };
    exit_code(status)
}

/// The one clean-up every path goes through. Answers the job's exit code.
pub fn settled(job: libc::pid_t, job_code: Option<i32>, adopting: bool, leads_group: bool) -> Result<i32, String> {
    if adopting {
        swept(job, job_code)
    } else {
        Ok(job_code.unwrap_or_else(|| group_killed(job, leads_group)))
    }
}

/// The exit code for _exit (0..255): a signal becomes 128 + its number.
pub fn exit_status(code: i32) -> i32 {
    if code >= 0 {
        code
    } else {
        128 - code
    }
}
