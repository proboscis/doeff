//! One run answers for the `defk-calls gate` runs a land gate starts side by side, so the changed files are read and parsed once for all of them.
//!
//! The land gate of agora-controllers runs `defk-calls gate` twice over the same change: once without the private path dependencies and once with them. The two differ only in the dirs of the path
//! dependencies and in the counts file, yet each read and parsed every changed file and every module they import (56% of the linters' CPU of a 56-file land, L28234). The declared rows stay as they
//! are; the runs find each other instead, as `gopls -remote=auto` does: the first to take a socket name is the host, a later one is a guest that sends what it was asked and prints the host's answer.
//!
//! - Who may share: runs with the same parent process, user, linter build, tree, base and paths (`Scope`). The name is a hash of these, in Linux's abstract socket namespace: it goes away with the
//!   host, so nothing is left on disk and a dead host is never found.
//! - The host prints its own answer first and serves the guests that called meanwhile after that. It never waits for a guest.
//! - The run that reads the most should host, since what it read answers the others cheaply. A host that finds a guest reading more than itself before it starts to judge changes places with it
//!   (`Host::hand_over`).
//! - A guest never waits for an answer it will not get: the host watches its CPU while it judges and declines a guest the moment there is no room left for it (`Host::watch_while`). Declined only at the
//!   end, the two runs of a large change ran one after the other (L28503: 60 files, the land gate's wall ran past 5 seconds).
//! - A guest that gets no whole answer (the host was gone, died, or declined) judges for itself, exactly as a run alone does. Sharing changes what a gate costs, never what it answers.
//! - The host's CPU limit (`RLIMIT_CPU`, which the land gate sets on each linter) holds for the guests' work too, so a host that has used much of it declines, the sooner when the guest reads path
//!   dependencies the host left out (`CpuBudget`). A host that judged no file serves nobody.
//! - Off Linux there is no such namespace and every run is alone.

mod cpu_budget;
#[cfg_attr(target_os = "linux", path = "gate_share/abstract_socket.rs")]
#[cfg_attr(not(target_os = "linux"), path = "gate_share/no_socket.rs")]
mod socket;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::build_info::{BUILD_COMMIT, INPUT_KEY};
use crate::path_dep_flag::PathDependencyDirs;
use cpu_budget::{CpuBudget, GuestCost};
use socket::{Caller, Listener, SocketName};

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

/// What a guest sends: its question, and whether it holds the scope's second name and so can host instead.
#[derive(Debug, Serialize, Deserialize)]
struct Call {
    asked: Asked,
    can_host: bool,
}

/// What a host sends back.
#[derive(Debug, Serialize, Deserialize)]
enum Reply {
    /// The answer to the question.
    Said(Said),
    /// The guest reads more than the host: it is to judge for itself and answer the host, which calls it at the scope's second name.
    HostInstead,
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

    /// The socket names of the scope (None when the scope cannot be spelled): a hash, since a name has room for about 100 bytes.
    fn names(&self) -> Option<Names> {
        let spelled = serde_json::to_vec(self).ok()?;
        let first = format!("doeff-linter-gate-{}", Sha256::digest(spelled).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        Some(Names { second: SocketName::of(&format!("{first}-2"))?, first: SocketName::of(&first)? })
    }
}

/// The two names of a scope: the first run holds `first`; a guest holds `second` while it waits, so that it can take the host's place.
struct Names {
    first: SocketName,
    second: SocketName,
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

/// How often a host that judges looks at its guests.
const WATCH_EVERY: Duration = Duration::from_millis(10);

/// A run that waits for the host's answer.
struct Guest {
    caller: Caller,
    call: Call,
    cost: GuestCost,
}

/// The run whose reads the guests share.
pub(crate) struct Host {
    listener: Listener,
    /// What this run is told about the path dependencies: what it read, by which a guest's cost is told.
    named: PathDependencyDirs,
    guests: Vec<Guest>,
    /// The CPU time used and allowed so far.
    budget: fn() -> CpuBudget,
}

impl Host {
    /// The host that answers those who call `listener`, with no guest yet.
    fn new(listener: Listener, named: PathDependencyDirs) -> Self {
        Self { listener, named, guests: Vec::new(), budget: CpuBudget::of_this_process }
    }

    /// Takes in the guests that have called by now, up to `MAX_GUESTS`, and lets go of those there is no room for (closing a connection without an answer: that guest judges for itself).
    fn look_at_guests(&mut self) {
        while self.guests.len() < MAX_GUESTS {
            let Some(mut caller) = self.listener.next_caller() else { break };
            // A caller that cannot be understood is let go: it judges for itself, so there is nothing to report here.
            let Some(call) = caller.asked().and_then(|asked| serde_json::from_slice::<Call>(&asked).ok()) else { continue };
            let cost = if call.asked.named.reads_no_more_than(&self.named) { GuestCost::WithinHost } else { GuestCost::BeyondHost };
            self.guests.push(Guest { caller, call, cost });
        }
        let budget = (self.budget)();
        self.guests.retain(|guest| budget.has_room(guest.cost));
    }

    /// The answer to `asked` by a guest that took this host's place: one that has called by now, can host, and reads all this run reads and more (None when there is none, or it gave no answer; this run is
    /// the host still). To be called before the run judges, so that nothing is judged twice.
    pub(crate) fn hand_over(&mut self, scope: Option<Scope<'_>>, asked: &Asked) -> Option<Said> {
        self.look_at_guests();
        let wider = self.guests.iter().position(|guest| guest.call.can_host && matches!(guest.cost, GuestCost::BeyondHost) && self.named.reads_no_more_than(&guest.call.asked.named))?;
        let second = scope?.names()?.second;
        self.guests.remove(wider).caller.reply(&serde_json::to_vec(&Reply::HostInstead).ok()?)?;
        match call(&second, asked, false)? {
            Reply::Said(said) => Some(said),
            Reply::HostInstead => None,
        }
    }

    /// What `judge` returns, with the guests looked at every `WATCH_EVERY` meanwhile on another thread: each is let go as soon as there is no room for it.
    pub(crate) fn watch_while<T>(&mut self, judge: impl FnOnce() -> T) -> T {
        let over = AtomicBool::new(false);
        std::thread::scope(|threads| {
            let watcher = threads.spawn(|| {
                while !over.load(Ordering::Acquire) {
                    self.look_at_guests();
                    std::thread::park_timeout(WATCH_EVERY);
                }
            });
            // Ends the watch however `judge` ends: the scope waits for the watcher, also when `judge` panics.
            let _end = EndOfWatch { over: &over, watcher: watcher.thread().clone() };
            judge()
        })
    }

    /// Answers the guests that have called by now with `answer`, one after another, up to the end of the CPU limit's room.
    pub(crate) fn serve(mut self, answer: impl Fn(&Asked) -> Said) {
        self.look_at_guests();
        for guest in self.guests {
            if (self.budget)().has_room(guest.cost) {
                // A guest that is not answered judges for itself, so there is nothing to report here.
                let _ = serde_json::to_vec(&Reply::Said(answer(&guest.call.asked))).ok().and_then(|reply| guest.caller.reply(&reply));
            }
        }
    }
}

/// Ends the watch of a host's guests when dropped.
struct EndOfWatch<'a> {
    over: &'a AtomicBool,
    watcher: std::thread::Thread,
}

impl Drop for EndOfWatch<'_> {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
        self.watcher.unpark();
    }
}

/// The reply of the holder of `name` to `asked`, waited for (None when it gave none).
fn call(name: &SocketName, asked: &Asked, can_host: bool) -> Option<Reply> {
    let call = serde_json::to_vec(&Call { asked: asked.clone(), can_host }).ok()?;
    serde_json::from_slice(&name.call(&call)?).ok()
}

/// The part this run takes in `scope`: its host when no other run has the scope's first socket name, or when the host that has it gives its place to this run; else a guest answered by that host
/// (`Role::Alone` when anything goes wrong on the way).
pub(crate) fn join(scope: Option<Scope<'_>>, asked: &Asked) -> Role {
    let Some(names) = scope.and_then(|scope| scope.names()) else { return Role::Alone };
    if let Some(listener) = names.first.hold() {
        return Role::Host(Host::new(listener, asked.named.clone()));
    }
    let second = names.second.hold();
    match (call(&names.first, asked, second.is_some()), second) {
        (Some(Reply::Said(said)), _) => Role::Answered(said),
        (Some(Reply::HostInstead), Some(listener)) => Role::Host(Host::new(listener, asked.named.clone())),
        _ => Role::Alone,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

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
            host.serve(|asked| Said { code: 1, out: asked.counts.display().to_string(), err: String::new() });
            let Role::Answered(said) = guest.join().unwrap() else { panic!("the guest was not answered") };
            assert_eq!((said.code, said.out.as_str()), (1, "second"));
        });
        assert!(matches!(join(scope(dir.path(), &paths), &asked("third")), Role::Host(_)), "the name goes away with the host");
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

    /// What a run is told that leaves the package `dep` out, and what one is told that reads it.
    fn narrow_and_wide(dep: &Path) -> (PathDependencyDirs, PathDependencyDirs) {
        let declared = [("dep".to_string(), "../dep".to_string())];
        let narrow = PathDependencyDirs::parse(&declared, dep, &[], &["dep".to_string()]).unwrap();
        (narrow, PathDependencyDirs::parse(&declared, dep, &[format!("dep={}", dep.display())], &[]).unwrap())
    }

    fn told(named: &PathDependencyDirs, counts: &str) -> Asked {
        Asked { named: named.clone(), counts: PathBuf::from(counts) }
    }

    /// The run that leaves a dependency out came first, so the guest that reads it would cost more than the host's own run. They change places before either judges.
    #[test]
    fn a_host_gives_its_place_to_a_guest_that_reads_more_and_is_answered_by_it() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let (narrow, wide) = narrow_and_wide(dir.path());
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &told(&narrow, "narrow")) else { panic!("the first run is not the host") };
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| {
                let Role::Host(mut host) = join(scope(dir.path(), &paths), &told(&wide, "wide")) else { panic!("the wider run did not take the host's place") };
                host.watch_while(|| std::thread::sleep(Duration::from_millis(100)));
                host.serve(|asked| Said { code: 1, out: asked.counts.display().to_string(), err: String::new() });
            });
            std::thread::sleep(Duration::from_millis(200));
            let said = host.hand_over(scope(dir.path(), &paths), &told(&narrow, "narrow"));
            assert_eq!(said.map(|said| said.out).as_deref(), Some("narrow"));
            guest.join().unwrap();
        });
    }

    /// A guest that reads no more than the host has nothing to take over: the host stays and answers it.
    #[test]
    fn a_host_keeps_its_place_before_a_guest_that_reads_less() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let (narrow, wide) = narrow_and_wide(dir.path());
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &told(&wide, "wide")) else { panic!("the first run is not the host") };
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| join(scope(dir.path(), &paths), &told(&narrow, "narrow")));
            std::thread::sleep(Duration::from_millis(200));
            assert!(host.hand_over(scope(dir.path(), &paths), &told(&wide, "wide")).is_none());
            host.serve(|asked| Said { code: 0, out: asked.counts.display().to_string(), err: String::new() });
            assert!(matches!(guest.join().unwrap(), Role::Answered(said) if said.out == "narrow"));
        });
    }

    /// The guest goes on alone while the host still judges; declined only after the host's judgment, it would start when the host is done (L28503).
    #[test]
    fn a_guest_there_is_no_room_for_is_let_go_while_the_host_still_judges() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        host.budget = || CpuBudget::spent(4.0, 5.0);
        std::thread::scope(|threads| {
            let (let_go, gone) = std::sync::mpsc::channel();
            let (dir, paths) = (&dir, &paths);
            threads.spawn(move || let_go.send(matches!(join(scope(dir.path(), paths), &asked("second")), Role::Alone)).unwrap());
            // The judgment lasts until the guest is on its own (a host that looks only at the end never lets it go).
            assert_eq!(host.watch_while(|| gone.recv_timeout(Duration::from_secs(10))), Ok(true));
        });
    }
}
