//! What two runs that share say to each other over a socket name.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::socket::SocketName;
use super::Unanswered;
use crate::path_dep_flag::PathDependencyDirs;

/// What a run says when it ends: the exit code with the text of stdout and of stderr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Said {
    pub(crate) code: u8,
    pub(crate) out: String,
    pub(crate) err: String,
}

/// What a guest asks: the two things that may differ between the runs of one scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Asked {
    pub(crate) named: PathDependencyDirs,
    pub(crate) counts: PathBuf,
}

/// What a guest sends to the holder of a name.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Call {
    pub(super) asked: Asked,
    /// The name the guest holds, at which it is called when it takes the host's place (None when it cannot).
    pub(super) hosts_at: Option<String>,
}

/// What a host sends back.
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Reply {
    /// The answer to the question.
    Said(Said),
    /// The guest reads more than the host. It is to judge for itself, then to answer the host, which calls it at the name it gave.
    HostInstead,
}

impl Reply {
    /// The answer the reply holds (None when it holds none).
    pub(super) fn said(self) -> Option<Said> {
        match self {
            Reply::Said(said) => Some(said),
            Reply::HostInstead => None,
        }
    }
}

/// The reply the holder of `name` sends to `call` (`Unanswered::Failed` also when the call cannot be spelled or the reply cannot be read).
pub(super) fn reply_of(name: &SocketName, call: &Call) -> Result<Reply, Unanswered> {
    let answer = name.call(&serde_json::to_vec(call).map_err(|_| Unanswered::Failed)?)?;
    serde_json::from_slice(&answer).map_err(|_| Unanswered::Failed)
}
