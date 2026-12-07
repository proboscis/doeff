//! The command line of the watcher: `doeff-watch <grace seconds> [flags] -- <job command...>` — the same words as
//! `python -m doeff_cluster._worker.entry.shim` (shim_flags there), so the worker can name either program.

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
}

/// The whole command line.
#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    /// Seconds from the stop signal until the job is killed.
    pub grace: f64,
    pub flags: Flags,
    /// The job's command (program and arguments).
    pub command: Vec<String>,
}

/// Reads a flag value as positive finite seconds (anything else is None).
pub fn positive_seconds(word: &str) -> Option<f64> {
    let seconds: f64 = word.parse().ok()?;
    (seconds > 0.0 && seconds.is_finite()).then_some(seconds)
}

fn refused(flags: &[String], why: &str) -> String {
    format!("shim: {why} {flags:?}")
}

/// Reads the flags between the grace and `--` (order does not matter). Unknown flags, a missing value and a second copy of a flag are refused by
/// name — never silently fallen back to a default.
pub fn parse_flags(flags: &[String]) -> Result<Flags, String> {
    let mut parsed = Flags { stamp_lines: false, notice_env: None, orphan_seconds: None, owner_socket: None, exit_path: None };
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
            _ => {
                return Err(format!(
                    "shim: 知らない旗 {flags:?}(猶予と「--」の間に置けるのは --stamp-lines と --notice-env <名> と --orphan-seconds <正の秒> と \
                     --owner-socket <path> と --exit-path <path> だけ)"
                ))
            }
        }
    }
}

/// Reads the whole command line (argv without the program name).
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    let usage = "usage: doeff-watch <猶予秒> [--stamp-lines] [--notice-env <名>] [--orphan-seconds <秒>] [--owner-socket <path>] [--exit-path <path>] -- <job の命令…>";
    let grace_word = args.first().ok_or_else(|| usage.to_string())?;
    let grace: f64 = grace_word.parse().map_err(|_| format!("shim: 猶予の秒 {grace_word:?} を数に読めない — {usage}"))?;
    let split = args.iter().position(|word| word == "--").ok_or_else(|| usage.to_string())?;
    if split == 0 {
        return Err(usage.to_string());
    }
    let flags = parse_flags(&args[1..split])?;
    let command = args[split + 1..].to_vec();
    if command.is_empty() {
        return Err(format!("shim: job の命令が無い — {usage}"));
    }
    Ok(Invocation { grace, flags, command })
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
                exit_path: Some("/e".into())
            }
        );
        assert_eq!(parsed.command, words("job a b"));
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
