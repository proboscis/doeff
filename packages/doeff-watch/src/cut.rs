//! How the end of the job's output stopped short instead of waiting. Each cut becomes one log line, so no fallback is a silent wait.

use std::time::Duration;

use crate::feed::DRAIN_LIMIT;

/// One way the output end stopped short: the reader left a pipe a descendant still held after the end signal (it ran empty or the drain limit
/// passed), or the end limit cut shipping to a slow or absent collector with lines still queued or in flight.
#[derive(Debug, PartialEq)]
pub enum OutputCut {
    DrainLeftOpen { after_end_bytes: usize },
    ShippingCut { limit: Duration, unsent: usize },
}

impl OutputCut {
    /// The one log line of this cut, with its counts and its limit (the file still has every line the job wrote).
    pub fn line(&self) -> String {
        match self {
            OutputCut::DrainLeftOpen { after_end_bytes } => format!(
                "line_stamp: output read stopped with the pipe still open -- a descendant holds it ({after_end_bytes} bytes read after the end, drain limit {} ms)",
                DRAIN_LIMIT.as_millis()
            ),
            OutputCut::ShippingCut { limit, unsent } => format!(
                "line_stamp: shipping cut at the end limit of {} ms -- {unsent} lines left unsent (the file has every line)",
                limit.as_millis()
            ),
        }
    }
}
