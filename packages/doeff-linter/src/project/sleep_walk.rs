//! Walks the files of the sleep rules and judges them: sleep in programs (DOEFF210) and in tests (DOEFF211).

use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::models::Severity;
use crate::position::LineIndex;
use super::{hy_files, program_sleep, test_sleep};
use super::draft::Draft;
use super::explain::Explain;
use super::facts::Language;
use super::layer_files::{SourceFile, language_of, matches_place};
use super::paths::glob_matches;
use super::rule::ProjectRule;
use super::settings::{ProgramSleepSettings, TestSleepSettings};

/// Whole run of the sleep rules: reads and judges, one at a time, the Hy files in the walked range (under the root, and the settings' include) that match the population —
/// if there are named paths, judges only the files under them (the same predicate as the definition rules).
pub(super) struct SleepWalk<'a> {
    pub(super) root: &'a Path,
    pub(super) include: &'a [PathBuf],
    pub(super) focus: Option<&'a [PathBuf]>,
    /// Name of the time measurement.
    pub(super) label: &'static str,
}

impl SleepWalk<'_> {
    /// Drafts per file of the population (the reason for an unreadable file).
    pub(super) fn judge(&self, in_population: impl Fn(&str) -> bool, judge: impl Fn(&SourceFile, &str) -> Vec<Draft> + Sync) -> Vec<Result<Vec<Draft>, String>> {
        let files: Vec<SourceFile> = hy_files::walked(self.root, self.include, self.focus)
            .into_iter()
            .filter(|(rel, _)| in_population(rel))
            .map(|(rel, path)| SourceFile { rel, path, language: Language::Hy })
            .collect();
        crate::timing::timed(self.label, || {
            files
                .par_iter()
                .map(|file| {
                    std::fs::read_to_string(&file.path).map(|source| judge(file, &source)).map_err(|error| format!("{}: could not read: {}", file.rel, error))
                })
                .collect()
        })
    }
}

/// Whether a file is in a program location (under one of the locations — all if the locations are empty — and a Hy file that matches neither an excluded location nor a separator).
pub(super) fn is_program_sleep_file(rel: &str, places: &ProgramSleepSettings) -> bool {
    language_of(Path::new(rel)) == Some(Language::Hy)
        && (places.paths.is_empty() || places.paths.iter().any(|place| matches_place(rel, place)))
        && !places.exclude.iter().any(|place| matches_place(rel, place))
        && !rel.split('/').any(|part| places.exclude_parts.contains(part))
}

/// DOEFF210: turn wall-clock sleeps inside programs (defk, defp) into drafts at the call form's position (key detail = program name::sleep function).
pub(super) fn judge_program_sleep(file: &SourceFile, source: &str) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    program_sleep::judge(source)
        .into_iter()
        .map(|hit| Draft {
            rule: ProjectRule::ProgramSleepsOnWallClock,
            layer: None,
            path: file.path.clone(),
            rel: file.rel.clone(),
            range: lines.range(hit.start, hit.end),
            message: format!("{} — program {} waits on the wall clock with {} (wait using doeff-time effects for time)", file.rel, hit.definition, hit.callee),
            detail: Some(hit.detail()),
            base: Severity::Error,
            explain: Explain::ProgramSleepsOnWallClock {
                subject: format!("call of {} in program {}", hit.callee, hit.definition),
                reason: "If a program calls time.sleep or asyncio.sleep, it waits on the wall clock whatever time handler is installed — its test cannot run on a virtual clock (sim-time-handler), is slowed by the real time, and on a busy machine goes red by timeout. A program emits doeff-time effects (such as Delay), and what one second means is decided by the time handler the caller installs. Waiting on the wall clock is the responsibility of the handler implementation (doeff's ADR-DOE-TIME-001 R1, R2).".to_string(),
            },
        })
        .collect()
}

/// Whether a file is in a test location (a Hy file whose path has a test-location dir name as a segment, or whose file name matches the test-name glob, and that does not match an excluded location (under a dir, or
/// the named file itself)).
pub(super) fn is_test_sleep_file(rel: &str, places: &TestSleepSettings) -> bool {
    let (dirs, name) = match rel.rsplit_once('/') {
        Some((dirs, name)) => (dirs, name),
        None => ("", rel),
    };
    language_of(Path::new(rel)) == Some(Language::Hy)
        && (dirs.split('/').any(|part| places.parts.contains(part)) || places.names.iter().any(|pattern| glob_matches(pattern, name)))
        && !places.exclude.iter().any(|place| matches_place(rel, place))
}

/// DOEFF211: turn wall-clock sleeps inside tests that do not claim realtime into drafts at the call form's position (key detail = enclosing definition name::sleep function).
pub(super) fn judge_test_sleep(file: &SourceFile, source: &str) -> Vec<Draft> {
    let lines = LineIndex::new(source);
    test_sleep::judge(source)
        .into_iter()
        .map(|hit| Draft {
            rule: ProjectRule::TestSleepsOnWallClock,
            layer: None,
            path: file.path.clone(),
            rel: file.rel.clone(),
            range: lines.range(hit.start, hit.end),
            message: format!("{} — test {} waits on the wall clock with {} (if real time is the subject, claim realtime; otherwise wait on an event or a virtual clock)", file.rel, hit.definition, hit.callee),
            detail: Some(hit.detail()),
            base: Severity::Error,
            explain: Explain::TestSleepsOnWallClock {
                subject: format!("call of {} in test {}", hit.callee, hit.definition),
                reason: "If a test waits with time.sleep or asyncio.sleep, what it waits for (an event) is not named, it is slowed by the real time, and on a busy machine goes red by timeout. A test either has the program emit doeff-time effects (such as Delay) and runs it on a virtual clock (sim-time-handler), or names the event to wait for. Only tests whose subject is real time itself (a real thread, a real asyncio loop, a real external process) claim realtime, and they are listed in the roster together with a reason (doeff's ADR-DOE-TIME-001 R3).".to_string(),
            },
        })
        .collect()
}
