//! One run answers for the `defk-calls gate` runs a land gate starts side by side, so the changed files are read and parsed once for all of them.
//!
//! The land gate of agora-controllers runs `defk-calls gate` twice over the same change: once without the private path dependencies and once with them. The two differ only in the dirs of the path
//! dependencies and in the counts file, yet each read and parsed every changed file and every module they import (56% of the linters' CPU of a 56-file land, L28234). The declared rows stay as they
//! are; the runs find each other instead, as `gopls -remote=auto` does: the first to take a socket name is the host, a later one is a guest that sends what it was asked and prints the host's answer.
//!
//! - Who may share: runs with the same parent process, user, linter build, tree, base and paths (`Scope`). The name is a hash of these, in Linux's abstract socket namespace: it goes away with the
//!   host, so nothing is left on disk and a dead host is never found.
//! - The host prints its own answer first and serves the guests that called meanwhile after that. It never waits for a guest.
//! - A guest that gets no whole answer (the host was gone, died, or declined) judges for itself, exactly as a run alone does. Sharing changes what a gate costs, never what it answers.
//! - The host's CPU limit (`RLIMIT_CPU`, which the land gate sets on each linter) holds for the guests' work too. What a guest will cost is not known before it is judged, so a host with room for the
//!   usual cost starts, and stops on the way (declining the guest) when the limit comes near (`CpuBudget`). A host that judged no file serves nobody.
//! - Off Linux there is no such namespace and every run is alone.

mod cpu_budget;
#[cfg_attr(target_os = "linux", path = "gate_share/abstract_socket.rs")]
#[cfg_attr(not(target_os = "linux"), path = "gate_share/no_socket.rs")]
mod socket;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::build_info::{BUILD_COMMIT, INPUT_KEY};
use crate::path_dep_flag::PathDependencyDirs;
pub(crate) use cpu_budget::{CpuBudget, GUEST_THREADS};
use socket::{Listener, SocketName};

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

    /// The socket name of the scope (None when the scope cannot be spelled): a hash, since the name has room for about 100 bytes.
    fn name(&self) -> Option<String> {
        let spelled = serde_json::to_vec(self).ok()?;
        Some(format!("doeff-linter-gate-{}", Sha256::digest(spelled).iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
    }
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

/// How this run goes on.
pub(crate) enum Role {
    /// Judge for itself, with nobody to serve.
    Alone,
    /// Judge for itself, then serve the guests.
    Host(Host),
    /// A host answered: print it.
    Answered(Said),
}

/// How many guests one host answers at most (the land gate starts two runs side by side).
const MAX_GUESTS: usize = 8;

/// The run whose reads the guests share.
pub(crate) struct Host(Listener);

impl Host {
    /// Answers the guests that have called by now, one after another, up to `MAX_GUESTS` or the end of the CPU limit's room (a guest is declined, its connection closed without an answer, when `answer`
    /// makes none or it cannot be understood).
    pub(crate) fn serve(self, answer: impl Fn(&Asked) -> Option<Said>) {
        for caller in self.0.waiting_callers().take(MAX_GUESTS) {
            if !CpuBudget::of_this_process().may_take_a_guest() {
                break;
            }
            // A guest that is not answered judges for itself, so there is nothing to report here.
            let _ = caller.answer(|asked| {
                let asked: Asked = serde_json::from_slice(asked).ok()?;
                serde_json::to_vec(&answer(&asked)?).ok()
            });
        }
    }
}

/// The part this run takes in `scope`: its host when no other run has the scope's socket name, else a guest answered by the host that has it (`Role::Alone` when anything goes wrong on the way).
pub(crate) fn join(scope: Option<Scope<'_>>, asked: &Asked) -> Role {
    let Some(name) = scope.and_then(|scope| scope.name()).and_then(|name| SocketName::of(&name)) else { return Role::Alone };
    if let Some(listener) = name.hold() {
        return Role::Host(Host(listener));
    }
    let said = serde_json::to_vec(asked).ok().and_then(|asked| name.call(&asked)).and_then(|answer| serde_json::from_slice(&answer).ok());
    said.map_or(Role::Alone, Role::Answered)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::time::Duration;

    fn asked(name: &str) -> Asked {
        Asked { named: PathDependencyDirs::default(), counts: PathBuf::from(name) }
    }

    fn scope<'a>(root: &Path, paths: &'a [String]) -> Option<Scope<'a>> {
        Scope::of_this_run(root, "base", paths)
    }

    #[test]
    fn the_first_run_hosts_and_a_later_one_of_the_same_scope_gets_the_answer_to_what_it_asked() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let Role::Host(host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| join(scope(dir.path(), &paths), &asked("second")));
            // The host is still judging: the guest calls meanwhile.
            std::thread::sleep(Duration::from_millis(200));
            host.serve(|asked| Some(Said { code: 1, out: asked.counts.display().to_string(), err: String::new() }));
            let Role::Answered(said) = guest.join().unwrap() else { panic!("the guest was not answered") };
            assert_eq!((said.code, said.out.as_str()), (1, "second"));
        });
        // A child process another test thread is starting holds a SOCK_CLOEXEC copy of the listener
        // descriptor between its fork and its exec, keeping the abstract socket name alive until exec.
        let third_name = scope(dir.path(), &paths).and_then(|s| s.name()).and_then(|n| SocketName::of(&n)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let _third = loop {
            if let Some(listener) = third_name.hold() {
                break listener;
            }
            assert!(std::time::Instant::now() < deadline, "the name goes away with the host");
            std::thread::sleep(Duration::from_millis(10));
        };
    }

    #[test]
    fn a_run_of_other_paths_does_not_meet_the_host_and_a_guest_of_a_host_that_goes_away_is_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (paths, others) = (vec!["a.hy".to_string()], vec!["b.hy".to_string()]);
        let Role::Host(host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        assert!(matches!(join(scope(dir.path(), &others), &asked("other")), Role::Host(_)));
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| join(scope(dir.path(), &paths), &asked("second")));
            std::thread::sleep(Duration::from_millis(200));
            drop(host);
            assert!(matches!(guest.join().unwrap(), Role::Alone));
        });
    }

    #[test]
    fn a_guest_whose_judgment_the_host_stops_on_the_way_is_alone() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let Role::Host(host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| join(scope(dir.path(), &paths), &asked("second")));
            std::thread::sleep(Duration::from_millis(200));
            host.serve(|_| None);
            assert!(matches!(guest.join().unwrap(), Role::Alone));
        });
    }
}
