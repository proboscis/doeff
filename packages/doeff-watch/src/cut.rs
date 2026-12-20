//! How the end of the job's output stopped short instead of waiting: the reader left a pipe a descendant still holds (DrainEnd), or the end
//! limit cut shipping to a slow or absent collector (ShipEnd). Each cut becomes one log line, so no fallback is a silent wait.

use std::time::Duration;

use crate::feed::DRAIN_LIMIT;

/// How the reading of the pipe ended: closed (every write end closed), or left open after the end signal -- a descendant still held a write end
/// when the pipe ran empty or the drain limit passed (the reader does not wait for it).
#[derive(Debug, PartialEq)]
pub enum DrainEnd {
    Closed,
    LeftOpen { after_end_bytes: usize },
}

impl DrainEnd {
    /// The one log line of a drain left open (with the bytes read after the end signal and the drain limit), or None when the pipe closed.
    pub fn cut_line(&self) -> Option<String> {
        match self {
            DrainEnd::Closed => None,
            DrainEnd::LeftOpen { after_end_bytes } => Some(format!(
                "line_stamp: output read stopped with the pipe still open -- a descendant holds it ({after_end_bytes} bytes read after the end, drain limit {} ms)",
                DRAIN_LIMIT.as_millis()
            )),
        }
    }
}

/// How shipping ended: everything was sent or given up within the end limit, or the limit cut it with lines still queued or in flight.
#[derive(Debug, PartialEq)]
pub enum ShipEnd {
    Finished,
    Cut { limit: Duration, unsent: usize },
}

impl ShipEnd {
    /// The one log line of shipping cut at its end limit (with the limit and the lines left unsent -- the file still has every line), or None when finished.
    pub fn cut_line(&self) -> Option<String> {
        match self {
            ShipEnd::Finished => None,
            ShipEnd::Cut { limit, unsent } => Some(format!(
                "line_stamp: shipping cut at the end limit of {} ms -- {unsent} lines left unsent (the file has every line)",
                limit.as_millis()
            )),
        }
    }
}
