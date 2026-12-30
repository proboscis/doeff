//! The replacement fields of formatted strings.

use ruff_python_ast::{Expr, InterpolatedElement, InterpolatedStringElement};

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
