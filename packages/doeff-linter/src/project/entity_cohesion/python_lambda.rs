//! Whether a Python expression writes a `lambda`, read from its syntax tree: a string or a comment that holds the word is none.

use ruff_python_ast::visitor::{walk_expr, Visitor};
use ruff_python_ast::Expr;

/// The search for a `lambda` anywhere in an expression.
#[derive(Default)]
struct LambdaFinder {
    found: bool,
}

impl<'a> Visitor<'a> for LambdaFinder {
    /// Notes the `lambda`, or goes into the parts of any other expression.
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(_) => self.found = true,
            other => walk_expr(self, other),
        }
    }
}

/// Whether `expr` writes a `lambda`.
pub(super) fn holds_lambda(expr: &Expr) -> bool {
    let mut finder = LambdaFinder::default();
    finder.visit_expr(expr);
    finder.found
}
