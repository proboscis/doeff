//! Asks one `git cat-file` about many objects.

use std::io::Write;
use std::path::Path;
use std::process::{ChildStdout, Command, Stdio};

/// Returns what `read` makes of the output of `git cat-file <options>` fired from `root` and given `asked` (one object a line), the failure of `read`, or git's failure as Err.
///
/// The questions are written beside the reading, so neither pipe fills while the other waits.
pub(super) fn ask_objects<T>(root: &Path, options: &[&str], asked: String, read: impl FnOnce(ChildStdout) -> Result<T, String>) -> Result<T, String> {
    let mut child = Command::new("git")
        .arg("cat-file")
        .args(options)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start git cat-file: {}", e))?;
    let mut input = child.stdin.take().ok_or("cannot write to git cat-file")?;
    let output = child.stdout.take().ok_or("cannot read the output of git cat-file")?;
    let writer = std::thread::spawn(move || input.write_all(asked.as_bytes()));
    // `read` drops the output even when it fails, so git and the writer end instead of waiting for a reader.
    let answer = read(output);
    let status = child.wait().map_err(|e| format!("cannot wait for git cat-file: {}", e))?;
    let asked_all = writer.join().is_ok_and(|result| result.is_ok());
    let answer = answer?;
    if status.success() && asked_all {
        Ok(answer)
    } else {
        Err(format!("git cat-file failed ({})", status))
    }
}
