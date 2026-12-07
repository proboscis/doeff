//! The command line of the watcher: `doeff-watch <grace seconds> [flags] -- <job command...>` — the same words as
//! `python -m doeff_cluster._worker.entry.shim` (shim_flags there), so the worker can name either program.
//!
//! The second form adopts a job that is already running: `doeff-watch <grace seconds> [flags] --adopt <pid> --writer-fds <s,t,r,w>
//! [--relay-fd <fd>]` (no `--`). The forked child A of doeff-cluster's warm child (warm_child.py) forks the entry B, prepares the stamped
//! output pipe and the notice pipe, and execs this form instead of the Python warm_watch: B is A's child, so the exec'd watcher waits for it.

/// The flags between the grace and `--`.
#[derive(Debug, Clone, PartialEq)]
pub struct Flags {
    /// Put a wall-clock stamp at the head of every line of the job's output (and ship the lines when the environment names a collector).
    pub stamp_lines: bool,
    /// Name of the environment variable that tells the job the fd of the notice pipe (None = do not relay notices).
    pub notice_env: Option<String>,
    /// Seconds to let the job end by itself after the owner vanished (None = stop it at once).
    pub orphan_seconds: Option<f64>,
    /// Path of the owner socket a later worker generation connects to (None = only stdin owns the job).
    pub owner_socket: Option<String>,
    /// File the job's exit code is written to by replacement (None = do not write).
    pub exit_path: Option<String>,
    /// pid of the already-running job (a child of this process) to watch instead of starting a command.
    pub adopt: Option<i32>,
    /// The stamped output's writer fds the adopting caller already made (pipe read end, log file, end-signal pipe read and write ends —
    /// line_stamp.py's stamp_ends).
    pub writer_fds: Option<[i32; 4]>,
    /// Write end of the notice pipe the adopting caller already handed to the job (owner lines are relayed there).
    pub relay_fd: Option<i32>,
}

/// What the watcher watches.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    /// Start this command (program and arguments).
    Command(Vec<String>),
    /// The job is already running as this child pid.
    Adopted(i32),
}

/// The whole command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    /// Seconds from the stop signal until the job is killed.
    pub grace: f64,
    pub flags: Flags,
    pub job: Job,
}

/// Reads a flag value as positive finite seconds (anything else is None).
pub fn positive_seconds(word: &str) -> Option<f64> {
    let seconds: f64 = word.parse().ok()?;
    (seconds > 0.0 && seconds.is_finite()).then_some(seconds)
}

fn refused(flags: &[String], why: &str) -> String {
    format!("shim: {why} {flags:?}")
}

/// Reads a flag value as a non-negative fd or pid number.
fn number(word: &str) -> Option<i32> {
    word.parse::<i32>().ok().filter(|n| *n >= 0)
}

/// Reads `--writer-fds` as four comma-separated fd numbers.
fn four_fds(word: &str) -> Option<[i32; 4]> {
    let fds: Vec<i32> = word.split(',').map(number).collect::<Option<Vec<i32>>>()?;
    <[i32; 4]>::try_from(fds).ok()
}

/// Stores a flag's value once (a second copy is refused by name).
fn once<T>(slot: &mut Option<T>, value: T, flags: &[String], name: &str) -> Result<(), String> {
    match slot.replace(value) {
        None => Ok(()),
        Some(_) => Err(refused(flags, &format!("旗 {name} が 2 度ある"))),
    }
}

/// Reads the flags between the grace and `--` (order does not matter). Unknown flags, a missing value and a second copy of a flag are refused by
/// name — never silently fallen back to a default.
pub fn parse_flags(flags: &[String]) -> Result<Flags, String> {
    let mut parsed = Flags {
        stamp_lines: false,
        notice_env: None,
        orphan_seconds: None,
        owner_socket: None,
        exit_path: None,
        adopt: None,
        writer_fds: None,
        relay_fd: None,
    };
    let mut rest = flags;
    loop {
        match rest {
            [] => return Ok(parsed),
            [flag, tail @ ..] if flag == "--stamp-lines" => {
                if parsed.stamp_lines {
                    return Err(refused(flags, "旗 --stamp-lines が 2 度ある"));
                }
                parsed.stamp_lines = true;
                rest = tail;
            }
            [flag, name, tail @ ..] if flag == "--notice-env" && !name.starts_with("--") => {
                if parsed.notice_env.replace(name.clone()).is_some() {
                    return Err(refused(flags, "旗 --notice-env が 2 度ある"));
                }
                rest = tail;
            }
            [flag, seconds, tail @ ..] if flag == "--orphan-seconds" && positive_seconds(seconds).is_some() => {
                if parsed.orphan_seconds.replace(positive_seconds(seconds).unwrap_or(0.0)).is_some() {
                    return Err(refused(flags, "旗 --orphan-seconds が 2 度ある"));
                }
                rest = tail;
            }
            [flag, path, tail @ ..] if flag == "--owner-socket" && !path.starts_with("--") => {
                if parsed.owner_socket.replace(path.clone()).is_some() {
                    return Err(refused(flags, "旗 --owner-socket が 2 度ある"));
                }
                rest = tail;
            }
            [flag, path, tail @ ..] if flag == "--exit-path" && !path.starts_with("--") => {
                if parsed.exit_path.replace(path.clone()).is_some() {
                    return Err(refused(flags, "旗 --exit-path が 2 度ある"));
                }
                rest = tail;
            }
            [flag, pid, tail @ ..] if flag == "--adopt" && number(pid).is_some_and(|p| p > 0) => {
                once(&mut parsed.adopt, number(pid).unwrap_or(0), flags, "--adopt")?;
                rest = tail;
            }
            [flag, fds, tail @ ..] if flag == "--writer-fds" && four_fds(fds).is_some() => {
                once(&mut parsed.writer_fds, four_fds(fds).unwrap_or([0; 4]), flags, "--writer-fds")?;
                rest = tail;
            }
            [flag, fd, tail @ ..] if flag == "--relay-fd" && number(fd).is_some() => {
                once(&mut parsed.relay_fd, number(fd).unwrap_or(0), flags, "--relay-fd")?;
                rest = tail;
            }
            _ => {
                return Err(format!(
                    "shim: 知らない旗 {flags:?}(猶予の後に置けるのは --stamp-lines と --notice-env <名> と --orphan-seconds <正の秒> と \
                     --owner-socket <path> と --exit-path <path>、引き取りの形の --adopt <pid> と --writer-fds <4 つの fd> と --relay-fd <fd> だけ)"
                ))
            }
        }
    }
}

/// Reads the whole command line (argv without the program name).
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    let usage = "usage: doeff-watch <猶予秒> [--stamp-lines] [--notice-env <名>] [--orphan-seconds <秒>] [--owner-socket <path>] [--exit-path <path>] -- <job の命令…>\n   or: doeff-watch <猶予秒> --adopt <pid> --writer-fds <s,t,r,w> [--relay-fd <fd>] [--orphan-seconds <秒>] [--owner-socket <path>] [--exit-path <path>]";
    let grace_word = args.first().ok_or_else(|| usage.to_string())?;
    let grace: f64 = grace_word.parse().map_err(|_| format!("shim: 猶予の秒 {grace_word:?} を数に読めない — {usage}"))?;
    let split = args.iter().position(|word| word == "--");
    if split == Some(0) {
        return Err(usage.to_string());
    }
    let flags = parse_flags(&args[1..split.unwrap_or(args.len())])?;
    let adopting = flags.adopt.is_some() || flags.writer_fds.is_some() || flags.relay_fd.is_some();
    match (split, flags.adopt) {
        (Some(split), None) if !adopting => {
            let command = args[split + 1..].to_vec();
            if command.is_empty() {
                return Err(format!("shim: job の命令が無い — {usage}"));
            }
            Ok(Invocation { grace, flags, job: Job::Command(command) })
        }
        // The adopting caller made the output pipe and the notice pipe itself: the starting form's flags for them are refused.
        (None, Some(pid)) if flags.writer_fds.is_some() && !flags.stamp_lines && flags.notice_env.is_none() => {
            Ok(Invocation { grace, flags, job: Job::Adopted(pid) })
        }
        _ => Err(format!(
            "shim: 命令を起こす形(「--」の後の命令)と引き取りの形(--adopt と --writer-fds、--stamp-lines と --notice-env は無し)の \
             どちらでもない — {usage}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn every_flag_is_read_in_any_order() {
        let parsed = parse(&words("8.5 --exit-path /e --stamp-lines --owner-socket /s --notice-env N --orphan-seconds 3 -- job a b")).unwrap();
        assert_eq!(parsed.grace, 8.5);
        assert_eq!(
            parsed.flags,
            Flags {
                stamp_lines: true,
                notice_env: Some("N".into()),
                orphan_seconds: Some(3.0),
                owner_socket: Some("/s".into()),
                exit_path: Some("/e".into()),
                adopt: None,
                writer_fds: None,
                relay_fd: None,
            }
        );
        assert_eq!(parsed.job, Job::Command(words("job a b")));
    }

    #[test]
    fn the_adopting_form_reads_the_pid_and_the_fds_without_a_command() {
        let parsed = parse(&words("8.5 --adopt 42 --writer-fds 3,4,5,6 --relay-fd 7 --orphan-seconds 2 --exit-path /e")).unwrap();
        assert_eq!(parsed.job, Job::Adopted(42));
        assert_eq!(parsed.flags.writer_fds, Some([3, 4, 5, 6]));
        assert_eq!(parsed.flags.relay_fd, Some(7));
        assert_eq!(parsed.flags.orphan_seconds, Some(2.0));
    }

    #[test]
    fn the_two_forms_do_not_mix() {
        // adopting needs the writer fds, has no command, and does not make its own output or notice pipe
        assert!(parse(&words("1 --adopt 42")).is_err());
        assert!(parse(&words("1 --adopt 42 --writer-fds 3,4,5,6 -- job")).is_err());
        assert!(parse(&words("1 --adopt 42 --writer-fds 3,4,5,6 --stamp-lines")).is_err());
        assert!(parse(&words("1 --adopt 42 --writer-fds 3,4,5,6 --notice-env N")).is_err());
        assert!(parse(&words("1 --adopt 0 --writer-fds 3,4,5,6")).is_err());
        assert!(parse(&words("1 --adopt 42 --writer-fds 3,4,5")).is_err());
        // the starting form refuses the adopting flags
        assert!(parse(&words("1 --writer-fds 3,4,5,6 -- job")).is_err());
        assert!(parse(&words("1 --relay-fd 7 -- job")).is_err());
        assert!(parse(&words("1 --stamp-lines")).is_err());
    }

    #[test]
    fn unknown_missing_and_repeated_flags_are_refused() {
        assert!(parse(&words("1 --bogus -- job")).is_err());
        assert!(parse(&words("1 --notice-env -- job")).is_err());
        assert!(parse(&words("1 --stamp-lines --stamp-lines -- job")).is_err());
        assert!(parse(&words("1 --orphan-seconds 0 -- job")).is_err());
        assert!(parse(&words("1 --orphan-seconds inf -- job")).is_err());
        assert!(parse(&words("1 --")).is_err());
        assert!(parse(&words("x -- job")).is_err());
    }
}
