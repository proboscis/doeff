//! A program a test places can be started at once, whatever the other threads of the test process start meanwhile.
//! A child another thread starts holds every file this process has open until its exec, so a program this process itself wrote could still be open for writing
//! when it is started ("Text file busy"). This is a file of its own, so the load does not slow the tests that measure time.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "support/counting_git.rs"]
mod counting_git;

const PLACED: usize = 300;
const THREADS: usize = 8;

#[test]
fn a_placed_program_starts_while_other_threads_start_children() {
    let done = AtomicBool::new(false);
    let dir = tempfile::TempDir::new().unwrap();
    let refused: Vec<String> = std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    Command::new("true").status().unwrap();
                }
            });
        }
        let refused = (0..PLACED)
            .filter_map(|i| {
                let bin = counting_git::counting_git(&dir.path().join(i.to_string()));
                Command::new(bin.join("git")).arg("--version").output().err().map(|error| error.to_string())
            })
            .collect();
        done.store(true, Ordering::Relaxed);
        refused
    });
    assert!(refused.is_empty(), "{} of {PLACED} starts were refused: {}", refused.len(), refused[0]);
}
