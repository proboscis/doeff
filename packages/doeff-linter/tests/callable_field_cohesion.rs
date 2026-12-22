//! k_type* (`split_types`) reads a method that only calls the function a field holds as touching no field: a record of functions or a trait's adapter over
//! closures (each method of the trait calls one closure field) is not a split type, while the data fields of a type still split it when no method reads them
//! together.

use doeff_linter::project::entity_cohesion::{analyze, TypeCohesion};

fn type_named(rel: &str, source: &str, name: &str) -> TypeCohesion {
    let measured = analyze(rel, source).expect("a Rust source");
    measured.types.into_iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no type {name}"))
}

/// The closures `toward`, `apart`, `whole` are bounded by `Fn` in the `impl Write<C> for Adapter<N, D, T, P, W>` (not in the struct), and each method of the
/// trait calls one of them; only `kind` reads data. Read field by field it was k_type* = 4.
#[test]
fn a_type_whose_methods_each_call_one_closure_field_is_not_a_split_type() {
    let source = include_str!("fixtures/callable_field_cohesion/adapter.rs");
    let adapter = type_named("adapter.rs", source, "Adapter");
    assert_eq!(adapter.k_type_star, 1, "{adapter:?}");
    assert_eq!(analyze("adapter.rs", source).expect("a Rust source").counts.split_types, 0);
}

/// The data fields `name` and `size` are read by no method together, so the type stays split (the callable `render` adds no group and joins nothing).
#[test]
fn data_fields_no_method_reads_together_still_split_the_type() {
    let source = include_str!("fixtures/callable_field_cohesion/data_apart.rs");
    let label = type_named("label.rs", source, "Label");
    assert_eq!(label.k_type_star, 2, "{label:?}");
    assert_eq!(label.star_groups, vec![vec!["name".to_string()], vec!["size".to_string()]], "{label:?}");
    assert_eq!(analyze("label.rs", source).expect("a Rust source").counts.split_types, 1);
}
