//! The values of string literals.

use ruff_python_ast::Expr;

/// The value of a string literal (joined when literals are concatenated by juxtaposition).
pub fn string_value(expr: &Expr) -> Option<&str> {
    expr.as_string_literal_expr().map(|literal| literal.value.to_str())
}
