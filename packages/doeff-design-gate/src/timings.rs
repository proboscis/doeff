//! The seconds of one run split by stage (`--timings`): one JSON object on stderr after the outcome, so a hook can log where a slow run spent its time — with
//! what the run read (`reads`: the files read at the base, and the modules of the population the change removed, which are judged without reading them). The process
//! start and the binary's load are before `main` and are not in it (the caller's clock minus `total_ms`). Every run keeps the clock (a few reads of the clock); only
//! `--timings` writes it.

use std::cell::RefCell;
use std::time::Instant;

/// The clock of one run: each `mark` closes the stage that began at the previous mark.
pub(crate) struct Clock {
    start: Instant,
    last: RefCell<Instant>,
    stages: RefCell<Vec<(&'static str, f64)>>,
    reads: RefCell<Vec<(&'static str, usize)>>,
}

impl Clock {
    pub(crate) fn start() -> Clock {
        let now = Instant::now();
        Clock { start: now, last: RefCell::new(now), stages: RefCell::new(Vec::new()), reads: RefCell::new(Vec::new()) }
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

    /// Records the count `name` (a name recorded twice keeps the last).
    pub(crate) fn tally(&self, name: &'static str, count: usize) {
        let mut reads = self.reads.borrow_mut();
        match reads.iter_mut().find(|(n, _)| *n == name) {
            Some((_, known)) => *known = count,
            None => reads.push((name, count)),
        }
    }

    /// The count `name` (0 if it was never recorded).
    pub(crate) fn tallied(&self, name: &'static str) -> usize {
        self.reads.borrow().iter().find(|(n, _)| *n == name).map_or(0, |(_, count)| *count)
    }

    /// Writes `{"stages_ms": {…}, "reads": {…}, "total_ms": …}` on stderr.
    pub(crate) fn write(self) {
        let round = |ms: f64| (ms * 10.0).round() / 10.0;
        let stages: serde_json::Map<String, serde_json::Value> =
            self.stages.into_inner().into_iter().map(|(name, ms)| (name.to_string(), serde_json::json!(round(ms)))).collect();
        let reads: serde_json::Map<String, serde_json::Value> =
            self.reads.into_inner().into_iter().map(|(name, count)| (name.to_string(), serde_json::json!(count))).collect();
        // Written in this order (stages first — a reader finds the line by its start); serde_json's map would sort the keys.
        eprintln!(
            "{{\"stages_ms\":{},\"reads\":{},\"total_ms\":{}}}",
            serde_json::Value::Object(stages),
            serde_json::Value::Object(reads),
            serde_json::json!(round(self.start.elapsed().as_secs_f64() * 1000.0))
        );
    }
}
