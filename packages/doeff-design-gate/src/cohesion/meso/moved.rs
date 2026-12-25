//! Which modules lost code to a file outside them, by the runs of lines a change took out of one place and put in another.
//!
//! A run is the shortest stretch of code lines from a line on that shows `SHOWN` letters and digits — the 20 of `git diff --color-moved=blocks`, under which
//! a stretch is too common to say it moved. Lines are compared token by token, without comments, attributes, `use` items, or indentation, and with the
//! names a function gives its own values hidden (they do not count as shown), so lines moved under other names are found too.
//!
//! A run moved out of a module when the module and those under it hold it fewer times than at the base, and the other changed files more times. Not found: a
//! move of fewer than `SHOWN` letters and digits, and lines rewritten as they moved. A common run that left the module and was written elsewhere in the
//! same change reads as moved.

use std::collections::HashMap;

use doeff_linter::project::entity_cohesion::{code_lines, in_subtree};

use super::super::Change;

/// The letters and digits a run shows at least.
const SHOWN: usize = 20;
/// The words of the language, which are never the name of a value.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "bool", "break", "char", "const", "continue", "crate", "dyn", "else", "enum", "extern", "f32", "f64", "false", "fn", "for", "i128",
    "i16", "i32", "i64", "i8", "if", "impl", "in", "isize", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "static", "str",
    "struct", "super", "trait", "true", "type", "u128", "u16", "u32", "u64", "u8", "union", "unsafe", "use", "usize", "where", "while",
];

/// Runs, each with how many more times it is held after the change than at the base (below 0: fewer). A run held as often as before is not kept.
type Shifts = HashMap<String, i64>;

/// The shifts of one changed file.
struct FileShifts {
    rel: String,
    shifts: Shifts,
}

/// The shifts of every changed code file, and their sums over the whole change.
pub(super) struct Moves {
    files: Vec<FileShifts>,
    total: Shifts,
}

impl Moves {
    /// Reads the shifts of the changed code files.
    pub(super) fn of<'a>(changes: impl Iterator<Item = &'a Change>) -> Moves {
        let files: Vec<FileShifts> = changes.map(|c| FileShifts { rel: c.rel.clone(), shifts: shifts(c.was.as_deref(), c.now.text()) }).collect();
        let total = summed(files.iter()).into_iter().map(|(run, by)| (run.to_string(), by)).collect();
        Moves { files, total }
    }

    /// Whether a run moved out of the module `path` and the modules under it.
    pub(super) fn out_of(&self, path: &str) -> bool {
        let inside = summed(self.files.iter().filter(|file| in_subtree(path, &file.rel)));
        // The files outside hold a run more times when the whole change shifts it by more than the files inside do.
        inside.into_iter().any(|(run, by)| by < 0 && self.total.get(run).is_some_and(|total| *total > by))
    }
}

/// The shifts of `files` added up run by run.
fn summed<'a>(files: impl Iterator<Item = &'a FileShifts>) -> HashMap<&'a str, i64> {
    let mut sums = HashMap::new();
    for (run, by) in files.flat_map(|file| &file.shifts) {
        *sums.entry(run.as_str()).or_default() += by;
    }
    sums
}

/// The shifts between two texts of a file (None on a side it is not there).
fn shifts(was: Option<&str>, now: Option<&str>) -> Shifts {
    let mut shifts = Shifts::new();
    for (text, by) in [(was, -1), (now, 1)] {
        for run in text.map(runs_of).unwrap_or_default() {
            *shifts.entry(run).or_default() += by;
        }
    }
    shifts.retain(|_, by| *by != 0);
    shifts
}

/// The runs of a source: one from each line on that enough lines follow.
fn runs_of(source: &str) -> Vec<String> {
    let lines: Vec<String> = without_uses(code_lines(source)).iter().map(|line| shape(line)).collect();
    let shown: Vec<usize> = lines.iter().map(|line| line.chars().filter(|c| c.is_alphanumeric()).count()).collect();
    let mut runs = Vec::new();
    // `held` is what the lines `from..to` show; the end of a run is never before the end of the run one line up.
    let (mut to, mut held) = (0, 0);
    for from in 0..lines.len() {
        while held < SHOWN && to < lines.len() {
            held += shown[to];
            to += 1;
        }
        if held < SHOWN {
            break;
        }
        runs.push(lines[from..to].join("\n"));
        held -= shown[from];
    }
    runs
}

/// The lines outside `use` items, which may take several.
fn without_uses(lines: Vec<Vec<&str>>) -> Vec<Vec<&str>> {
    let mut in_use = false;
    lines
        .into_iter()
        .filter(|line| {
            let held = in_use || starts_use(line);
            in_use = held && line.last() != Some(&";");
            !held
        })
        .collect()
}

/// Whether a line starts a `use` item (`use …`, `pub use …`, `pub(in …) use …`).
fn starts_use(line: &[&str]) -> bool {
    let item = match line {
        ["pub", "(", rest @ ..] => rest.iter().position(|t| *t == ")").map_or(rest, |close| &rest[close + 1..]),
        ["pub", rest @ ..] => rest,
        _ => line,
    };
    item.first() == Some(&"use")
}

/// The text of a line with every name a function gives its own values, or itself, written `_`.
fn shape(line: &[&str]) -> String {
    let words = line.iter().enumerate().map(|(i, word)| if is_own_name(line, i) { "_" } else { word });
    words.collect::<Vec<_>>().join(" ")
}

/// Whether the token `i` is a lower-case name that is no word of the language, field, method, path, call, or macro — or is the name after `fn`.
fn is_own_name(line: &[&str], i: usize) -> bool {
    let (before, after) = (&line[..i], &line[i + 1..]);
    let named_elsewhere = matches!(before, [.., "."] | [.., ":", ":"]) || matches!(after, ["(" | "!", ..] | [":", ":", ..]);
    let lower = line[i].starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    lower && !KEYWORDS.contains(&line[i]) && (!named_elsewhere || before.last() == Some(&"fn"))
}
