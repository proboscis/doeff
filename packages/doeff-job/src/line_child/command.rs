//! The command a child runs.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// The program of a child with its arguments, working directory and whole environment (nothing is inherited).
pub struct ChildCommand {
    pub argv: Vec<OsString>,
    pub cwd: OsString,
    pub env: BTreeMap<OsString, OsString>,
}

impl ChildCommand {
    /// The child running this command with all three of its streams piped, or the error of the operating system with the path it is about.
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
            .map_err(|error| self.naming_its_path(&error, program))
    }

    /// `error` with the path it is about added: the working directory when there is none at that path, the program otherwise.
    fn naming_its_path(&self, error: &io::Error, program: &OsStr) -> io::Error {
        let cwd = Path::new(&self.cwd);
        let path = if cwd.is_dir() { Path::new(program) } else { cwd };
        io::Error::new(error.kind(), format!("{error}: {}", path.display()))
    }
}
