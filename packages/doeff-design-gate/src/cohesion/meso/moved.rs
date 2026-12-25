//! Which modules lost code to a file outside them, by the runs of lines a change took out of one place and put in another.
//!
//! A run is the shortest stretch of code lines from a line on that shows `SHOWN` letters and digits — the 20 of `git diff --color-moved=blocks`, under which
//! a stretch is too common to say it moved. Lines are compared token by token, without comments, attributes, `use` items, or indentation, and with the
//! names a function gives its own values hidden (they do not count as shown), so lines moved under other names are found too.
//!
//! A run moved out of a module when the module and those under it hold it fewer times than at the base, and the other changed files more times. Not found: a
//! move of fewer than `SHOWN` letters and digits, and lines rewritten as they moved. A common run that left the module and was written elsewhere in the
//! same change reads as moved.

use std::collections::BTreeMap;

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

/// The runs of a source, each with the times the source holds it.
type Runs = BTreeMap<String, usize>;

/// The runs of one changed file at the base and after the change (none on a side it is not there).
struct FileRuns {
    rel: String,
    was: Runs,
    now: Runs,
}

/// The runs of every changed code file.
pub(super) struct Moves {
    files: Vec<FileRuns>,
}

impl Moves {
    /// Reads the runs of the changed code files.
    pub(super) fn of<'a>(changes: impl Iterator<Item = &'a Change>) -> Moves {
        let runs = |text: Option<&str>| text.map(runs_of).unwrap_or_default();
        Moves { files: changes.map(|c| FileRuns { rel: c.rel.clone(), was: runs(c.was.as_deref()), now: runs(c.now.text()) }).collect() }
    }

    /// Whether a run moved out of the module `path` and the modules under it.
    pub(super) fn out_of(&self, path: &str) -> bool {
        let (inside, outside): (Vec<&FileRuns>, Vec<&FileRuns>) = self.files.iter().partition(|file| in_subtree(path, &file.rel));
        let fewer = |run: &str| times(&inside, run, |f| &f.now) < times(&inside, run, |f| &f.was);
        let more = |run: &str| times(&outside, run, |f| &f.now) > times(&outside, run, |f| &f.was);
        inside.iter().flat_map(|file| file.was.keys()).any(|run| fewer(run) && more(run))
    }
}

/// The times `files` hold `run` on the side `side`.
fn times(files: &[&FileRuns], run: &str, side: impl Fn(&FileRuns) -> &Runs) -> usize {
    files.iter().filter_map(|file| side(file).get(run)).sum()
}

/// The runs of a source: one from each line on that enough lines follow.
fn runs_of(source: &str) -> Runs {
    let lines: Vec<String> = without_uses(code_lines(source)).iter().map(|line| shape(line)).collect();
    let mut runs = Runs::new();
    for from in 0..lines.len() {
        let mut shown = 0;
        let end = lines[from..].iter().position(|line| {
            shown += line.chars().filter(|c| c.is_alphanumeric()).count();
            shown >= SHOWN
        });
        if let Some(more) = end {
            *runs.entry(lines[from..=from + more].join("\n")).or_default() += 1;
        }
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
