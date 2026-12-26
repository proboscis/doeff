//! How many code lines each `.hy` file of a change has before and after it — a fact for a caller that holds a repo to a budget of Hy lines.
//!
//! The files are those of the whole diff base..head and not only the paths the gate judges, so a caller cannot leave one out; a renamed file is the removed
//! and the added path. Tests are counted like any file: which paths a budget is for is the caller's to say. A change that could not be read in full says so
//! instead of counting what it could: a file left out would read as no growth.

use serde::Serialize;

use crate::git::{BaseTree, ChangedTree, FileRead, ReadSource};

/// The code lines of one file at both ends of the change (`None` = no file there).
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct FileLines {
    path: String,
    before: Option<usize>,
    after: Option<usize>,
}

/// The lines of a change's `.hy` files, in path order, or why they were not counted.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum HyLines {
    Counted { files: Vec<FileLines> },
    Unreadable { why: String },
}

/// Whether Python's `str.splitlines` ends a line at the character.
fn ends_line(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Whether Python's `str.strip` drops the character: the white space of Unicode with the four separators of ASCII.
fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// The number of lines that hold something other than a comment: their first character that is no space is not `;`.
///
/// A line of a string that starts with `;` is taken for a comment. The lines are those of Python, because the other reader of the budget is a Python linter.
fn code_lines(text: &str) -> usize {
    text.split(ends_line).filter(|line| line.chars().find(|c| !is_space(*c)).is_some_and(|first| first != ';')).count()
}

/// The code lines of a file, `None` for no file, or why it was not read. A link holds no source of its own.
fn lines_of(read: FileRead) -> Result<Option<usize>, String> {
    match read {
        FileRead::Present(text) => Ok(Some(code_lines(&text))),
        FileRead::Absent | FileRead::Link(_) => Ok(None),
        FileRead::Unreadable(why) => Err(why),
    }
}

/// The lines of the files `paths` at both ends, or why one of them was not read.
fn counted(base: &BaseTree, head: &str, paths: Vec<String>) -> Result<Vec<FileLines>, String> {
    let now = ChangedTree::open(base, ReadSource::Commit(head.to_string()))?;
    let count = |path: String| Ok(FileLines { before: lines_of(base.read(&path))?, after: lines_of(now.read(&path))?, path });
    paths.into_iter().map(count).collect()
}

/// The lines of the `.hy` files among `changed`, the paths of the whole diff from `base` to the commit `head`.
pub(crate) fn of_change(base: &BaseTree, head: &str, changed: &[String]) -> HyLines {
    let hy = changed.iter().filter(|path| path.ends_with(".hy")).cloned().collect();
    match counted(base, head, hy) {
        Ok(files) => HyLines::Counted { files },
        Err(why) => HyLines::Unreadable { why },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_and_a_line_of_space_are_no_code() {
        assert_eq!(code_lines(""), 0);
        assert_eq!(code_lines("; a\n  ;; b\n\n \t\n(f)\n"), 1);
        assert_eq!(code_lines("(f \"a\n; in a string\nb\") ; tail"), 2);
    }

    #[test]
    fn lines_and_spaces_are_those_of_python() {
        assert_eq!(code_lines("a\r\nb\rc\u{b}d\u{c}e\u{1c}f\u{1d}g\u{1e}h\u{85}i\u{2028}j\u{2029}k"), 11);
        assert_eq!(code_lines("a\u{1f}b"), 1);
        assert_eq!(code_lines("\u{1f}; a\n\u{a0}\u{3000}; b\n\u{1f}\n"), 0);
        assert_eq!(code_lines("\u{200b}; a zero-width space is no space"), 1);
    }
}
