//! The command a child runs.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::process::{Child, Command, Stdio};

/// The program of a child with its arguments, working directory and whole environment (nothing is inherited).
pub struct ChildCommand {
    pub argv: Vec<OsString>,
    pub cwd: OsString,
    pub env: BTreeMap<OsString, OsString>,
}

impl ChildCommand {
    /// The child running this command with all three of its streams piped, or the error of the operating system.
    pub(super) fn spawn(&self) -> io::Result<Child> {
        let (program, arguments) =
            self.argv.split_first().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "argv is empty"))?;
        Command::new(program)
            .args(arguments)
            .current_dir(&self.cwd)
            .env_clear()
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}
