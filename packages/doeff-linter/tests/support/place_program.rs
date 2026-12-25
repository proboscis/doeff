//! Places a program a test is about to start.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Writes `contents` (a script or a copy of a binary) to `path` as an executable file that can be started at once.
///
/// A child process writes it and is waited for: a file this process held open for writing would be inherited by any child another thread starts meanwhile, and
/// starting it before that child's exec is refused ("Text file busy").
pub fn place_program(path: &Path, contents: impl AsRef<[u8]>) {
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "place-program"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writer.stdin.take().unwrap().write_all(contents.as_ref()).unwrap();
    assert!(writer.wait().unwrap().success(), "cannot place {}", path.display());
}
