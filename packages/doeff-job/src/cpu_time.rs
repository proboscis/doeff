//! The CPU time of a process.

/// The user and system time of process `pid` so far in milliseconds, or `None` where it cannot be read (another pid namespace, no /proc, ended).
pub fn cpu_ms(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // SAFETY: sysconf takes no pointers.
    ms_of(&stat, u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?)
}

/// The user and system time in milliseconds that `stat` (the text of /proc/<pid>/stat) says, at `per_second` clock ticks.
fn ms_of(stat: &str, per_second: u64) -> Option<u64> {
    // The command name is in parentheses, where spaces are allowed: the fields are counted after the last one.
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    (ticks * 1000).checked_div(per_second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_read_after_a_command_name_with_spaces_and_parentheses() {
        let stat = "7 (a ) b) S 1 7 7 0 -1 4194560 100 0 0 0 30 12 0 0 20 0 1 0 5 0 0";
        assert_eq!(ms_of(stat, 100), Some(420));
        assert_eq!(ms_of("7 (a) S 1", 100), None);
        assert_eq!(ms_of(stat, 0), None);
    }

    #[test]
    fn it_can_be_read_where_there_is_proc() {
        assert_eq!(cpu_ms(std::process::id() as i32).is_some(), cfg!(target_os = "linux"));
        assert_eq!(cpu_ms(-1), None);
    }
}
