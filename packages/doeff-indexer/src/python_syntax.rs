//! The one entry to Python syntax: the parser of Ruff (`ruff_python_parser`), which reads the grammar of current Python including PEP 701 f-strings (PEP 701: inside a replacement field
//! of an f-string the quotes can be reused, and backslashes, newlines, and comments can be written).
//!
//! Every reader of Python in the indexer, the linter, the measurements and the effect analyzer gets its syntax tree from here. It is in the indexer because the others already depend on that crate.
//! There is no second parser and no fallback: source that is not Python is an error, and the caller says so.
//!
//! The tree differs from CPython's `ast` in one position: Ruff starts a decorated `def` or `class` at its first decorator, while CPython (since 3.8) starts it at the `def` / `class` keyword.
//! Index lines, findings and suppressions (`# noqa` on the `def` line) are placed by the keyword, so `parse_module` moves the start there.

use std::path::Path;

use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::transformer::{walk_stmt, Transformer};
use ruff_python_ast::{Decorator, Expr, ModModule, PySourceType, Stmt};
use ruff_python_parser::Parsed;
use ruff_text_size::{Ranged, TextRange, TextSize};
use serde::{Deserialize, Serialize};

pub use ruff_python_parser::ParseError;

/// Parses the source of one Python file.
pub fn parse_module(source: &str) -> Result<ModModule, ParseError> {
    ruff_python_parser::parse_module(source).map(from_keywords)
}

/// Why there is no syntax tree of a Python file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unreadable {
    /// The file could not be opened as text (the reason of the operating system or of the decoding).
    NotOpened(String),
    /// The text is not Python (the first syntax error).
    NotPython(String),
}

impl std::fmt::Display for Unreadable {
    /// The words that follow the name of the file in what a run says.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreadable::NotOpened(error) => write!(f, "cannot read: {error}"),
            Unreadable::NotPython(error) => write!(f, "cannot read the Python syntax tree: {error}"),
        }
    }
}

/// The text of the file `path`, or why it cannot be opened.
pub fn text_in(path: &Path) -> Result<String, Unreadable> {
    std::fs::read_to_string(path).map_err(|error| Unreadable::NotOpened(error.to_string()))
}

/// The tree of the Python source `source`, or why there is none.
pub fn module_of(source: &str) -> Result<ModModule, Unreadable> {
    parse_module(source).map_err(|error| Unreadable::NotPython(error.to_string()))
}

/// The tree of the Python file `path`, or why there is none.
pub fn module_in(path: &Path) -> Result<ModModule, Unreadable> {
    module_of(&text_in(path)?)
}

/// A Python file that could not be read, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadFile {
    pub file_path: String,
    pub reason: Unreadable,
}

impl std::fmt::Display for UnreadFile {
    /// The line that tells the file with the reason.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.file_path, self.reason)
    }
}

impl std::error::Error for UnreadFile {}

/// The text of the Python file `path` with its tree, or the file with the reason it cannot be read.
pub fn source_and_module(path: &Path) -> Result<(String, ModModule), UnreadFile> {
    let read = || {
        let source = text_in(path)?;
        let module = module_of(&source)?;
        Ok((source, module))
    };
    read().map_err(|reason| UnreadFile { file_path: path.to_string_lossy().into_owned(), reason })
}

/// The tokens of one Python file with its tree or the first syntax error.
/// A reader of tokens does not run the lexer a second time, and a file that is not Python still has tokens (the parser reads on past an error).
pub fn parse_with_tokens(source: &str) -> (Tokens, Result<ModModule, ParseError>) {
    let parsed = ruff_python_parser::parse_unchecked_source(source, PySourceType::Python);
    let tokens = parsed.tokens().clone();
    let error = parsed.errors().first().cloned();
    (tokens, error.map_or_else(|| Ok(from_keywords(parsed)), Err))
}

/// The tree of a parse, with every decorated definition starting at its keyword.
fn from_keywords(parsed: Parsed<ModModule>) -> ModModule {
    let keywords = parsed
        .tokens()
        .iter()
        .filter(|token| matches!(token.kind(), TokenKind::Def | TokenKind::Async | TokenKind::Class))
        .map(Ranged::start)
        .collect();
    let mut module = parsed.into_syntax();
    KeywordStarts { keywords }.visit_body(&mut module.body);
    module
}

/// Moves the start of every decorated definition from its first decorator to its keyword.
struct KeywordStarts {
    /// Where the `def`, `async`, and `class` keywords of the file start, in ascending order.
    keywords: Vec<TextSize>,
}

impl KeywordStarts {
    /// The range from the first keyword after the last decorator (only comments and line breaks can stand between the two).
    fn from_keyword(&self, range: TextRange, decorators: &[Decorator]) -> TextRange {
        decorators
            .last()
            .and_then(|last| self.keywords.get(self.keywords.partition_point(|start| *start < last.end())))
            .map_or(range, |start| TextRange::new(*start, range.end()))
    }
}

impl Transformer for KeywordStarts {
    /// Moves the start of a decorated definition and of every definition inside the statement.
    fn visit_stmt(&self, stmt: &mut Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => def.range = self.from_keyword(def.range, &def.decorator_list),
            Stmt::ClassDef(class) => class.range = self.from_keyword(class.range, &class.decorator_list),
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    /// Leaves an expression as it is, since no expression holds a definition.
    fn visit_expr(&self, _expr: &mut Expr) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruff_python_ast::visitor::{self, Visitor};

    /// Where every statement starts, in the order they are written.
    struct Statements(Vec<TextSize>);

    impl<'a> Visitor<'a> for Statements {
        fn visit_stmt(&mut self, stmt: &'a Stmt) {
            self.0.push(stmt.start());
            visitor::walk_stmt(self, stmt);
        }
    }

    fn starts(source: &str) -> Vec<&str> {
        let module = parse_module(source).unwrap();
        let mut statements = Statements(Vec::new());
        statements.visit_body(&module.body);
        statements.0.into_iter().map(|start| &source[start.to_usize()..]).map(|text| text.lines().next().unwrap_or("")).collect()
    }

    #[test]
    fn a_decorated_definition_starts_at_its_keyword() {
        let source = "@a\n# def not_this():\n@b(lambda: 1)  # note\n\nclass C:\n    @(\n        c\n    )\n    async   def m(self): pass\n    def n(self): pass\n";
        assert_eq!(starts(source), vec!["class C:", "async   def m(self): pass", "pass", "def n(self): pass", "pass"]);
    }

    #[test]
    fn source_that_is_not_python_is_an_error_with_its_tokens() {
        assert!(parse_module("x = (\n").is_err());
        let (tokens, parsed) = parse_with_tokens("name = = 1\n");
        assert!(parsed.is_err());
        assert!(tokens.iter().any(|token| token.kind() == TokenKind::Identifier));
    }
}
