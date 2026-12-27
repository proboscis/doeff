//! Where a process waits, for the log line about one that does not go down or does not start to answer.

use std::fs::read_to_string;
use std::io;
use std::path::Path;

/// How many threads are named. The kernel lists them from the main thread on, so the ones left out are the later ones.
const THREADS_NAMED: usize = 64;

/// The state, the pending signals and the kernel function each of the first threads sleeps in of process `pid`, as one line of text.
///
/// A process in state D takes no signal, not even SIGKILL, until the wait its `wchan` names is over. What cannot be read says why in its place.
#[cfg_attr(feature = "python", pyo3::pyfunction)]
pub fn process_waits(pid: i32) -> String {
    let base = Path::new("/proc").join(pid.to_string());
    let status = read_to_string(base.join("status"));
    let field = |name| said(status.as_deref().map(|status| field_of(status, name)));
    format!(
        "state={} pending=[SigPnd={} ShdPnd={}] wchan=[{}]",
        field("State:"),
        field("SigPnd:"),
        field("ShdPnd:"),
        thread_waits(&base.join("task")).unwrap_or_else(|error| unreadable(&error)),
    )
}

/// The value of the field `name` in `status` (the text of /proc/<pid>/status), `absent` when it has none.
fn field_of(status: &str, name: &str) -> String {
    status.lines().find_map(|line| line.strip_prefix(name)).map_or("absent", str::trim).to_owned()
}

/// `tid:wchan` of the first [`THREADS_NAMED`] threads in the directory `task` (the main thread is the first), or the error of listing them.
fn thread_waits(task: &Path) -> io::Result<String> {
    let mut threads = task.read_dir()?;
    let mut waits = Vec::new();
    for thread in threads.by_ref().take(THREADS_NAMED) {
        let thread = thread?;
        waits.push(format!("{}:{}", thread.file_name().to_string_lossy(), said(read_to_string(thread.path().join("wchan")).as_deref())));
    }
    if threads.next().is_some() {
        waits.push("and more".to_owned());
    }
    Ok(waits.join(", "))
}

/// The text that was read, or why it could not be.
fn said(read: Result<impl AsRef<str>, &io::Error>) -> String {
    read.map_or_else(unreadable, |text| text.as_ref().trim().to_owned())
}

/// The place of what could not be read because of `error`.
fn unreadable(error: &io::Error) -> String {
    format!("unreadable ({:?})", error.kind())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::zombie_processes)] // it is waited for at the end
    fn it_names_the_state_and_the_thread_of_a_sleeping_process() {
        // Not this process: its other threads end between the listing and the reading.
        let mut child = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let waits = process_waits(child.id() as i32);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(waits.starts_with("state=") && !waits.contains("absent") && !waits.contains("unreadable"), "{waits}");
        assert!(waits.contains(&format!("wchan=[{}:", child.id())), "{waits}");
    }

    #[test]
    fn only_the_first_threads_are_named() {
        let task = std::env::temp_dir().join(format!("doeff-job-task-{}", std::process::id()));
        for (threads, more) in [(THREADS_NAMED, false), (THREADS_NAMED + 1, true)] {
            for tid in 0..threads {
                std::fs::create_dir_all(task.join(tid.to_string())).unwrap();
                std::fs::write(task.join(tid.to_string()).join("wchan"), "futex_wait").unwrap();
            }
            let waits = thread_waits(&task).unwrap();
            assert_eq!(waits.matches(":futex_wait").count(), THREADS_NAMED);
            assert_eq!(waits.ends_with(", and more"), more, "{waits}");
        }
        std::fs::remove_dir_all(&task).unwrap();
    }

    #[test]
    fn a_process_that_is_gone_says_that_it_cannot_be_read() {
        let gone = "unreadable (NotFound)";
        assert_eq!(process_waits(-1), format!("state={gone} pending=[SigPnd={gone} ShdPnd={gone}] wchan=[{gone}]"));
    }

    #[test]
    fn a_field_the_kernel_does_not_write_is_absent() {
        assert_eq!(field_of("Name:\tcat\nState:\tD (disk sleep)\n", "State:"), "D (disk sleep)");
        assert_eq!(field_of("Name:\tcat\n", "State:"), "absent");
    }
}
