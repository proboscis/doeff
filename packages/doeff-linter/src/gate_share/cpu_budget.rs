//! How much CPU time this process may still spend on others (`RLIMIT_CPU`, which the land gate sets on each linter).

/// The CPU seconds the process has used and may use.
#[derive(Debug, Clone, Copy)]
pub(super) struct CpuBudget {
    used: f64,
    /// None when there is no limit, or it cannot be read.
    limit: Option<f64>,
}

impl CpuBudget {
    /// This process's CPU seconds so far with those of the children it waited for (git), beside its soft CPU limit.
    pub(super) fn of_this_process() -> Self {
        let used = [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN].into_iter().map(cpu_seconds).sum();
        let mut limit = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };
        // SAFETY: `limit` is an rlimit for the call to write.
        let read = unsafe { libc::getrlimit(libc::RLIMIT_CPU, &mut limit) };
        Self { used, limit: (read == 0 && limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur as f64) }
    }

    /// The budget of a process that has used `used` of `limit` CPU seconds.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn spent(used: f64, limit: f64) -> Self {
        Self { used, limit: Some(limit) }
    }

    /// Whether the judgment of a guest that reads nothing the host did not fits in what the limit leaves.
    ///
    /// With the reads kept it costs about a quarter of the host's run (measured: 0.34 of 1.28 CPU seconds, 24 changed Hy files). Half is left for it.
    pub(super) fn has_room_for_a_guest(self) -> bool {
        self.limit.is_none_or(|limit| self.used * 1.5 <= limit)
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
    fn a_host_near_its_cpu_limit_has_no_room_for_a_guest() {
        assert!(CpuBudget { used: 100.0, limit: None }.has_room_for_a_guest());
        assert!(CpuBudget { used: 3.0, limit: Some(5.0) }.has_room_for_a_guest());
        assert!(!CpuBudget { used: 3.5, limit: Some(5.0) }.has_room_for_a_guest());
    }
}
