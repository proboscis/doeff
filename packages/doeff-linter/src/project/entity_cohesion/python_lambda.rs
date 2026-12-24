//! Whether a Python expression writes a `lambda`, read from its syntax tree: a string or a comment that holds the word is none.

use rustpython_ast::{Comprehension, Expr, ExprLambda, Keyword, Visitor};

/// The search for a `lambda` anywhere in an expression.
#[derive(Default)]
struct LambdaFinder {
    found: bool,
}

impl Visitor for LambdaFinder {
    /// Notes the `lambda`.
    fn visit_expr_lambda(&mut self, _: ExprLambda) {
        self.found = true;
    }

    /// Goes into the value of a keyword argument, where the crate's own visit stops.
    fn visit_keyword(&mut self, node: Keyword) {
        self.visit_expr(node.value);
    }

    /// Goes into the source and the tests of a comprehension, where the crate's own visit stops.
    fn visit_comprehension(&mut self, node: Comprehension) {
        self.visit_expr(node.iter);
        node.ifs.into_iter().for_each(|test| self.visit_expr(test));
    }
}

/// Whether `expr` writes a `lambda`.
pub(super) fn holds_lambda(expr: &Expr) -> bool {
    let mut finder = LambdaFinder::default();
    finder.visit_expr(expr.clone());
    finder.found
}
