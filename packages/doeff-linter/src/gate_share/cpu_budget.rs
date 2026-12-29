//! How much CPU time this process may still spend on others (`RLIMIT_CPU`, which the land gate sets on each linter).

/// How many files are judged at once for a guest: few, so little is still to come when the CPU limit comes near and the judgment is stopped (a run's own files are judged on every core).
pub(crate) const GUEST_THREADS: usize = 4;

/// The most CPU seconds one file's judgment is taken to cost (measured: up to 0.24 with the reads not kept, 26 changed Hy files).
const ONE_FILE: f64 = 0.25;

/// The CPU seconds kept free when a guest is judged: what the files under judgment when the limit comes near may still cost, so the host itself is never stopped by the kernel for a guest's sake.
const KEPT_FREE: f64 = GUEST_THREADS as f64 * ONE_FILE;

/// The CPU seconds the process has used and may use.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CpuBudget {
    used: f64,
    /// None when there is no limit, or it cannot be read.
    limit: Option<f64>,
}

impl CpuBudget {
    /// This process's CPU seconds so far with those of the children it waited for (git), beside its soft CPU limit.
    pub(crate) fn of_this_process() -> Self {
        let used = [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN].into_iter().map(cpu_seconds).sum();
        let mut limit = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };
        // SAFETY: `limit` is an rlimit for the call to write.
        let read = unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut limit) };
        Self { used, limit: (read == 0 && limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur as f64) }
    }

    /// Returns a test budget with `used` CPU seconds already spent against a finite `limit` in seconds.
    #[cfg(test)]
    pub(super) fn spent(used: f64, limit: f64) -> Self {
        Self { used, limit: Some(limit) }
    }

    /// Whether a guest's judgment is worth starting: with the host's reads kept it usually costs a third to a half of the host's own run (measured: 0.34 of 1.28 CPU seconds, 24 changed Hy files). One that
    /// turns out to cost more is stopped on the way (`may_go_on`), so this asks for no more than the usual.
    pub(super) fn may_take_a_guest(self) -> bool {
        self.limit.is_none_or(|limit| self.used * 1.5 <= limit)
    }

    /// Whether one more file may be judged for a guest.
    pub(crate) fn may_go_on(self) -> bool {
        self.limit.is_none_or(|limit| self.used + KEPT_FREE <= limit)
    }
}

/// The user and system seconds the kernel counted for `who` (`RUSAGE_SELF` or `RUSAGE_CHILDREN`).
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

    #[test]
    fn a_host_that_used_most_of_its_cpu_limit_takes_no_guest() {
        assert!(CpuBudget { used: 100.0, limit: None }.may_take_a_guest());
        assert!(CpuBudget { used: 3.0, limit: Some(5.0) }.may_take_a_guest());
        assert!(!CpuBudget { used: 3.5, limit: Some(5.0) }.may_take_a_guest());
    }

    #[test]
    fn a_guest_is_judged_until_the_cpu_limit_comes_near() {
        assert!(CpuBudget { used: 100.0, limit: None }.may_go_on());
        assert!(CpuBudget { used: 3.9, limit: Some(5.0) }.may_go_on());
        assert!(!CpuBudget { used: 4.1, limit: Some(5.0) }.may_go_on());
    }
}
