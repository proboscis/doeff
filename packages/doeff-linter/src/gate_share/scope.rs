//! Which runs may share: those with the same `Scope`, which meet at its two socket names.

use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::socket::SocketName;
use crate::build_info::{BUILD_COMMIT, INPUT_KEY};

/// The process a run is, as far as runs that may share are alike.
#[derive(Debug, Serialize)]
struct Runner {
    parent: u32,
    user: u32,
    linter: String,
}

impl Runner {
    /// This process (None when it cannot tell its build).
    fn this_process() -> Option<Self> {
        // SAFETY: getuid takes nothing and cannot fail.
        let user = unsafe { libc::getuid() };
        Some(Self { parent: std::os::unix::process::parent_id(), user, linter: this_build()? })
    }
}

/// What a run is asked to judge, as far as runs that may share are alike.
#[derive(Debug, Serialize)]
struct Subject<'a> {
    root: PathBuf,
    base: &'a str,
    paths: &'a [String],
}

/// What the runs that may share have in common.
#[derive(Debug, Serialize)]
pub(crate) struct Scope<'a> {
    runner: Runner,
    subject: Subject<'a>,
}

impl<'a> Scope<'a> {
    /// The scope of this process judging `paths` of the tree `root` against `base` (None when the process cannot tell its build or tree, so it does not share).
    pub(crate) fn of_this_run(root: &Path, base: &'a str, paths: &'a [String]) -> Option<Self> {
        Some(Self { runner: Runner::this_process()?, subject: Subject { root: root.canonicalize().ok()?, base, paths } })
    }

    /// The socket names of the scope, made of its hash since a name has room for about 100 bytes (None when the scope cannot be spelled).
    pub(super) fn names(&self) -> Option<Names> {
        let spelled = serde_json::to_vec(self).ok()?;
        let first = format!("doeff-linter-gate-{}", Sha256::digest(spelled).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        Some(Names { second: SocketName::of(&format!("{first}-2"))?, first: SocketName::of(&first)? })
    }
}

/// The two socket names of a scope.
pub(super) struct Names {
    /// Held by the run that came first.
    pub(super) first: SocketName,
    /// Held by a guest while it waits, so that it can be called when it takes the host's place.
    pub(super) second: SocketName,
}

/// What tells this build of the linter from another (None when the process cannot find its own file). The land gate gives each row its own copy of one binary, so a clean build is told by its commit; a build of a dirty tree only by its file.
fn this_build() -> Option<String> {
    if !BUILD_COMMIT.is_empty() && BUILD_COMMIT != "unknown" && !BUILD_COMMIT.contains("+dirty") {
        return Some(format!("{BUILD_COMMIT}/{INPUT_KEY}"));
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let stamp = crate::project::file_stamp::stamp_of(&exe)?;
    Some(format!("{}/{stamp:?}", exe.display()))
}
