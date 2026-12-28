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
//! - The host keeps guests whose dependency sets nest with its own, and declines unrelated sets or releases all waiting guests when CPU room runs out
//!   (`Host::watch_while`). Declined only at the end, the two runs of a large change ran one after the other (60 files: the land gate's wall ran past 5 seconds).
//! - A guest that gets no whole answer (the host was gone, died, or declined) judges for itself, exactly as a run alone does. Sharing changes what a gate costs, never what it answers.
//! - The host's CPU limit (`RLIMIT_CPU`, which the land gate sets on each linter) holds for the guests' work too, so a host that has used much of it declines (`CpuBudget`). A host that judged no file serves nobody.
//! - Off Linux there is no such namespace and every run is alone.

mod cpu_budget;
mod guests;
mod scope;
#[cfg_attr(target_os = "linux", path = "gate_share/abstract_socket.rs")]
#[cfg_attr(not(target_os = "linux"), path = "gate_share/no_socket.rs")]
mod socket;
mod wire;

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

pub(crate) use cpu_budget::{CpuBudget, GUEST_THREADS};
use guests::Guests;
pub(crate) use scope::Scope;
use socket::SocketName;
use wire::{reply_of, Call, Reply};
pub(crate) use wire::{Asked, Said};

/// How this run goes on.
pub(crate) enum Role {
    /// Judge for itself, with nobody to serve.
    Alone,
    /// Judge for itself, then serve the guests.
    Host(Host),
    /// A host answered: print it.
    Answered(Said),
}

/// Why a call has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unanswered {
    /// Nobody listens at the name any more: it is free, or free as soon as the last copy of the listener's descriptor is closed.
    Released,
    /// The holder is another user, the connection failed, or the answer is too long or cannot be read.
    Failed,
}

/// How often a host that judges looks at its guests.
const WATCH_EVERY: Duration = Duration::from_millis(10);

/// How long a run waits for a name its holder let go: a child process being started holds a copy of the listener's descriptor from its fork to its exec, which takes milliseconds.
const FREE_WAIT: Duration = Duration::from_millis(500);
const FREE_POLL: Duration = Duration::from_millis(1);

/// The run whose reads the guests share.
pub(crate) struct Host {
    guests: Guests,
}

impl Host {
    /// The answer to `asked` by a guest that took this host's place (None when no guest did or it gave no answer, so that this run is the host still).
    ///
    /// To be called before the run judges, so that nothing is judged twice.
    pub(crate) fn hand_over(&mut self, asked: &Asked) -> Option<Said> {
        let host = self.guests.give_place()?;
        reply_of(&host, &Call { asked: asked.clone(), hosts_at: None }).ok()?.said()
    }

    /// What `judge` returns, with the guests looked at every `WATCH_EVERY` meanwhile so that each is let go as soon as it is known to get no answer (up to when there is none to look at any more).
    pub(crate) fn watch_while<T>(&mut self, judge: impl FnOnce() -> T) -> T {
        let guests = &mut self.guests;
        std::thread::scope(|threads| {
            // Dropped however `judge` ends, also when it panics: the watcher ends by it, for which the scope waits.
            let (_judging, over) = channel::<()>();
            threads.spawn(move || {
                while over.recv_timeout(WATCH_EVERY) == Err(RecvTimeoutError::Timeout) && guests.look() {}
            });
            judge()
        })
    }

    /// Answers the guests that have called by now with `answer`, one after another, up to the end of the CPU limit's room.
    pub(crate) fn serve(mut self, answer: impl Fn(&Asked) -> Option<Said>) {
        self.guests.look();
        self.guests.answer_all(answer);
    }
}

/// The part this run takes in `scope` (`Role::Alone` when anything goes wrong on the way).
///
/// It is the host when no other run holds the scope's first name or when the host that holds it gives its place to this run, else a guest answered by that host.
pub(crate) fn join(scope: Option<Scope<'_>>, asked: &Asked) -> Role {
    let Some(names) = scope.and_then(|scope| scope.names()) else { return Role::Alone };
    let Some(first) = SocketName::of(&names.first) else { return Role::Alone };
    let host_at = |listener| Role::Host(Host { guests: Guests::of(listener, asked.named.clone()) });
    let end = Instant::now() + FREE_WAIT;
    loop {
        if let Some(listener) = first.hold() {
            return host_at(listener);
        }
        let second = SocketName::of(&names.second).and_then(|second| second.hold());
        match (reply_of(&first, &Call { asked: asked.clone(), hosts_at: second.is_some().then(|| names.second.clone()) }), second) {
            (Ok(Reply::Said(said)), _) => return Role::Answered(said),
            (Ok(Reply::HostInstead), Some(listener)) => return host_at(listener),
            (Err(Unanswered::Released), _) if Instant::now() < end => std::thread::sleep(FREE_POLL),
            _ => return Role::Alone,
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::path_dep_flag::PathDependencyDirs;
    use std::path::{Path, PathBuf};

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
        // A child that another test is just starting holds a copy of the host's socket until it execs, so the name may outlive the host by that moment.
        let freed = (0..100).any(|_| {
            let free = matches!(join(scope(dir.path(), &paths), &asked("third")), Role::Host(_));
            if !free {
                std::thread::sleep(Duration::from_millis(20));
            }
            free
        });
        assert!(freed, "the name goes away with the host");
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
                host.serve(|asked| Some(Said { code: 1, out: asked.counts.display().to_string(), err: String::new() }));
            });
            std::thread::sleep(Duration::from_millis(200));
            let said = host.hand_over(&told(&narrow, "narrow"));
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
            assert!(host.hand_over(&told(&wide, "wide")).is_none());
            host.serve(|asked| Some(Said { code: 0, out: asked.counts.display().to_string(), err: String::new() }));
            assert!(matches!(guest.join().unwrap(), Role::Answered(said) if said.out == "narrow"));
        });
    }

    /// A wider guest arriving after handover still shares the common reads when the budget permits.
    #[test]
    fn a_late_wider_guest_shares_the_hosts_reads() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let (narrow, wide) = narrow_and_wide(dir.path());
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &told(&narrow, "narrow")) else { panic!("the first run is not the host") };
        assert!(host.hand_over(&told(&narrow, "narrow")).is_none(), "no guest has called yet");
        std::thread::scope(|threads| {
            let guest = threads.spawn(|| join(scope(dir.path(), &paths), &told(&wide, "wide")));
            host.watch_while(|| std::thread::sleep(Duration::from_millis(200)));
            host.serve(|asked| Some(Said { code: 0, out: asked.counts.display().to_string(), err: String::new() }));
            assert!(matches!(guest.join().unwrap(), Role::Answered(said) if said.out == "wide"));
        });
    }

    /// The guest goes on alone while the host still judges; declined only after the host's judgment, it would start when the host is done.
    #[test]
    fn a_guest_there_is_no_room_for_is_let_go_while_the_host_still_judges() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        host.guests.budget = || cpu_budget::CpuBudget::spent(4.0, 5.0);
        std::thread::scope(|threads| {
            let (let_go, gone) = std::sync::mpsc::channel();
            let (dir, paths) = (&dir, &paths);
            threads.spawn(move || let_go.send(matches!(join(scope(dir.path(), paths), &asked("second")), Role::Alone)).unwrap());
            // The guest calls before the host first looks: with no room the host lets the name go at once, and a run that comes after that is a host itself.
            std::thread::sleep(Duration::from_millis(200));
            // The judgment lasts until the guest is on its own (a host that looks only at the end never lets it go).
            assert_eq!(host.watch_while(|| gone.recv_timeout(Duration::from_secs(10))), Ok(true));
        });
    }

    /// Reading a caller costs the host, so it takes in a fixed number of them over its whole run, also when it lets each go at once. After that the name is free.
    #[test]
    fn a_host_takes_in_a_fixed_number_of_callers_however_many_it_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let (_, wide) = narrow_and_wide(dir.path());
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &told(&wide, "wide")) else { panic!("the first run is not the host") };
        let other = tempfile::tempdir().unwrap();
        let (_, different) = narrow_and_wide(other.path());
        let let_go = host.watch_while(|| (0..20).take_while(|_| matches!(join(scope(dir.path(), &paths), &told(&different, "other")), Role::Alone)).count());
        assert_eq!(let_go, 8);
    }

    /// A child process that is being started holds a copy of the listener until its exec: the next run waits for the name instead of calling a host that has left.
    #[test]
    fn a_name_let_go_is_taken_by_the_next_run_though_a_copy_of_its_descriptor_was_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let first = scope(dir.path(), &paths).and_then(|s| s.names()).and_then(|names| SocketName::of(&names.first)).unwrap();
        let held = first.hold().unwrap();
        let inherited = held.copy();
        drop(held);
        std::thread::scope(|threads| {
            threads.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(inherited);
            });
            assert!(matches!(join(scope(dir.path(), &paths), &asked("next")), Role::Host(_)));
        });
    }

    /// The last guest the host has a place for is answered like the first, though no more are taken in after it.
    #[test]
    fn guests_that_took_the_last_places_are_still_answered() {
        let dir = tempfile::tempdir().unwrap();
        let paths = vec!["a.hy".to_string()];
        let Role::Host(mut host) = join(scope(dir.path(), &paths), &asked("first")) else { panic!("the first run is not the host") };
        std::thread::scope(|threads| {
            let guests: Vec<_> = (0..8).map(|_| threads.spawn(|| join(scope(dir.path(), &paths), &asked("guest")))).collect();
            host.watch_while(|| std::thread::sleep(Duration::from_millis(300)));
            host.serve(|asked| Some(Said { code: 0, out: asked.counts.display().to_string(), err: String::new() }));
            assert!(guests.into_iter().all(|guest| matches!(guest.join().unwrap(), Role::Answered(said) if said.out == "guest")));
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
