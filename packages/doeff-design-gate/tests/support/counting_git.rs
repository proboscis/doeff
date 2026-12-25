//! A `git` that counts what a run asks of it.

use std::path::Path;
use std::process::Command;

#[path = "../../../doeff-linter/tests/support/place_program.rs"]
mod place_program;

/// A `git` first on PATH that logs each process it starts (its first argument) to `<dir>/started` and what `cat-file --batch` is asked to `<dir>/asked`.
pub fn counting_git(dir: &Path) -> std::path::PathBuf {
    let real = Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$1\" >> '{log}/started'\nif [ \"$1\" = cat-file ]; then tee -a '{log}/asked' | '{real}' \"$@\"; else exec '{real}' \"$@\"; fi\n",
        log = dir.display(),
        real = real
    );
    place_program::place_program(&bin.join("git"), &script);
    bin
}
