//! The annotations written as strings.

use ruff_python_ast::Expr;

use super::ParseError;

/// The expression that the text of a string annotation (`"list[Row] | None"`) holds.
pub fn parse_annotation(text: &str) -> Result<Expr, ParseError> {
    ruff_python_parser::parse_expression(text).map(|parsed| parsed.into_expr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_that_is_not_one_expression_is_an_error() {
        assert!(parse_annotation("list[Row] | None").is_ok());
        assert!(parse_annotation("a b").is_err());
    }
}
