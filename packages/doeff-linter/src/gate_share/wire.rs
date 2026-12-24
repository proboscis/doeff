//! What two runs that share say to each other over a socket name.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::socket::SocketName;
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
    /// Whether the guest holds the scope's second name, at which it can be called when it takes the host's place.
    pub(super) can_host: bool,
}

/// What a host sends back.
#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Reply {
    /// The answer to the question.
    Said(Said),
    /// The guest reads more than the host. It is to judge for itself, then to answer the host, which calls it at the scope's second name.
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

/// The reply the holder of `name` sends to `call` (None when it sends none).
pub(super) fn reply_of(name: &SocketName, call: &Call) -> Option<Reply> {
    let answer = name.call(&serde_json::to_vec(call).ok()?)?;
    serde_json::from_slice(&answer).ok()
}
