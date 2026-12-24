//! A signal that hits the thread reading the job's output, through the real binary. The kernel may give a process-directed SIGCHLD to any
//! thread, so an interrupted wait is ordinary; it must not end the reader while the job still writes (the job would block on the full pipe).
#![cfg(target_os = "linux")]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const WATCH: &str = env!("CARGO_BIN_EXE_doeff-watch");
/// More lines than any pipe holds, so a job whose output nobody reads cannot end.
const LINES: usize = 20_000;
const WAIT: Duration = Duration::from_secs(20);

/// Kills the watcher (and with it its job) when the test ends early.
struct Watched(Child);

impl Drop for Watched {
    fn drop(&mut self) {
        // SAFETY: the watcher leads its own process group (process_group(0) below), so this reaches it and its job only.
        unsafe { libc::killpg(self.0.id() as libc::pid_t, libc::SIGKILL) };
        let _ = self.0.wait();
    }
}

fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("doeff-watch-{name}-{}", std::process::id()))
}

/// Polls until `found` answers a value, or fails after WAIT naming what was awaited.
fn awaited<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + WAIT;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < until, "no {what} within {WAIT:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The thread of `pid` that reads the job's output.
fn reader_of(pid: u32) -> Option<libc::pid_t> {
    let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?;
    tasks.flatten().find_map(|task| {
        let name = std::fs::read_to_string(task.path().join("comm")).ok()?;
        (name.trim() == "line-stamp").then(|| task.file_name().to_str()?.parse().ok()).flatten()
    })
}

fn text(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap_or_default()).into_owned()
}

#[test]
fn a_child_signal_on_the_reading_thread_does_not_leave_the_job_unread() {
    use std::os::unix::process::CommandExt;
    let (log, go) = (scratch("signalled-log"), scratch("signalled-go"));
    let _ = std::fs::remove_file(&go);
    let file = File::create(&log).unwrap();
    let job = format!("echo first; while [ ! -e {} ]; do sleep 0.02; done; seq 1 {LINES}; echo last", go.display());
    let mut command = Command::new(WATCH);
    command.args(["5", "--stamp-lines", "--", "sh", "-c", &job]).stdin(Stdio::piped()).stdout(file.try_clone().unwrap()).stderr(file);
    let mut watched = Watched(command.process_group(0).spawn().unwrap());
    let _owner = watched.0.stdin.take();
    let pid = watched.0.id();
    awaited("first line", || text(&log).contains("first").then_some(()));
    let reader = reader_of(pid).expect("the reading thread");
    for _ in 0..20 {
        // SAFETY: tgkill sends the signal the watcher handles for its children to one of its threads.
        unsafe { libc::syscall(libc::SYS_tgkill, pid as libc::pid_t, reader, libc::SIGCHLD) };
        std::thread::sleep(Duration::from_millis(2));
    }
    File::create(&go).unwrap();
    let status = awaited("end of the job (its output is not read)", || watched.0.try_wait().unwrap());
    let seen = text(&log);
    let _ = (std::fs::remove_file(&log), std::fs::remove_file(&go));
    assert_eq!(status.code(), Some(0));
    let bodies: Vec<&str> = seen.lines().filter_map(|line| line.split_once(' ')).map(|(_, body)| body).collect();
    let numbers: Vec<usize> = bodies.iter().filter_map(|body| body.parse().ok()).collect();
    assert_eq!(numbers, (1..=LINES).collect::<Vec<_>>());
    assert!(bodies.contains(&"last"));
}
