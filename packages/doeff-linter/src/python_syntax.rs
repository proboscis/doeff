//! The one entry to Python syntax: the parser of Ruff (`ruff_python_parser`), which reads the grammar of current Python including PEP 701 f-strings (PEP 701: inside a replacement field
//! of an f-string the quotes can be reused, and backslashes, newlines, and comments can be written).
//!
//! Every rule and measurement gets its syntax tree from `parse_module`. There is no second parser and no fallback: source that is not Python is a `ParseError`, and the caller says so.
//!
//! The tree differs from CPython's `ast` in one position: Ruff starts a decorated `def` or `class` at its first decorator, while CPython (since 3.8) starts it at the `def` / `class` keyword.
//! Findings and suppressions (`# noqa` on the `def` line) are placed by the keyword, so `parse_module` moves the start there.

use std::iter::successors;

use ruff_python_ast::token::{TokenKind, Tokens};
use ruff_python_ast::visitor::transformer::{walk_stmt, Transformer};
use ruff_python_ast::{Decorator, ElifElseClause, Expr, InterpolatedElement, InterpolatedStringElement, ModModule, PySourceType, Stmt, StmtFunctionDef, StmtIf};
use ruff_python_parser::Parsed;
use ruff_text_size::{Ranged, TextRange, TextSize};

pub use ruff_python_parser::ParseError;

/// Parses the source of one Python file.
pub fn parse_module(source: &str) -> Result<ModModule, ParseError> {
    ruff_python_parser::parse_module(source).map(from_keywords)
}

/// Parses the source of one Python file, and gives the tokens the parser read it from as well, so that a reader of tokens does not run the lexer a second time.
/// Tokens are there for a file that is not Python too (the parser reads on past an error).
pub fn parse_with_tokens(source: &str) -> (Tokens, Result<ModModule, ParseError>) {
    let parsed = ruff_python_parser::parse_unchecked_source(source, PySourceType::Python);
    let tokens = parsed.tokens().clone();
    let error = parsed.errors().first().cloned();
    (tokens, error.map_or_else(|| Ok(from_keywords(parsed)), Err))
}

/// Parses one expression (an annotation written as a string).
pub fn parse_expression(source: &str) -> Result<Expr, ParseError> {
    ruff_python_parser::parse_expression(source).map(|parsed| parsed.into_expr())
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
    fn visit_stmt(&self, stmt: &mut Stmt) {
        match stmt {
            Stmt::FunctionDef(def) => def.range = self.from_keyword(def.range, &def.decorator_list),
            Stmt::ClassDef(class) => class.range = self.from_keyword(class.range, &class.decorator_list),
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    /// Definitions are statements, and no expression holds a statement.
    fn visit_expr(&self, _expr: &mut Expr) {}
}

/// The `def` statement a rule about plain functions looks at (an `async def` is not one).
pub fn plain_def(stmt: &Stmt) -> Option<&StmtFunctionDef> {
    match stmt {
        Stmt::FunctionDef(def) if !def.is_async => Some(def),
        _ => None,
    }
}

/// The statements that run when the test of the `if` fails: the bodies of its `elif` and `else` clauses, in the order written.
pub fn else_statements(if_stmt: &StmtIf) -> impl Iterator<Item = &Stmt> {
    if_stmt.elif_else_clauses.iter().flat_map(|clause| &clause.body)
}

/// The tests of the `elif` clauses, in the order written.
pub fn elif_tests(if_stmt: &StmtIf) -> impl Iterator<Item = &Expr> {
    if_stmt.elif_else_clauses.iter().filter_map(|clause| clause.test.as_ref())
}

/// An `if` or `elif` seen as one two-way branch: its test, the statements when it holds, and the clauses tried when it does not (CPython's `If.orelse`).
#[derive(Clone, Copy)]
pub struct Branch<'a> {
    pub range: TextRange,
    pub test: &'a Expr,
    pub body: &'a [Stmt],
    rest: &'a [ElifElseClause],
}

/// What a branch does when its test fails.
#[derive(Clone, Copy)]
pub enum Otherwise<'a> {
    /// An `elif`: the next two-way branch.
    Elif(Branch<'a>),
    /// The statements of `else` (empty when there is no `else`).
    Else(&'a [Stmt]),
}

impl<'a> Branch<'a> {
    pub fn of(if_stmt: &'a StmtIf) -> Self {
        Self { range: if_stmt.range, test: &if_stmt.test, body: &if_stmt.body, rest: &if_stmt.elif_else_clauses }
    }

    pub fn otherwise(self) -> Otherwise<'a> {
        match self.rest {
            [] => Otherwise::Else(&[]),
            [clause, rest @ ..] => match &clause.test {
                Some(test) => {
                    Otherwise::Elif(Branch { range: TextRange::new(clause.start(), self.range.end()), test, body: &clause.body, rest })
                }
                None => Otherwise::Else(&clause.body),
            },
        }
    }

    /// This branch and every `elif` after it, in the order written.
    pub fn chain(self) -> impl Iterator<Item = Branch<'a>> {
        successors(Some(self), |branch| match branch.otherwise() {
            Otherwise::Elif(next) => Some(next),
            Otherwise::Else(_) => None,
        })
    }
}

/// The replacement fields of an f-string or a t-string (`{…}` written directly in it; the fields inside a format spec belong to the field with that spec). Any other expression has none.
pub fn fields(expr: &Expr) -> impl Iterator<Item = &InterpolatedElement> {
    let formatted = expr.as_f_string_expr().into_iter().flat_map(|string| string.value.elements());
    let template = expr.as_t_string_expr().into_iter().flat_map(|string| string.value.elements());
    fields_of(formatted.chain(template))
}

/// The replacement fields among the elements of an f-string, a t-string, or a format spec.
pub fn fields_of<'a>(elements: impl IntoIterator<Item = &'a InterpolatedStringElement>) -> impl Iterator<Item = &'a InterpolatedElement> {
    elements.into_iter().filter_map(|element| match element {
        InterpolatedStringElement::Interpolation(field) => Some(field),
        InterpolatedStringElement::Literal(_) => None,
    })
}

/// The value of a string literal (the joined value when literals are concatenated by juxtaposition).
pub fn string_value(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::StringLiteral(literal) => Some(literal.value.to_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(source: &str) -> Vec<&str> {
        let module = parse_module(source).unwrap();
        let mut found = Vec::new();
        crate::utils::each_statement(&module.body, &mut |stmt| found.push(&source[stmt.start().to_usize()..]));
        found.into_iter().map(|text| text.lines().next().unwrap_or("")).collect()
    }

    #[test]
    fn a_decorated_definition_starts_at_its_keyword() {
        let source = "@a\n# def not_this():\n@b(lambda: 1)  # note\n\nclass C:\n    @(\n        c\n    )\n    async   def m(self): pass\n    def n(self): pass\n";
        assert_eq!(starts(source), vec!["class C:", "async   def m(self): pass", "pass", "def n(self): pass", "pass"]);
    }

    #[test]
    fn an_elif_is_a_branch_inside_the_one_before_it() {
        let source = "if a:\n    1\nelif b:\n    2\nelse:\n    3\n";
        let module = parse_module(source).unwrap();
        let first = Branch::of(module.body[0].as_if_stmt().unwrap());
        let Otherwise::Elif(second) = first.otherwise() else { panic!("the `elif` is missing") };
        assert_eq!(&source[second.range.start().to_usize()..second.range.end().to_usize()], "elif b:\n    2\nelse:\n    3");
        assert!(matches!(second.otherwise(), Otherwise::Else([_])));
        assert_eq!(first.chain().count(), 2);
    }

    #[test]
    fn source_that_is_not_python_is_an_error_with_its_tokens() {
        assert!(parse_module("x = (\n").is_err());
        assert!(parse_expression("a b").is_err());
        let (tokens, parsed) = parse_with_tokens("name = = 1\n");
        assert!(parsed.is_err());
        assert!(tokens.iter().any(|token| token.kind() == TokenKind::Identifier));
    }
}
