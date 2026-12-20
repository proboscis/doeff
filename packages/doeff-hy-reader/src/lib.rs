//! The native module doeff-hy calls to read Hy source (`import doeff_hy_reader`).
//!
//! It exists so the Python side builds `hy.models` from a tree read by doeff-indexer's Rust Hy reader (`Reader::read_all`) instead of reading every character with
//! `hy.reader` (a Python loop per character). This crate holds the one thing that is Rust's: the reading and the rows. The model building (`as_identifier`, the `hy.models`
//! types, the `Lazy` wrapper) stays in Python, where Hy's own rules live, so they have one definition.
//!
//! [`read_rows`] returns a flat pre-order list of [`Row`]s. A row is one form Hy would produce, with its 1-based, inclusive position (Hy's own: `line` counts `\n`,
//! `column` counts code points from the line start, the end is the last character of the form) and the number of the forms directly below it. `#_` forms are not rows.
//!
//! The Rust reader is not Hy's reader: where the two could read the same text differently, [`read_rows`] gives up (reason `issues`, or `tagged` for a reader macro) and the
//! caller reads the file with `hy.reader`. Every such place is named in `Walker::unsure`'s callers. The rule is: a source is either read as Hy reads it or not read here.

use doeff_indexer::hy_index::reader::{Delim, Form, Node, Prefix, ReadIssue, Reader, StrKind};

/// The kind of one row (the first item of a row's tuple on the Python side).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `( … )` — `hy.models.Expression`.
    Expr,
    /// `[ … ]` — `hy.models.List`.
    List,
    /// `{ … }` — `hy.models.Dict`.
    Dict,
    /// `#( … )` — `hy.models.Tuple`.
    Tuple,
    /// `#{ … }` — `hy.models.Set`.
    Set,
    /// A symbol or a number: the source text, which `hy.reader.hy_reader.as_identifier` turns into a model.
    Identifier,
    /// A keyword: the source text with the leading `:`.
    Keyword,
    /// A string of any kind: the source text with its prefix, quotes and escapes unprocessed.
    String,
    /// `'`, `` ` ``, `~`, `~@`, `#*`, `#**` and the one form after it: `text` is the mark.
    Prefix,
    /// `#^ annotation target`: two children, in source order.
    Annotate,
}

impl Kind {
    /// The names the Python side sees, indexed by `Kind as usize`.
    pub const NAMES: [&'static str; 10] =
        ["expr", "list", "dict", "tuple", "set", "identifier", "keyword", "string", "prefix", "annotate"];

    /// The name of this kind (`"expr"`, `"list"`, …).
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
}

/// A place as Hy counts it: the 1-based line (`\n` starts one) and the 1-based column (code points from the line start, the character itself included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub column: usize,
}

/// Where a form stands: its first and its last character, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceSpan {
    pub start: Pos,
    pub end: Pos,
}

/// One form: `(kind, start_line, start_column, end_line, end_column, text, child_count)` on the Python side.
///
/// The positions are one value ([`SourceSpan`]) rather than four numbers, the alternative to a closed sum of contents (`Seq`, `Atom`, `Prefix`,
/// `Annotate`) that was not taken: the Python side reads one flat tuple of every row whatever its kind, so a sum would be flattened again at the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row<'a> {
    pub kind: Kind,
    pub span: SourceSpan,
    /// The source text for `Identifier`, `Keyword` and `String`; the mark for `Prefix`; empty for the others.
    pub text: &'a str,
    /// The number of rows directly below this one (they follow it in the list, each with its own subtree).
    pub child_count: usize,
}

/// Why the source was not read: the caller reads it with `hy.reader` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The Rust reader found a broken spot, or a spot where it could read differently from Hy.
    Issues,
    /// A reader macro (`#tag form`) is in the source: it needs the reader of the module being read.
    Tagged,
}

impl Refusal {
    /// The `reason` string the Python side sees.
    pub fn reason(self) -> &'static str {
        match self {
            Refusal::Issues => "issues",
            Refusal::Tagged => "tagged",
        }
    }
}

/// Reads `source` as Hy's `read_many(source, skip_shebang=True)` would into rows, or answers the refusal that tells the caller to use `hy.reader`.
pub fn read_rows(source: &str) -> Result<Vec<Row<'_>>, Refusal> {
    read_inner(source).map_err(RefusalDetail::refusal)
}

/// Answers `(reason, line, column, what)` of the first place where `source` is not read (the place the reader gave up at, or the reader macro), or `None` when it is read.
///
/// It is for finding out why a file falls back to `hy.reader`; the reading itself does not need it.
pub fn explain_refusal(source: &str) -> Option<(&'static str, usize, usize, &'static str)> {
    let detail = read_inner(source).err()?;
    let Pos { line, column } = Lines::new(source).at(detail.at().min(source.len()));
    Some((detail.refusal().reason(), line, column, detail.what()))
}

/// The refusal with the place that caused it: what is doubtful and the byte offset where it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefusalDetail {
    /// A spot where the Rust reader could read differently from Hy (or found the source broken).
    Issues { why: &'static str, at: usize },
    /// The reader macro `#tag form` that starts at `at`.
    Tagged { at: usize },
}

impl RefusalDetail {
    /// The refusal the Python side sees.
    fn refusal(self) -> Refusal {
        match self {
            RefusalDetail::Issues { .. } => Refusal::Issues,
            RefusalDetail::Tagged { .. } => Refusal::Tagged,
        }
    }

    /// The byte offset of the place.
    fn at(self) -> usize {
        match self {
            RefusalDetail::Issues { at, .. } | RefusalDetail::Tagged { at } => at,
        }
    }

    /// What is doubtful at the place.
    fn what(self) -> &'static str {
        match self {
            RefusalDetail::Issues { why, .. } => why,
            RefusalDetail::Tagged { .. } => "a reader macro (#tag form)",
        }
    }

    /// Answers the refusal that wins over the one noted before (`earlier`): the first issue wins over everything, a reader macro only over nothing.
    fn after(self, earlier: Option<RefusalDetail>) -> RefusalDetail {
        match (earlier, self) {
            (Some(first @ RefusalDetail::Issues { .. }), _) => first,
            (Some(RefusalDetail::Tagged { .. }) | None, issue @ RefusalDetail::Issues { .. }) => issue,
            (Some(first @ RefusalDetail::Tagged { .. }), RefusalDetail::Tagged { .. }) => first,
            (None, tagged @ RefusalDetail::Tagged { .. }) => tagged,
        }
    }

    /// The broken spot the Rust reader reports, with the byte offset it names.
    fn of_issue(issue: &ReadIssue) -> RefusalDetail {
        match issue {
            ReadIssue::Unclosed { open, .. } => RefusalDetail::Issues { why: "an unclosed bracket", at: *open },
            ReadIssue::Mismatched { at, .. } => RefusalDetail::Issues { why: "a closing bracket that does not match its opening one", at: *at },
            ReadIssue::StrayCloser { at } => RefusalDetail::Issues { why: "a stray closing bracket", at: *at },
            ReadIssue::UnterminatedString { start } => RefusalDetail::Issues { why: "an unterminated string", at: *start },
        }
    }
}

/// Reads `source` into rows, or answers the refusal with the place that caused it.
fn read_inner(source: &str) -> Result<Vec<Row<'_>>, RefusalDetail> {
    // Hy's reader counts `\v` as a space (`isnormalizedspace`), the Rust reader does not: rather than tell the two apart, do not read a source that has one.
    if let Some(at) = source.as_bytes().iter().position(|byte| *byte == 0x0b) {
        return Err(RefusalDetail::Issues { why: "a vertical tab (Hy counts it as a space)", at });
    }
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if let Some(issue) = reader.issues.first() {
        return Err(RefusalDetail::of_issue(issue));
    }
    let lines = Lines::new(source);
    let mut walker = Walker::new(&lines, Mode::Emit);
    walker.items(&forms);
    match walker.refusal {
        Some(detail) => Err(detail),
        None => Ok(walker.rows),
    }
}

/// How strictly a walker checks the forms it reads (one walker keeps one mode).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// An ordinary form: its rows are kept.
    Emit,
    /// A `#_` form: it never reaches Python, so it is checked more strictly and its rows are dropped with the walker.
    CheckDiscard,
}

/// Byte offset → Hy's (line, column).
struct Lines<'a> {
    src: &'a str,
    ascii: bool,
    /// The byte offset where each line starts (line 1 starts at 0).
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    /// Indexes the line starts of `src`.
    fn new(src: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(src.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(at, _)| at + 1));
        Lines { src, ascii: src.is_ascii(), starts }
    }

    /// The position of the character that starts at byte `offset` (the column of a character is the number of characters from the start of its line up to and
    /// including it, as Hy's `getc` counts).
    fn at(&self, offset: usize) -> Pos {
        let line = self.starts.partition_point(|start| *start <= offset);
        let line_start = self.starts[line - 1];
        let column = if self.ascii { offset - line_start } else { self.src[line_start..offset].chars().count() } + 1;
        Pos { line, column }
    }

    /// The position of the first and of the last character of `[start, end)`.
    fn span(&self, start: usize, end: usize) -> SourceSpan {
        let last = self.src[..end].char_indices().next_back().map_or(0, |(at, _)| at);
        SourceSpan { start: self.at(start), end: self.at(last) }
    }
}

/// Walks the tree of the Rust reader and pushes the rows of the forms Hy would read, noting each place Hy might read differently.
///
/// A `#_` form is checked by a walker of its own in [`Mode::CheckDiscard`], whose rows are dropped with it; only its refusal comes back.
struct Walker<'src, 'w> {
    lines: &'w Lines<'src>,
    rows: Vec<Row<'src>>,
    refusal: Option<RefusalDetail>,
    mode: Mode,
}

impl<'src, 'w> Walker<'src, 'w> {
    /// Whether Hy's `read_ident` stops at `byte`: whitespace or one of `NON_IDENT` (`()[]{};"'` + backquote + `~`).
    fn ends_ident(byte: u8) -> bool {
        byte.is_ascii_whitespace() || matches!(byte, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b';' | b'"' | b'\'' | b'`' | b'~')
    }

    /// Whether `text` is an identifier whose dots Hy checks (`a.b`, `1.5`, `a..b`), where all dots or no dot is a plain symbol.
    fn dotted(text: &str) -> bool {
        text.contains('.') && !text.chars().all(|c| c == '.')
    }

    /// Whether a (non-raw) f-string body has a backslash right before a brace, where Hy's reader opens a replacement field and the Rust one steps over the brace.
    fn escaped_brace(body: &str) -> bool {
        let bytes = body.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] == b'\\' {
                if matches!(bytes.get(at + 1), Some(b'{' | b'}')) {
                    return true;
                }
                at += 2;
            } else {
                at += 1;
            }
        }
        false
    }

    /// The mark text of `prefix` (the `text` of its row).
    fn prefix_mark(prefix: &Prefix) -> &'static str {
        match prefix {
            Prefix::Quote => "'",
            Prefix::Quasiquote => "`",
            Prefix::Unquote => "~",
            Prefix::UnquoteSplice => "~@",
            Prefix::Unpack => "#*",
            Prefix::UnpackMapping => "#**",
        }
    }

    /// A walker with no rows and no refusal yet.
    fn new(lines: &'w Lines<'src>, mode: Mode) -> Self {
        Walker { lines, rows: Vec::new(), refusal: None, mode }
    }

    /// The source being walked.
    fn src(&self) -> &'src str {
        self.lines.src
    }

    /// Records `detail` as the refusal unless an earlier one wins over it ([`RefusalDetail::after`] — the first kept place is the one [`explain_refusal`] answers).
    fn note(&mut self, detail: RefusalDetail) {
        self.refusal = Some(detail.after(self.refusal));
    }

    /// Records that Hy might read the place at byte `at` differently, for `why`.
    fn unsure(&mut self, at: usize, why: &'static str) {
        self.note(RefusalDetail::Issues { why, at });
    }

    /// Pushes the rows of `forms` (the items of a sequence or the top level) and answers how many were rows, checking each `#_` form and leaving it out.
    fn items(&mut self, forms: &[Form]) -> usize {
        let mut count = 0;
        for form in forms {
            if matches!(form.node, Node::Discarded) {
                self.discarded(form);
            } else if self.row(form) {
                count += 1;
            }
        }
        count
    }

    /// Pushes the rows of the one form a mark or an annotation takes and answers whether it was a row, recording a `#_` form there as a place Hy reads on to the
    /// next form, which the tree does not show.
    fn child(&mut self, form: &Form) -> bool {
        if matches!(form.node, Node::Discarded) {
            self.unsure(form.span.start, "a mark or an annotation takes a #_ form");
            return false;
        }
        self.row(form)
    }

    /// Answers that no row was pushed for the mark or the annotation at byte `parent` that has no form to take, recording the place.
    fn missing_child(&mut self, parent: usize) -> bool {
        self.unsure(parent, "a mark or an annotation has no form to take");
        false
    }

    /// Records the refusal a `#_` form earns against what Hy needs of it, keeping none of its rows.
    ///
    /// Hy needs `_` to end the tag (`#_x` is the undefined reader macro `#_x`) and a form to follow (not another `#_`, which Hy reads through). The form itself must be
    /// one Hy reads without error, so a walker of its own walks it with the strict checks.
    fn discarded(&mut self, form: &Form) {
        let at = form.span.start;
        let src = self.src();
        let after = at + 2;
        if after < form.span.end && !Self::ends_ident(src.as_bytes()[after]) {
            return self.unsure(at, "the tag of a #_ is longer than #_");
        }
        let Some(inner) = Reader::new(src, after, form.span.end).read_form() else { return self.unsure(at, "a #_ with no form after it") };
        if matches!(inner.node, Node::Discarded) {
            return self.unsure(at, "a #_ followed by a #_");
        }
        let mut check = Walker::new(self.lines, Mode::CheckDiscard);
        check.row(&inner);
        if let Some(detail) = check.refusal {
            self.note(detail);
        }
    }

    /// Records the spot where Hy would read the unpack mark `#*` or `#**` of `prefix` (starting at byte `start`) as a longer tag: Hy reads the whole identifier after the `#`,
    /// so `#*x` is the undefined reader macro `#*x` where the Rust reader reads `#*` and `x`.
    fn check_unpack_tag(&mut self, prefix: &Prefix, start: usize) {
        let unpack = match prefix {
            Prefix::Unpack | Prefix::UnpackMapping => true,
            Prefix::Quote | Prefix::Quasiquote | Prefix::Unquote | Prefix::UnquoteSplice => false,
        };
        if let (true, Some(next)) = (unpack, self.src().as_bytes().get(start + Self::prefix_mark(prefix).len())) {
            if !Self::ends_ident(*next) {
                self.unsure(start, "an unpack tag longer than #* or #**");
            }
        }
    }

    /// Pushes the rows of `form` (itself first, then what is below it) and answers whether it was a row, recording the refusal for each place Hy might read differently
    /// and for a reader macro (which is no row).
    fn row(&mut self, form: &Form) -> bool {
        let start = form.span.start;
        let src = self.src();
        let text = &src[start..form.span.end];
        let mut row = Row { kind: Kind::Identifier, span: self.lines.span(start, form.span.end), text: "", child_count: 0 };
        match &form.node {
            Node::Seq { delim, items } => {
                row.kind = match delim {
                    Delim::Paren => Kind::Expr,
                    Delim::Bracket => Kind::List,
                    Delim::Brace => Kind::Dict,
                    Delim::Tuple => Kind::Tuple,
                    Delim::Set => Kind::Set,
                };
                let at = self.rows.len();
                self.rows.push(row);
                let count = self.items(items);
                self.rows[at].child_count = count;
            }
            Node::Symbol | Node::Number => {
                // Hy ends an identifier at `'`, backquote and `~` too, and reads an identifier followed by `"` as a string with that prefix (an error unless it is one).
                // The Rust reader's own prefixes (`f`, `r`, `b`) are read as strings, so an identifier still followed by `"` is none of them.
                // A bare `:` is Hy's empty keyword (`(: x T)` is a keyword head); it ends where the Rust reader ends it, and a string right after it is a separate form.
                if text == ":" {
                    row.kind = Kind::Keyword;
                } else {
                    if text.contains(['\'', '`', '~']) {
                        self.unsure(start, "a quote, backquote or ~ inside an identifier (Hy ends the identifier there)");
                    }
                    if src.as_bytes().get(form.span.end) == Some(&b'"') {
                        self.unsure(start, "an identifier right before a string quote that is not a prefix Hy takes");
                    }
                    if self.mode == Mode::CheckDiscard && Self::dotted(text) {
                        self.unsure(start, "a dotted identifier inside a #_ form");
                    }
                }
                row.text = text;
                self.rows.push(row);
            }
            Node::Keyword => {
                // Hy refuses a keyword with a dot (an attribute of a keyword), and ends it at `'`, backquote and `~`.
                if text.contains(['.', '\'', '`', '~']) {
                    self.unsure(start, "a keyword Hy refuses");
                }
                row.kind = Kind::Keyword;
                row.text = text;
                self.rows.push(row);
            }
            Node::Str { kind, body } => {
                self.check_string(form, *kind, body.start, body.end);
                row.kind = Kind::String;
                row.text = text;
                self.rows.push(row);
            }
            Node::Prefixed { prefix, inner } => {
                self.check_unpack_tag(prefix, start);
                row.kind = Kind::Prefix;
                row.text = Self::prefix_mark(prefix);
                let at = self.rows.len();
                self.rows.push(row);
                let count = usize::from(match inner.as_deref() { Some(form) => self.child(form), None => self.missing_child(start) });
                self.rows[at].child_count = count;
            }
            Node::Annotated { annotation, target } => {
                if let Some(next) = src.as_bytes().get(start + 2) {
                    if !Self::ends_ident(*next) {
                        self.unsure(start, "an annotation tag longer than #^");
                    }
                }
                row.kind = Kind::Annotate;
                let at = self.rows.len();
                self.rows.push(row);
                let count = usize::from(match annotation.as_deref() { Some(form) => self.child(form), None => self.missing_child(start) })
                    + usize::from(match target.as_deref() { Some(form) => self.child(form), None => self.missing_child(start) });
                self.rows[at].child_count = count;
            }
            Node::Tagged { .. } => {
                self.note(RefusalDetail::Tagged { at: start });
                return false;
            }
            Node::Discarded => {
                self.unsure(start, "a #_ form where Hy reads through it");
                return false;
            }
        }
        true
    }

    /// Records the refusal for each place where the Rust reader reads the string `form` and Hy might read it differently.
    ///
    /// The prefix must be one Hy takes (the Rust reader matches without case). An f-string's replacement fields hold a Hy form that Hy reads with its own reader, so a comment
    /// or a backslash in one, or an escaped brace, could end the string at another place. Inside a `#_` form a string Hy would refuse (a bad escape, bytes that are not ASCII)
    /// is not read at all.
    fn check_string(&mut self, form: &Form, kind: StrKind, body_start: usize, body_end: usize) {
        let src = self.src();
        let start = form.span.start;
        let quote_at = body_start.saturating_sub(1);
        let prefix = &src[start..quote_at.max(start)];
        match kind {
            StrKind::Plain if !prefix.is_empty() => self.unsure(start, "a string prefix Hy does not take"),
            StrKind::Format if !matches!(prefix, "f" | "fr" | "rf") => self.unsure(start, "a string prefix Hy does not take"),
            StrKind::Raw if prefix != "r" => self.unsure(start, "a string prefix Hy does not take"),
            StrKind::Bytes if !matches!(prefix, "b" | "br" | "rb") => self.unsure(start, "a string prefix Hy does not take"),
            StrKind::Plain | StrKind::Format | StrKind::Raw | StrKind::Bytes | StrKind::Bracket | StrKind::FormatBracket => {}
        }
        let body = &src[body_start..body_end];
        let format = match kind {
            StrKind::Format => true,
            StrKind::FormatBracket => true,
            StrKind::Plain | StrKind::Raw | StrKind::Bytes | StrKind::Bracket => false,
        };
        if format {
            if kind == StrKind::Format && Self::escaped_brace(body) {
                self.unsure(start, "an f-string with an escaped brace");
            }
            if Reader::format_fields(src, body_start, body_end).into_iter().any(|(from, to)| src[from..to].contains([';', '\\'])) {
                self.unsure(start, "an f-string field with a ; or a backslash");
            }
        }
        if self.mode == Mode::CheckDiscard && (format || kind == StrKind::Bytes || (kind != StrKind::Raw && kind != StrKind::Bracket && body.contains('\\'))) {
            self.unsure(start, "a string Hy would refuse inside a #_ form");
        }
    }
}

#[cfg(feature = "python")]
mod python {
    use super::{read_rows, Kind};
    use pyo3::prelude::*;
    use pyo3::types::{PyList, PyString};

    /// Reads Hy source: `(reason, rows)`.
    ///
    /// `reason` is `""` when the source was read, and `"issues"` or `"tagged"` when it was not (`rows` is then empty and the caller reads the source with `hy.reader`).
    /// A row is `(kind, start_line, start_column, end_line, end_column, text, child_count)`, in pre-order (a form comes before the forms below it, which follow it in
    /// source order). Positions are Hy's: 1-based, the end included. `kind` is one of `expr`, `list`, `dict`, `tuple`, `set`, `identifier`, `keyword`, `string`, `prefix`,
    /// `annotate`. `text` is the source text of an identifier, keyword or string, the mark of a prefix, and `""` for the others. A `#_` form is not a row.
    #[pyfunction]
    pub(super) fn read_forms<'py>(py: Python<'py>, source: &str) -> PyResult<(&'static str, Bound<'py, PyList>)> {
        // The reading needs no Python object: let other threads run meanwhile (the module is free-threaded, but a GIL build gains too).
        let result = py.detach(|| read_rows(source));
        match result {
            Err(refusal) => Ok((refusal.reason(), PyList::empty(py))),
            Ok(rows) => {
                let kinds: Vec<Bound<'py, PyString>> = Kind::NAMES.iter().map(|name| PyString::intern(py, name)).collect();
                let mut tuples = Vec::with_capacity(rows.len());
                for row in &rows {
                    let items = (
                        &kinds[row.kind as usize],
                        row.span.start.line,
                        row.span.start.column,
                        row.span.end.line,
                        row.span.end.column,
                        row.text,
                        row.child_count,
                    );
                    tuples.push(items.into_pyobject(py)?);
                }
                Ok(("", PyList::new(py, tuples)?))
            }
        }
    }
}

/// The version of this crate, from Cargo.toml (the same string the wheel carries).
pub fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The `doeff_hy_reader` module, which holds no state between calls, so a free-threaded interpreter keeps running without the GIL after this import (`gil_used = false`).
#[cfg(feature = "python")]
#[pyo3::pymodule(gil_used = false)]
fn doeff_hy_reader(m: &pyo3::Bound<'_, pyo3::types::PyModule>) -> pyo3::PyResult<()> {
    use pyo3::types::PyModuleMethods;
    m.add_function(pyo3::wrap_pyfunction!(python::read_forms, m)?)?;
    m.add_function(pyo3::wrap_pyfunction!(py_explain_refusal, m)?)?;
    m.add_function(pyo3::wrap_pyfunction!(version, m)?)?;
    Ok(())
}

/// Why `read_forms` does not read `source`: `None` when it does, else `(reason, line, column, what)`. A tool for finding out why a file falls back to `hy.reader`.
#[cfg(feature = "python")]
#[pyo3::pyfunction]
#[pyo3(name = "explain_refusal")]
fn py_explain_refusal(source: &str) -> Option<(&'static str, usize, usize, &'static str)> {
    crate::explain_refusal(source)
}

/// The version string of the native module.
#[cfg(feature = "python")]
#[pyo3::pyfunction]
fn version() -> &'static str {
    crate_version()
}
