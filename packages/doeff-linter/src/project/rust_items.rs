//! The table of the items of a Rust file, read once by the standard parser `syn` (the one place that decides where a function ends, which type an `impl` block is
//! for and which inline `mod` an item sits in — a hand-written token scan used to decide these in several places, each with its own mistakes: a `;` inside a return
//! type `[T; N]` ended a function head early, and an inline `mod` was skipped for functions but read for types).
//!
//! Ranges are byte ranges of the source (from the spans of proc-macro2, feature `span-locations`). `syn` does not expand macros; the code inside a macro call is not
//! an item here.

use std::ops::Range;

/// A function with a body: a free function, a method of an `impl` block or a provided method of a trait. A function inside another function's body is part of that
/// body and is not listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RustFn {
    pub(crate) name: String,
    /// The type the `impl` block is for (`impl T`, `impl Trait for T`, `impl<'a> T<'a>`); None for a free function and for an `impl` whose type is not a path.
    pub(crate) impl_type: Option<String>,
    /// From just after the name to just before the `{` of the body: generics, arguments, return type and `where` clause.
    pub(crate) signature: Range<usize>,
    /// From the `{` to the matching `}` (both included).
    pub(crate) body: Range<usize>,
    /// The innermost inline `mod` the function is in (an index into `RustItems::mods`); None = the top level of the file.
    pub(crate) module: Option<usize>,
}

/// An inline `mod name { … }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RustMod {
    pub(crate) name: String,
    /// From the `mod` keyword to the closing `}`.
    pub(crate) range: Range<usize>,
}

/// The items of one Rust file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RustItems {
    pub(crate) fns: Vec<RustFn>,
    pub(crate) mods: Vec<RustMod>,
}

impl RustItems {
    /// The innermost inline `mod` that contains the byte `at` (None = the top level of the file).
    pub(crate) fn module_at(&self, at: usize) -> Option<usize> {
        self.mods
            .iter()
            .enumerate()
            .filter(|(_, m)| m.range.start <= at && at < m.range.end)
            .min_by_key(|(_, m)| m.range.end - m.range.start)
            .map(|(index, _)| index)
    }
}

/// The items of a Rust source (Err if the source is not Rust the parser can read).
pub(crate) fn rust_items(source: &str) -> Result<RustItems, String> {
    let file = syn::parse_file(source).map_err(|e| format!("cannot read the Rust source: {e}"))?;
    let mut items = RustItems::default();
    collect(&file.items, None, &mut items);
    Ok(items)
}

/// Walks the items of one scope: functions are listed, an inline `mod` opens its own scope.
fn collect(list: &[syn::Item], module: Option<usize>, out: &mut RustItems) {
    for item in list {
        match item {
            syn::Item::Fn(f) => push_fn(&f.sig, &f.block, None, module, out),
            syn::Item::Impl(block) => {
                let target = impl_type_name(&block.self_ty);
                for member in &block.items {
                    if let syn::ImplItem::Fn(f) = member {
                        push_fn(&f.sig, &f.block, target.clone(), module, out);
                    }
                }
            }
            syn::Item::Trait(t) => {
                for member in &t.items {
                    if let syn::TraitItem::Fn(f) = member {
                        if let Some(block) = &f.default {
                            push_fn(&f.sig, block, None, module, out);
                        }
                    }
                }
            }
            syn::Item::Mod(m) => {
                let Some((brace, inner)) = &m.content else { continue };
                let range = m.mod_token.span.byte_range().start..brace.span.close().byte_range().end;
                out.mods.push(RustMod { name: m.ident.to_string(), range });
                let own = out.mods.len() - 1;
                collect(inner, Some(own), out);
            }
            _ => {}
        }
    }
}

/// Adds one function with a body to the table, with the byte ranges of its signature and of its body.
fn push_fn(sig: &syn::Signature, block: &syn::Block, impl_type: Option<String>, module: Option<usize>, out: &mut RustItems) {
    let body = block.brace_token.span.open().byte_range().start..block.brace_token.span.close().byte_range().end;
    let signature = sig.ident.span().byte_range().end..body.start;
    out.fns.push(RustFn { name: sig.ident.to_string(), impl_type, signature, body, module });
}

/// The name of the type an `impl` block is for: the last segment of its path, seen through `&`, `&mut` and parentheses.
pub(crate) fn impl_type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        syn::Type::Reference(r) => impl_type_name(&r.elem),
        syn::Type::Paren(p) => impl_type_name(&p.elem),
        syn::Type::Group(g) => impl_type_name(&g.elem),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_return_type_with_an_array_does_not_end_the_function_head() {
        let source = "fn index<'a>(e: &'a [Entry<'a>]) -> io::Result<[&'a State; 8]> { body }\n";
        let items = rust_items(source).unwrap();
        assert_eq!(items.fns.len(), 1);
        let f = &items.fns[0];
        assert_eq!(f.name, "index");
        assert_eq!(&source[f.signature.clone()], "<'a>(e: &'a [Entry<'a>]) -> io::Result<[&'a State; 8]> ");
        assert_eq!(&source[f.body.clone()], "{ body }");
    }

    #[test]
    fn an_impl_names_its_type_and_a_function_in_a_body_is_not_listed() {
        let source = "impl<'a> Tr for a::Foo<'a> { fn m(&self) { fn inner() {} } }\nimpl Bar for &Baz { fn n(&self) {} }\ntrait T { fn d(&self) {} fn e(&self); }\n";
        let items = rust_items(source).unwrap();
        let seen: Vec<(&str, Option<&str>)> = items.fns.iter().map(|f| (f.name.as_str(), f.impl_type.as_deref())).collect();
        assert_eq!(seen, vec![("m", Some("Foo")), ("n", Some("Baz")), ("d", None)]);
    }

    #[test]
    fn a_function_knows_the_innermost_inline_mod_and_a_position_finds_it() {
        let source = "fn top() {}\nmod a {\n    fn one() {}\n    mod b {\n        struct S;\n        fn two() {}\n    }\n}\nmod outline;\n";
        let items = rust_items(source).unwrap();
        let modules: Vec<(&str, Option<&str>)> =
            items.fns.iter().map(|f| (f.name.as_str(), f.module.map(|m| items.mods[m].name.as_str()))).collect();
        assert_eq!(modules, vec![("top", None), ("one", Some("a")), ("two", Some("b"))]);
        assert_eq!(items.mods.len(), 2);
        let at = |needle: &str| items.module_at(source.find(needle).unwrap()).map(|m| items.mods[m].name.as_str());
        assert_eq!((at("struct S"), at("fn one"), at("fn top")), (Some("b"), Some("a"), None));
    }

    #[test]
    fn a_source_the_parser_cannot_read_is_an_error() {
        assert!(rust_items("fn broken( {").is_err());
    }
}
