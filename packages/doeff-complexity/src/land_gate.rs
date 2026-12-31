//! What a gate tells the land gate that runs it, besides its exit code.

/// A changed file whose contents after the change were read but are not Hy or Rust the readers can parse: no retry can judge it, only a new commit can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unparsed {
    /// The path from the root of the repo.
    pub path: String,
    /// What the reader could not parse.
    pub reason: String,
}

impl Unparsed {
    /// The line the land gate reads. Exit 2 alone also means a failure a retry can get past (git, a file it could not read), so the land gate would wait and try again.
    /// Never said for the contents at the base: the change cannot fix those.
    pub fn line(&self) -> String {
        format!("charter-gate-unparsed: {}", self.path)
    }
}
