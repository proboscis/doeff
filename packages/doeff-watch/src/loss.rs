//! A thread that carries the job's output is not there although the job still runs. Each loss becomes one log line that a collector can count.

/// The head of every ReaderLoss line. A collector counts the lines with this head, so the words are a contract.
pub const READER_LOSS_HEAD: &str = "line_stamp: output thread lost while the job runs";

/// Why a thread that carries the job's output is not there although the job still runs.
#[derive(Debug, PartialEq)]
pub enum ReaderLoss {
    /// The reading thread could not start: nobody reads the pipe until the end.
    ReaderNotStarted { errno: i32 },
    /// The file thread could not start: the reading thread writes the file itself.
    FileWriterNotStarted { errno: i32 },
    /// Waiting on the pipe failed, and the reading thread ended.
    PollFailed { errno: i32 },
    /// Reading the pipe failed, and the reading thread ended.
    ReadFailed { errno: i32 },
    /// Every writer closed the pipe but no end signal followed, and the reading thread ended.
    ClosedWithoutEnd,
}

impl ReaderLoss {
    /// The one log line of this loss.
    pub fn line(&self) -> String {
        let why = match self {
            ReaderLoss::ReaderNotStarted { errno } => format!("the reading thread did not start (errno {errno}); a job that fills the pipe blocks"),
            ReaderLoss::FileWriterNotStarted { errno } => format!("the file thread did not start (errno {errno}); the reading thread writes the file"),
            ReaderLoss::PollFailed { errno } => format!("waiting on the pipe failed (errno {errno}); a job that fills the pipe blocks"),
            ReaderLoss::ReadFailed { errno } => format!("reading the pipe failed (errno {errno}); a job that fills the pipe blocks"),
            ReaderLoss::ClosedWithoutEnd => "every writer closed the pipe and no end signal followed".to_string(),
        };
        format!("{READER_LOSS_HEAD} -- {why}")
    }
}
