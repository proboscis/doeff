//! The choices of the worker's sweep of the bytecode store.
//!
//! The store (doeff-hy's `_code_store`) keeps its entries in dirs named by the first two hex digits of a sha256, so entries spread evenly over at most 256
//! shards. One round reads [`SHARDS_AT_ONCE`] of them and the next round goes on from there; a full pass takes [`PASS_MS`]. Reading the whole store at
//! once took minutes on a 5 GB store and filled the machine's memory with inodes.
//!
//! Nothing here touches the file system: the worker reads a shard with `StatTree` and removes the names it is given.

use std::collections::HashSet;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

/// How long one pass over all shards takes, in milliseconds.
pub const PASS_MS: i64 = 60 * 60 * 1000;
/// How many shards one round reads.
pub const SHARDS_AT_ONCE: usize = 8;

/// The shards of `names` (sorted) that a round at `now_ms` reads: the next [`SHARDS_AT_ONCE`] after the last one read, in a ring. `last` is the name and
/// the time of the round before; without one the start comes from the clock, so a worker restarted again and again does not read the same shards only.
/// Empty while too little time has passed for that many shards.
fn due(names: &[String], last: Option<(String, i64)>, now_ms: i64) -> Vec<String> {
    let Ok(count) = i64::try_from(names.len()) else { return Vec::new() };
    if count == 0 {
        return Vec::new();
    }
    let (after, at_ms) = last.unwrap_or_else(|| {
        let start = usize::try_from(now_ms.rem_euclid(PASS_MS) * count / PASS_MS).unwrap_or(0);
        (names[start].clone(), now_ms - PASS_MS)
    });
    let batch = names.len().min(SHARDS_AT_ONCE);
    if (now_ms - at_ms) * count < i64::try_from(batch).unwrap_or(0) * PASS_MS {
        return Vec::new();
    }
    let split = names.partition_point(|name| *name <= after);
    names[split..].iter().chain(&names[..split]).take(batch).cloned().collect()
}

/// The kinds of `doeff_core_effects.PathKind` the choice tells apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryKind {
    File,
    Directory,
    /// A symlink, a missing path or a special file: read, never removed on its own.
    Other,
}

impl<'py> FromPyObject<'_, 'py> for EntryKind {
    /// The Python exception of a refused member.
    type Error = PyErr;

    /// The kind a `PathKind` member names, or a `ValueError` for a name outside the enum.
    fn extract(member: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        match member.getattr("name")?.extract::<String>()?.as_str() {
            "FILE" => Ok(Self::File),
            "DIRECTORY" => Ok(Self::Directory),
            "SYMLINK" | "MISSING" | "OTHER" => Ok(Self::Other),
            unknown => Err(PyValueError::new_err(format!("unknown PathKind: {unknown}"))),
        }
    }
}

/// The part of `doeff_core_effects.EntryStat` the choice reads.
#[derive(Clone, FromPyObject)]
pub struct Entry {
    name: String,
    kind: EntryKind,
    size: i64,
    /// Seconds since the epoch.
    modified: f64,
}

impl Entry {
    /// Whether more than `seconds` have passed at `now_ms` since the entry was last touched.
    #[allow(clippy::cast_possible_truncation)]
    fn idle_for(&self, now_ms: i64, seconds: i64) -> bool {
        now_ms - (self.modified * 1000.0) as i64 > seconds * 1000
    }
}

/// `name` and every dir above it, the outermost first ("a/b/c" gives "a", "a/b", "a/b/c").
fn with_parents(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('/').map(|(at, _)| &name[..at]).chain(std::iter::once(name))
}

/// The names, sorted, of the files and dirs not touched for `unused_seconds`. A dir goes as a whole when nothing in it was touched either, and what is
/// below it is not named.
fn unused(entries: &[Entry], now_ms: i64, unused_seconds: i64) -> Vec<String> {
    let fresh: HashSet<&str> = entries.iter().filter(|e| !e.idle_for(now_ms, unused_seconds)).flat_map(|e| with_parents(&e.name)).collect();
    let dirs = entries.iter().filter(|e| e.kind == EntryKind::Directory).map(|e| e.name.as_str());
    let idle_dirs: HashSet<&str> = dirs.filter(|name| !fresh.contains(name)).collect();
    let below_idle = |name: &str| name.rsplit_once('/').is_some_and(|(dir, _)| idle_dirs.contains(dir));
    let gone = entries.iter().filter(|e| e.kind != EntryKind::Other && !fresh.contains(e.name.as_str()) && !below_idle(&e.name));
    let mut names: Vec<String> = gone.map(|e| e.name.clone()).collect();
    names.sort_unstable();
    names
}

/// The measure of one shard's sweep, for the log.
#[pyclass(frozen, get_all, eq, skip_from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepStats {
    /// How many entries were read.
    entries: usize,
    /// The bytes of all files read.
    walked: i64,
    /// The bytes left without the unused entries.
    before: i64,
    /// The bytes left after the sweep.
    after: i64,
    /// Whether `after` is still over the limit: the rest was touched within the floor.
    short: bool,
}

/// The sweep of one shard: the names that go, by why they go, with its measure.
///
/// The measure is a type of its own because it changes with the log line, while the names change with the removal rule. Grouping only the three byte
/// counts would leave the entry count beside the names, and a separate function for the measure would walk the shard a second time.
#[pyclass(frozen, get_all, eq, module = "doeff_job")]
#[derive(Debug, PartialEq, Eq)]
pub struct StoreSweep {
    /// Not touched for the unused time (sorted).
    unused: Vec<String>,
    /// Removed for the size limit, the longest untouched first.
    trimmed: Vec<String>,
    stats: SweepStats,
}

/// The sweep of one shard: everything unused goes, then, while the files left are over `cap` bytes, the longest untouched ones that were not touched
/// within `floor_seconds` (an entry in use or just added stays). A `cap` of `None` is no limit.
fn choice(entries: &[Entry], cap: Option<i64>, now_ms: i64, unused_seconds: i64, floor_seconds: i64) -> StoreSweep {
    let unused = unused(entries, now_ms, unused_seconds);
    let gone: HashSet<&str> = unused.iter().map(String::as_str).collect();
    let kept: Vec<&Entry> = entries.iter().filter(|e| e.kind == EntryKind::File && !with_parents(&e.name).any(|name| gone.contains(name))).collect();
    let walked = entries.iter().filter(|e| e.kind == EntryKind::File).map(|e| e.size).sum();
    let before: i64 = kept.iter().map(|e| e.size).sum();
    let mut spare: Vec<&Entry> = kept.into_iter().filter(|e| e.idle_for(now_ms, floor_seconds)).collect();
    spare.sort_by(|a, b| a.modified.total_cmp(&b.modified).then_with(|| a.name.cmp(&b.name)));
    let over = |bytes: i64| cap.is_some_and(|cap| bytes > cap);
    let mut after = before;
    let mut trimmed = Vec::new();
    for entry in spare {
        if !over(after) {
            break;
        }
        after -= entry.size;
        trimmed.push(entry.name.clone());
    }
    StoreSweep { unused, trimmed, stats: SweepStats { entries: entries.len(), walked, before, after, short: over(after) } }
}

/// The shards of the sorted `names` this round reads (none while the next round is not due).
///
/// `last` is the last shard read with the time of that round.
#[pyfunction]
#[pyo3(signature = (names, last, now_ms))]
pub fn store_shards_due(names: Vec<String>, last: Option<(String, i64)>, now_ms: i64) -> Vec<String> {
    due(&names, last, now_ms)
}

/// The sweep of one shard from its `StatTree` answer (a `TypeError` naming the field, with the refusal as its cause, for an entry it cannot read).
#[pyfunction]
#[pyo3(signature = (entries, cap, now_ms, unused_seconds, floor_seconds))]
pub fn store_sweep_choice(entries: Vec<Entry>, cap: Option<i64>, now_ms: i64, unused_seconds: i64, floor_seconds: i64) -> StoreSweep {
    choice(&entries, cap, now_ms, unused_seconds, floor_seconds)
}

/// The sums over one round's sweeps, as the fields of its log line.
#[pyfunction]
pub fn store_sweep_sums<'py>(py: Python<'py>, sweeps: Vec<PyRef<'py, StoreSweep>>) -> PyResult<Bound<'py, PyDict>> {
    let sum = |of: fn(&StoreSweep) -> i64| sweeps.iter().map(|sweep| of(sweep)).sum::<i64>();
    let count = |of: fn(&StoreSweep) -> usize| sweeps.iter().map(|sweep| of(sweep)).sum::<usize>();
    let fields = PyDict::new(py);
    fields.set_item("read_shards", sweeps.len())?;
    fields.set_item("entries", count(|s| s.stats.entries))?;
    fields.set_item("walked_bytes", sum(|s| s.stats.walked))?;
    fields.set_item("before_bytes", sum(|s| s.stats.before))?;
    fields.set_item("after_bytes", sum(|s| s.stats.after))?;
    fields.set_item("unused", count(|s| s.unused.len()))?;
    fields.set_item("trimmed", count(|s| s.trimmed.len()))?;
    fields.set_item("short_shards", count(|s| usize::from(s.stats.short)))?;
    Ok(fields)
}

/// Adds the functions and the class of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<StoreSweep>()?;
    m.add_class::<SweepStats>()?;
    m.add_function(wrap_pyfunction!(store_shards_due, m)?)?;
    m.add_function(wrap_pyfunction!(store_sweep_choice, m)?)?;
    m.add_function(wrap_pyfunction!(store_sweep_sums, m)?)
}

#[cfg(test)]
mod tests {
    use super::EntryKind::{Directory, File, Other};
    use super::*;

    const NOW_MS: i64 = 1_800_000_000_000;

    fn entry(name: &str, kind: EntryKind, size: i64, idle_seconds: i64) -> Entry {
        #[allow(clippy::cast_precision_loss)]
        let modified = (NOW_MS / 1000 - idle_seconds) as f64;
        Entry { name: name.into(), kind, size, modified }
    }

    fn shards(count: usize) -> Vec<String> {
        (0..count).map(|n| format!("{n:02x}")).collect()
    }

    #[test]
    fn a_pass_reads_every_shard_once_in_order_and_waits_between_rounds() {
        let names = shards(256);
        let step = PASS_MS / 32;
        let (mut last, mut now, mut read) = (None, NOW_MS, Vec::new());
        for _ in 0..32 {
            let round = due(&names, last.clone(), now);
            assert_eq!(round.len(), SHARDS_AT_ONCE);
            last = Some((round[SHARDS_AT_ONCE - 1].clone(), now));
            assert!(due(&names, last.clone(), now + step - 1).is_empty());
            read.extend(round);
            now += step;
        }
        read.sort();
        assert_eq!(read, names);
    }

    #[test]
    fn the_first_round_starts_where_the_clock_says_and_few_shards_are_read_together() {
        let names = shards(256);
        let hour = NOW_MS - NOW_MS.rem_euclid(PASS_MS);
        assert_eq!(due(&names, None, hour)[0], "01");
        assert_eq!(due(&names, None, hour + PASS_MS / 2)[0], "81");
        assert_eq!(due(&shards(3), None, hour), ["01", "02", "00"]);
        assert!(due(&[], None, NOW_MS).is_empty());
    }

    #[test]
    fn an_idle_dir_goes_whole_and_a_dir_with_a_touched_file_stays() {
        let entries = [
            entry("old", Directory, 0, 100),
            entry("old/a", File, 5, 100),
            entry("mixed", Directory, 0, 100),
            entry("mixed/idle", File, 7, 100),
            entry("mixed/used", File, 11, 1),
            entry("link", Other, 0, 100),
        ];
        let sweep = choice(&entries, None, NOW_MS, 50, 10);
        assert_eq!(sweep.unused, ["mixed/idle", "old"]);
        assert_eq!((sweep.stats.entries, sweep.stats.walked, sweep.stats.before, sweep.stats.after), (6, 23, 11, 11));
        assert!(sweep.trimmed.is_empty() && !sweep.stats.short);
    }

    #[test]
    fn over_the_limit_the_longest_untouched_go_first_and_the_floor_is_kept() {
        let entries = [entry("c", File, 10, 20), entry("a", File, 10, 30), entry("b", File, 10, 30), entry("new", File, 10, 5)];
        let of = |cap| choice(&entries, Some(cap), NOW_MS, 1000, 10);
        assert!(of(40).trimmed.is_empty());
        assert_eq!(of(25).trimmed, ["a", "b"]);
        assert_eq!((of(25).stats.after, of(25).stats.short), (20, false));
        assert_eq!((of(5).trimmed.len(), of(5).stats.after, of(5).stats.short), (3, 10, true));
    }
}
