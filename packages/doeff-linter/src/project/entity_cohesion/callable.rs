//! The fields of a Rust struct that hold a callable: a type parameter bounded by `Fn`, `FnMut`, or `FnOnce` (in the struct's own generics or `where`, or in
//! the generics or `where` of an `impl` of the struct in the same file — the parameters are matched by position), a `dyn Fn…` / `impl Fn…` behind `&`, `Box`,
//! `Arc`, or `Rc`, or a `fn(…)` pointer.
//!
//! k_type* reads them (`types`): a method that only calls the function a field holds (a record of functions, a trait's adapter over closures) does not say how
//! the type's data clusters. Read from the tokens alone (no rustc), so a bound the file does not spell is not seen.

use std::collections::BTreeSet;

use super::super::design_evidence::{tokenize_rust, RecordShape, Token, TokenKind};

const FN_TRAITS: &[&str] = &["Fn", "FnMut", "FnOnce"];
/// The pointers a callable is held behind (`Box<dyn Fn()>`).
const POINTERS: &[&str] = &["Box", "Arc", "Rc", "std::boxed::Box", "std::sync::Arc", "std::rc::Rc"];

/// For each shape of a Rust source (in order), the names of its fields that hold a callable.
pub(crate) fn callable_fields(source: &str, shapes: &[RecordShape]) -> Vec<BTreeSet<String>> {
    let tokens = tokenize_rust(source);
    shapes.iter().map(|shape| of_shape(&tokens, shape)).collect()
}

/// The names of the fields of one shape that hold a callable.
fn of_shape(tokens: &[Token], shape: &RecordShape) -> BTreeSet<String> {
    let Some(name_at) = tokens.iter().position(|t| t.end == shape.end && t.start >= shape.start) else { return BTreeSet::new() };
    let params = struct_params(tokens, name_at);
    let mut bounded = fn_bounded_header(tokens, name_at);
    for i in (0..tokens.len()).filter(|&i| ident(tokens, i) == Some("impl")) {
        bounded.extend(fn_bounded_by_impl(tokens, i, &shape.name, &params));
    }
    shape.fields.iter().filter(|f| f.type_text.as_deref().is_some_and(|t| callable_type(t, &bounded))).map(|f| f.name.clone()).collect()
}

/// The word of the token at `i` (None when it is not an identifier).
fn ident(tokens: &[Token], i: usize) -> Option<&str> {
    match tokens.get(i).map(|t| &t.kind) {
        Some(TokenKind::Ident(name)) => Some(name.as_str()),
        _ => None,
    }
}

/// Whether the token at `i` is the punctuation `c`.
fn punct(tokens: &[Token], i: usize, c: char) -> bool {
    matches!(tokens.get(i).map(|t| &t.kind), Some(TokenKind::Punct(p)) if *p == c)
}

/// How a token moves the nesting depth (`<`, `(`, `[` open; `>` — not the one of `->` — `)`, `]` close).
fn step(tokens: &[Token], i: usize) -> i32 {
    match tokens.get(i).map(|t| &t.kind) {
        Some(TokenKind::Punct('<' | '(' | '[')) => 1,
        Some(TokenKind::Punct('>')) if !punct(tokens, i.wrapping_sub(1), '-') => -1,
        Some(TokenKind::Punct(')' | ']')) => -1,
        _ => 0,
    }
}

/// The index of the token closing the `<` at `open`.
fn close_angle(tokens: &[Token], open: usize) -> usize {
    let mut depth = 0;
    for j in open..tokens.len() {
        depth += step(tokens, j);
        if depth == 0 {
            return j;
        }
    }
    tokens.len()
}

/// The ranges of `[from, to)` between its commas at depth 0.
fn clauses(tokens: &[Token], from: usize, to: usize) -> Vec<(usize, usize)> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0, from);
    for j in from..to {
        if depth == 0 && punct(tokens, j, ',') {
            out.push((start, j));
            start = j + 1;
        }
        depth += step(tokens, j);
    }
    if start < to {
        out.push((start, to));
    }
    out
}

/// The names of `[from, to)` (a generics list or a `where` clause) bounded by a `Fn` trait at the top of their bound (`T: Fn(&A) -> B + Send`,
/// `T: for<'a> Fn(&'a A)`; not `T: Into<Box<dyn Fn()>>`).
fn fn_bounded(tokens: &[Token], from: usize, to: usize) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (a, b) in clauses(tokens, from, to) {
        let Some(name) = ident(tokens, a) else { continue };
        if !punct(tokens, a + 1, ':') || punct(tokens, a + 2, ':') {
            continue;
        }
        let mut depth = 0;
        for j in a + 2..b {
            if depth == 0 && ident(tokens, j).is_some_and(|w| FN_TRAITS.contains(&w)) {
                out.insert(name.to_string());
                break;
            }
            depth += step(tokens, j);
        }
    }
    out
}

/// The generic parameters of the struct named at `name_at`, in order (a lifetime or a `const` parameter keeps its place as None).
fn struct_params(tokens: &[Token], name_at: usize) -> Vec<Option<String>> {
    if !punct(tokens, name_at + 1, '<') {
        return Vec::new();
    }
    let close = close_angle(tokens, name_at + 1);
    clauses(tokens, name_at + 2, close).into_iter().map(|(a, _)| ident(tokens, a).filter(|w| *w != "const").map(str::to_string)).collect()
}

/// The parameters the struct's own header bounds by a `Fn` trait: in its generics and its `where` clause (up to its `{`, `(`, or `;`).
fn fn_bounded_header(tokens: &[Token], name_at: usize) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut j = name_at + 1;
    if punct(tokens, j, '<') {
        let close = close_angle(tokens, j);
        out.extend(fn_bounded(tokens, j + 1, close));
        j = close + 1;
    }
    if ident(tokens, j) == Some("where") {
        let mut end = j + 1;
        let mut depth = 0;
        while end < tokens.len() && !(depth == 0 && (punct(tokens, end, '{') || punct(tokens, end, ';'))) {
            depth += step(tokens, end);
            end += 1;
        }
        out.extend(fn_bounded(tokens, j + 1, end));
    }
    out
}

/// The struct parameters an `impl` at `at` of the struct `name` bounds by a `Fn` trait.
///
/// The impl's arguments for the struct (`for Alone<N, D, T, P, W>`) are matched to the struct's parameters by position. An argument that is a parameter of
/// the impl bounded by `Fn` in its generics or `where` makes the struct's parameter at that place callable.
fn fn_bounded_by_impl(tokens: &[Token], at: usize, name: &str, params: &[Option<String>]) -> BTreeSet<String> {
    let mut bounded = BTreeSet::new();
    let mut j = at + 1;
    if punct(tokens, j, '<') {
        let close = close_angle(tokens, j);
        bounded.extend(fn_bounded(tokens, j + 1, close));
        j = close + 1;
    }
    let (mut depth, mut target, mut where_at) = (0, None, None);
    while j < tokens.len() && !(depth == 0 && (punct(tokens, j, '{') || punct(tokens, j, ';'))) {
        if depth == 0 && ident(tokens, j) == Some("where") {
            where_at = Some(j);
        }
        if depth == 0 && where_at.is_none() && ident(tokens, j) == Some(name) && punct(tokens, j + 1, '<') {
            target = Some(j + 1);
        }
        depth += step(tokens, j);
        j += 1;
    }
    if let Some(w) = where_at {
        bounded.extend(fn_bounded(tokens, w + 1, j));
    }
    let Some(open) = target else { return BTreeSet::new() };
    let args = clauses(tokens, open + 1, close_angle(tokens, open));
    args.iter()
        .zip(params)
        .filter(|((a, b), _)| b - a == 1 && ident(tokens, *a).is_some_and(|w| bounded.contains(w)))
        .filter_map(|(_, p)| p.clone())
        .collect()
}

/// Whether a field's type (as spelled) is a callable: one of `bounded` (a type parameter bounded by `Fn`), `dyn Fn…` / `impl Fn…` behind `&` or a pointer,
/// or a `fn(…)` pointer.
fn callable_type(text: &str, bounded: &BTreeSet<String>) -> bool {
    let mut t = text.trim();
    loop {
        if let Some(rest) = t.strip_prefix('&') {
            t = rest.trim_start();
            if t.starts_with('\'') {
                t = t.split_once(' ').map_or("", |(_, r)| r).trim_start();
            }
            t = t.strip_prefix("mut ").unwrap_or(t).trim_start();
            continue;
        }
        let inner = POINTERS.iter().find_map(|p| t.strip_prefix(p).and_then(|r| r.strip_prefix('<')).and_then(|r| r.strip_suffix('>')));
        match inner {
            Some(inner) => t = inner.trim(),
            None => break,
        }
    }
    if bounded.contains(t) {
        return true;
    }
    let bare = t.strip_prefix("unsafe ").unwrap_or(t);
    if bare.starts_with("fn(") || bare.starts_with("fn (") || bare.starts_with("extern ") {
        return true;
    }
    let Some(traits) = t.strip_prefix("dyn ").or_else(|| t.strip_prefix("impl ")) else { return false };
    traits.split('+').map(str::trim).any(|piece| {
        let piece = piece.strip_prefix("for<").and_then(|r| r.split_once('>')).map_or(piece, |(_, r)| r.trim_start());
        FN_TRAITS.iter().any(|f| piece.strip_prefix(f).is_some_and(|r| r.starts_with('(') || r.starts_with(" (")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::design_evidence::rust_record_shapes;

    fn callable(source: &str) -> Vec<BTreeSet<String>> {
        callable_fields(source, &rust_record_shapes(source).expect("a Rust source"))
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_parameter_bounded_by_fn_in_an_impl_is_matched_to_the_struct_by_position() {
        let source = "struct S<N, T, P> { kind: &'static str, toward: T, apart: P, of: PhantomData<fn() -> N> }\n\
                      impl<C, X, Y, Z> Tr<C> for S<X, Y, Z> where Y: Fn(&A) -> Result<B, E>, Z: FnMut(&C) { }\n";
        assert_eq!(callable(source), vec![set(&["apart", "toward"])]);
    }

    #[test]
    fn the_struct_header_dyn_fn_and_fn_pointers_are_callable_and_data_is_not() {
        let source = "struct S<F: Fn() + Send, G: for<'a> FnOnce(&'a u8)> { f: F, g: G, h: Box<dyn Fn(u8) -> Vec<u8> + Send>, \
                      p: fn(u8) -> u8, r: &'a dyn FnMut(), n: Vec<u8>, i: Box<dyn Into<u8>>, o: Option<F> }\n";
        assert_eq!(callable(source), vec![set(&["f", "g", "h", "p", "r"])]);
    }

    #[test]
    fn a_bound_nested_in_another_type_is_not_a_fn_bound() {
        let source = "struct S<T> { t: T }\nimpl<T: Into<Box<dyn Fn()>>> S<T> { }\n";
        assert_eq!(callable(source), vec![BTreeSet::new()]);
    }
}
