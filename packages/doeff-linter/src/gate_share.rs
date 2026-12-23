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
//! - The host's CPU limit (`RLIMIT_CPU`, which the land gate sets on each linter) holds for the guests' work too, so a host that has used much of it declines (`Budget`).
//! - Off Linux there is no such namespace and every run is alone.

#[cfg(target_os = "linux")]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::path_dep_flag::PathDependencyDirs;

/// What a run says when it ends: the exit code with the text of stdout and of stderr.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub code: u8,
    pub out: String,
    pub err: String,
}

/// What a guest asks: the two things that may differ between the runs of one scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asked {
    pub named: PathDependencyDirs,
    pub counts: PathBuf,
}

/// What the runs that may share have in common.
#[derive(Debug, Serialize)]
pub struct Scope<'a> {
    parent: u32,
    user: u32,
    linter: String,
    root: PathBuf,
    base: &'a str,
    paths: &'a [String],
}

impl<'a> Scope<'a> {
    /// The scope of this process judging `paths` of the tree `root` against `base` (None when the process cannot tell its build or tree, so it does not share).
    #[cfg(target_os = "linux")]
    pub fn of_this_run(root: &Path, base: &'a str, paths: &'a [String]) -> Option<Self> {
        // SAFETY: getuid takes nothing and cannot fail.
        let user = unsafe { libc::getuid() };
        Some(Scope { parent: std::os::unix::process::parent_id(), user, linter: this_build()?, root: root.canonicalize().ok()?, base, paths })
    }

    /// The socket name of the scope: a hash, since the name has room for about 100 bytes.
    #[cfg(target_os = "linux")]
    fn name(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        let spelled = serde_json::to_vec(self).ok()?;
        Some(format!("doeff-linter-gate-{}", Sha256::digest(spelled).iter().map(|byte| format!("{byte:02x}")).collect::<String>()))
    }
}

/// What tells this build of the linter from another. The land gate gives each row its own copy of one binary, so a clean build is told by its commit; a build of a dirty tree only by its file.
#[cfg(target_os = "linux")]
fn this_build() -> Option<String> {
    let commit = crate::BUILD_COMMIT;
    if !commit.is_empty() && commit != "unknown" && !commit.contains("+dirty") {
        return Some(format!("{commit}/{}", crate::INPUT_KEY));
    }
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let stamp = crate::project::file_stamp::stamp_of(&exe)?;
    Some(format!("{}/{stamp:?}", exe.display()))
}

/// How this run goes on.
pub enum Role {
    /// Judge for itself, with nobody to serve.
    Alone,
    /// Judge for itself, then serve the guests.
    Host(Host),
    /// A host answered: print it.
    Answered(Said),
}

/// The run whose reads the guests share.
pub struct Host {
    #[cfg(target_os = "linux")]
    listener: std::os::unix::net::UnixListener,
}

/// The CPU seconds the process has used and may use.
#[derive(Debug, Clone, Copy)]
struct Budget {
    used: f64,
    limit: Option<f64>,
}

impl Budget {
    /// Whether one more judgment fits. With the reads kept it costs about a quarter of the first run (measured: 0.34 of 1.28 CPU seconds, 24 changed Hy files); half is left for it.
    fn has_room(self) -> bool {
        self.limit.is_none_or(|limit| self.used * 1.5 <= limit)
    }
}

#[cfg(not(target_os = "linux"))]
impl<'a> Scope<'a> {
    pub fn of_this_run(_root: &Path, _base: &'a str, _paths: &'a [String]) -> Option<Self> {
        None
    }
}

#[cfg(not(target_os = "linux"))]
pub fn join(_scope: Option<Scope<'_>>, _asked: &Asked) -> Role {
    Role::Alone
}

#[cfg(not(target_os = "linux"))]
impl Host {
    pub fn serve(self, _answer: impl Fn(&Asked) -> Said) {}
}

#[cfg(target_os = "linux")]
pub use linux::join;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::net::Shutdown;
    use std::os::fd::AsRawFd;
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
    use std::time::Duration;

    /// How long one side waits for the other on the socket. A host answers after its own judgment, which the land gate stops within seconds; a guest sends at once.
    const ANSWER_WAIT: Duration = Duration::from_secs(20);
    const ASK_WAIT: Duration = Duration::from_millis(500);

    /// Takes the scope's socket name as its host, or asks the host that has it. Anything that goes wrong on the way is `Role::Alone`.
    pub fn join(scope: Option<Scope<'_>>, asked: &Asked) -> Role {
        let Some(address) = scope.and_then(|scope| scope.name()).and_then(|name| SocketAddr::from_abstract_name(name).ok()) else { return Role::Alone };
        if let Ok(listener) = UnixListener::bind_addr(&address) {
            return Role::Host(Host { listener });
        }
        match UnixStream::connect_addr(&address).ok().and_then(|stream| ask(stream, asked)) {
            Some(said) => Role::Answered(said),
            None => Role::Alone,
        }
    }

    /// The host's answer to `asked` (None when it gave no whole one).
    fn ask(mut stream: UnixStream, asked: &Asked) -> Option<Said> {
        if !same_user(&stream) {
            return None;
        }
        stream.set_read_timeout(Some(ANSWER_WAIT)).ok()?;
        stream.write_all(&serde_json::to_vec(asked).ok()?).ok()?;
        stream.shutdown(Shutdown::Write).ok()?;
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).ok()?;
        serde_json::from_slice(&answer).ok()
    }

    impl Host {
        /// Answers the guests that have called by now, one after another. A guest is declined (its connection closed without an answer) when the CPU limit has no room or it cannot be understood.
        pub fn serve(self, answer: impl Fn(&Asked) -> Said) {
            if self.listener.set_nonblocking(true).is_err() {
                return;
            }
            while let Ok((stream, _)) = self.listener.accept() {
                if budget().has_room() {
                    // A guest that is not answered judges for itself, so there is nothing to report here.
                    let _ = serve_one(stream, &answer);
                }
            }
        }
    }

    fn serve_one(mut stream: UnixStream, answer: impl Fn(&Asked) -> Said) -> Option<()> {
        if !same_user(&stream) {
            return None;
        }
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(ASK_WAIT)).ok()?;
        let mut asked = Vec::new();
        stream.read_to_end(&mut asked).ok()?;
        let said = answer(&serde_json::from_slice(&asked).ok()?);
        stream.write_all(&serde_json::to_vec(&said).ok()?).ok()
    }

    /// Whether the other end runs as this process's user (the abstract namespace has no file permissions).
    fn same_user(stream: &UnixStream) -> bool {
        let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the descriptor is open for the call, and `peer` and `size` are a ucred and its size, as SO_PEERCRED writes.
        let read = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, std::ptr::from_mut(&mut peer).cast(), &mut size) };
        // SAFETY: getuid takes nothing and cannot fail.
        read == 0 && peer.uid == unsafe { libc::getuid() }
    }

    /// This process's CPU seconds so far with those of the children it waited for (git), and its soft CPU limit.
    fn budget() -> Budget {
        let used = [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN].into_iter().map(cpu_seconds).sum();
        let mut limit = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };
        // SAFETY: `limit` is an rlimit for the call to write.
        let read = unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut limit) };
        Budget { used, limit: (read == 0 && limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur as f64) }
    }

    fn cpu_seconds(who: libc::c_int) -> f64 {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `usage` is a zeroed rusage (a valid value) for the call to write.
        let usage = unsafe {
            libc::getrusage(who, usage.as_mut_ptr());
            usage.assume_init()
        };
        [usage.ru_utime, usage.ru_stime].into_iter().map(|time| time.tv_sec as f64 + time.tv_usec as f64 / 1e6).sum()
    }

    #[cfg(test)]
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_near_its_cpu_limit_has_no_room_for_a_guest() {
        assert!(Budget { used: 100.0, limit: None }.has_room());
        assert!(Budget { used: 3.0, limit: Some(5.0) }.has_room());
        assert!(!Budget { used: 3.5, limit: Some(5.0) }.has_room());
    }
}
