//! The one way this crate starts a thread.

use std::io;
use std::thread::JoinHandle;

/// Starts a thread that blocks SIGCHLD and SIGTERM, answering its handle or why it could not start.
///
/// The kernel gives a process-directed signal to any thread that does not block it, and a handler that runs on a helper interrupts whatever that
/// helper waits for. Blocked here, both signals reach the main thread, whose wait is built for them.
pub fn helper_thread<T: Send + 'static>(name: &str, stack: usize, body: impl FnOnce() -> T + Send + 'static) -> io::Result<JoinHandle<T>> {
    std::thread::Builder::new().name(name.into()).stack_size(stack).spawn(move || {
        // SAFETY: sigset operations on a local set, then one pthread_sigmask call on this new thread.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigaddset(&mut set, libc::SIGCHLD);
            libc::sigaddset(&mut set, libc::SIGTERM);
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        }
        body()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_thread_does_not_take_the_watchers_signals() {
        let blocked = helper_thread("masked", 64 << 10, || {
            // SAFETY: reads this thread's mask into a set we own.
            unsafe {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::pthread_sigmask(libc::SIG_BLOCK, std::ptr::null(), &mut set);
                [libc::SIGCHLD, libc::SIGTERM].map(|signal| libc::sigismember(&set, signal))
            }
        });
        assert_eq!(blocked.unwrap().join().unwrap(), [1, 1]);
    }
}
