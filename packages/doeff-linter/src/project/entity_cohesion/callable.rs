//! The fields of the Rust structs of a file that hold a callable, read by the standard parser `syn`.
//!
//! A field holds a callable when its type is a type parameter bounded by `Fn`, `FnMut`, or `FnOnce` (in the struct's own generics or `where`, or in the
//! generics or `where` of an `impl` of the struct in the same file — the impl's arguments are matched to the struct's parameters by position), a `dyn Fn…` /
//! `impl Fn…` behind `&`, `Box`, `Arc`, or `Rc`, or a `fn(…)` pointer. k_type* reads them (`types`): a method that only calls the function a field holds (a
//! record of functions, a trait's adapter over closures) does not say how the type's data clusters. Which type an `impl` is for is `rust_items`' reading.

use std::collections::{BTreeMap, BTreeSet};

use super::super::rust_items::impl_type_name;

const FN_TRAITS: &[&str] = &["Fn", "FnMut", "FnOnce"];
/// The pointers a callable is held behind (`Box<dyn Fn()>`).
const POINTERS: &[&str] = &["Box", "Arc", "Rc"];

/// The names of the fields that hold a callable, by struct name (Err if the source is not Rust the parser can read).
pub(crate) fn callable_fields(source: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("cannot read the Rust source: {e}"))?;
    let (mut structs, mut impls) = (Vec::new(), Vec::new());
    collect(&file.items, &mut structs, &mut impls);
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for s in structs {
        let mut bounded = fn_bounded(&s.generics);
        for block in impls.iter().filter(|b| impl_type_name(&b.self_ty).as_deref() == Some(&s.ident.to_string())) {
            bounded.extend(bounded_by_impl(&s.generics, block));
        }
        let fields = s.fields.iter().enumerate().filter(|(_, f)| callable_type(&f.ty, &bounded));
        let names = fields.map(|(i, f)| f.ident.as_ref().map_or_else(|| i.to_string(), ToString::to_string));
        out.entry(s.ident.to_string()).or_default().extend(names);
    }
    Ok(out)
}

/// Gathers the structs and the `impl` blocks of one scope and of the inline `mod`s in it.
fn collect<'a>(items: &'a [syn::Item], structs: &mut Vec<&'a syn::ItemStruct>, impls: &mut Vec<&'a syn::ItemImpl>) {
    for item in items {
        match item {
            syn::Item::Struct(s) => structs.push(s),
            syn::Item::Impl(block) => impls.push(block),
            syn::Item::Mod(syn::ItemMod { content: Some((_, inner)), .. }) => collect(inner, structs, impls),
            _ => {}
        }
    }
}

/// Whether a bound is a `Fn`, `FnMut`, or `FnOnce` trait (`Fn(&A) -> B`, `for<'a> FnOnce(&'a A)`).
fn is_fn_bound(bound: &syn::TypeParamBound) -> bool {
    matches!(bound, syn::TypeParamBound::Trait(t) if t.path.segments.last().is_some_and(|s| FN_TRAITS.contains(&s.ident.to_string().as_str())))
}

/// The type parameters that generics bound by a `Fn` trait, in the parameter list or the `where` clause (`where T: Fn()`).
fn fn_bounded(generics: &syn::Generics) -> BTreeSet<String> {
    let inline = generics.type_params().filter(|p| p.bounds.iter().any(is_fn_bound)).map(|p| p.ident.to_string());
    let predicates = generics.where_clause.iter().flat_map(|w| w.predicates.iter());
    let in_where = predicates.filter_map(|p| match p {
        syn::WherePredicate::Type(t) if t.bounds.iter().any(is_fn_bound) => bare_name(&t.bounded_ty),
        _ => None,
    });
    inline.chain(in_where).collect()
}

/// The name of a type that is one bare identifier (`T`), None for any other type.
fn bare_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(p) if p.qself.is_none() => p.path.get_ident().map(ToString::to_string),
        _ => None,
    }
}

/// The struct's parameters an `impl` of it bounds by a `Fn` trait.
///
/// The impl's arguments for the struct (`for Alone<N, D, T, P, W>`) are matched to the struct's parameters by position (lifetimes and constants keep their
/// places). An argument that is a type parameter the impl bounds by `Fn` makes the struct's parameter at that place callable.
fn bounded_by_impl(own: &syn::Generics, block: &syn::ItemImpl) -> BTreeSet<String> {
    let bounded = fn_bounded(&block.generics);
    let syn::Type::Path(target) = &*block.self_ty else { return BTreeSet::new() };
    let Some(syn::PathArguments::AngleBracketed(args)) = target.path.segments.last().map(|s| &s.arguments) else { return BTreeSet::new() };
    let params = own.params.iter().map(|p| match p {
        syn::GenericParam::Type(t) => Some(t.ident.to_string()),
        _ => None,
    });
    let bound_args = args.args.iter().map(|a| match a {
        syn::GenericArgument::Type(ty) => bare_name(ty).filter(|n| bounded.contains(n)),
        _ => None,
    });
    params.zip(bound_args).filter_map(|(param, arg)| param.filter(|_| arg.is_some())).collect()
}

/// Whether a field's type is a callable: one of `bounded`, a `fn(…)` pointer, or a `dyn Fn…` / `impl Fn…` (seen through `&`, `Box`, `Arc`, `Rc`, parens).
fn callable_type(ty: &syn::Type, bounded: &BTreeSet<String>) -> bool {
    match ty {
        syn::Type::BareFn(_) => true,
        syn::Type::TraitObject(t) => t.bounds.iter().any(is_fn_bound),
        syn::Type::ImplTrait(t) => t.bounds.iter().any(is_fn_bound),
        syn::Type::Reference(r) => callable_type(&r.elem, bounded),
        syn::Type::Paren(p) => callable_type(&p.elem, bounded),
        syn::Type::Group(g) => callable_type(&g.elem, bounded),
        syn::Type::Path(p) => bare_name(ty).is_some_and(|n| bounded.contains(&n)) || pointee(p).is_some_and(|inner| callable_type(inner, bounded)),
        _ => false,
    }
}

/// The type a `Box<T>`, `Arc<T>`, or `Rc<T>` points at (also spelled with its path, `std::sync::Arc<T>`).
fn pointee(p: &syn::TypePath) -> Option<&syn::Type> {
    let last = p.path.segments.last()?;
    if !POINTERS.contains(&last.ident.to_string().as_str()) {
        return None;
    }
    match &last.arguments {
        syn::PathArguments::AngleBracketed(a) => a.args.iter().find_map(|arg| match arg {
            syn::GenericArgument::Type(t) => Some(t),
            _ => None,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn callable(source: &str, name: &str) -> BTreeSet<String> {
        callable_fields(source).expect("a Rust source").remove(name).unwrap_or_default()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_parameter_bounded_by_fn_in_an_impl_is_matched_to_the_struct_by_position() {
        let source = "struct S<'a, N, T, P> { kind: &'a str, toward: T, apart: P, of: PhantomData<fn() -> N> }\n\
                      impl<'b, C, X, Y, Z> Tr<C> for S<'b, X, Y, Z> where Y: Fn(&A) -> Result<B, E>, Z: FnMut(&C) { }\n";
        assert_eq!(callable(source, "S"), set(&["apart", "toward"]));
    }

    #[test]
    fn the_struct_header_dyn_fn_and_fn_pointers_are_callable_and_data_is_not() {
        let source = "struct S<F: Fn() + Send, G> where G: for<'a> FnOnce(&'a u8) { f: F, g: G, h: Box<dyn Fn(u8) -> Vec<u8> + Send>, \
                      p: fn(u8) -> u8, r: &'static dyn FnMut(), a: std::sync::Arc<dyn Fn()>, n: Vec<u8>, i: Box<dyn Into<u8>>, o: Option<F> }\n\
                      struct T(u8, fn());\n";
        assert_eq!(callable(source, "S"), set(&["a", "f", "g", "h", "p", "r"]));
        assert_eq!(callable(source, "T"), set(&["1"]));
    }

    #[test]
    fn a_bound_nested_in_another_type_is_not_a_fn_bound() {
        let source = "struct S<T> { t: T }\nimpl<T: Into<Box<dyn Fn()>>> S<T> { }\n";
        assert_eq!(callable(source, "S"), BTreeSet::new());
    }
}
