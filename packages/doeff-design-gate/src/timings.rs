//! The seconds of one run split by stage (`--timings`): one JSON object on stderr after the outcome, so a hook can log where a slow run spent its time. The process
//! start and the binary's load are before `main` and are not in it (the caller's clock minus `total_ms`). Every run keeps the clock (a few reads of the clock); only
//! `--timings` writes it.

use std::cell::RefCell;
use std::time::Instant;

/// The clock of one run: each `mark` closes the stage that began at the previous mark.
pub(crate) struct Clock {
    start: Instant,
    last: RefCell<Instant>,
    stages: RefCell<Vec<(&'static str, f64)>>,
}

impl Clock {
    pub(crate) fn start() -> Clock {
        let now = Instant::now();
        Clock { start: now, last: RefCell::new(now), stages: RefCell::new(Vec::new()) }
    }

    /// Closes the stage `name` (a name marked twice adds up).
    pub(crate) fn mark(&self, name: &'static str) {
        let now = Instant::now();
        let took = now.duration_since(self.last.replace(now)).as_secs_f64() * 1000.0;
        let mut stages = self.stages.borrow_mut();
        match stages.iter_mut().find(|(n, _)| *n == name) {
            Some((_, ms)) => *ms += took,
            None => stages.push((name, took)),
        }
    }

    /// Writes `{"stages_ms": {…}, "total_ms": …}` on stderr.
    pub(crate) fn write(self) {
        let round = |ms: f64| (ms * 10.0).round() / 10.0;
        let stages: serde_json::Map<String, serde_json::Value> =
            self.stages.into_inner().into_iter().map(|(name, ms)| (name.to_string(), serde_json::json!(round(ms)))).collect();
        eprintln!("{}", serde_json::json!({ "stages_ms": stages, "total_ms": round(self.start.elapsed().as_secs_f64() * 1000.0) }));
    }
}
