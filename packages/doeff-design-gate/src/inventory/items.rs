//! The public items of one Rust file, read with `syn`: `pub struct|enum|const|type|trait` (not `pub(crate)` and the like, not `pub const fn`), at the top of the file
//! and inside inline `mod`s, but not inside anything `#[cfg(test)]`. An enum gives the names of its variants. `line` is the line of the item's `pub`.

use syn::ext::IdentExt;
use syn::{Attribute, Ident, Item, Meta, Visibility};

use super::wire::{Item as Listed, Kind};

/// The public items of the Rust file `path` whose text is `text` in the order of the source (Err if `syn` cannot read the text).
pub(super) fn items_of(path: &str, text: &str) -> Result<Vec<Listed>, String> {
    let file = syn::parse_file(text).map_err(|error| format!("{}: {}", path, error))?;
    let mut found = Vec::new();
    collect(&file.items, path, &mut found);
    Ok(found)
}

/// Adds the public items of `items` to `found`, going into inline `mod`s that are not test-only.
fn collect(items: &[Item], path: &str, found: &mut Vec<Listed>) {
    for item in items {
        if let Item::Mod(module) = item {
            if let (false, Some((_, inner))) = (is_test_only(&module.attrs), &module.content) {
                collect(inner, path, found);
            }
            continue;
        }
        let Some(shape) = shape_of(item) else { continue };
        if is_test_only(shape.attrs) {
            continue;
        }
        if let Some(line) = public_line(shape.visibility) {
            found.push(Listed { kind: shape.kind, name: shape.ident.unraw().to_string(), path: path.to_string(), line, variants: shape.variants });
        }
    }
}

/// The parts of an item the list reads.
struct Shape<'a> {
    kind: Kind,
    ident: &'a Ident,
    visibility: &'a Visibility,
    attrs: &'a [Attribute],
    variants: Option<Vec<String>>,
}

/// The shape of an item of a kind the list holds (None for any other item — functions, impls, uses, statics, …).
fn shape_of(item: &Item) -> Option<Shape<'_>> {
    if let Item::Struct(it) = item {
        return Some(Shape { kind: Kind::Struct, ident: &it.ident, visibility: &it.vis, attrs: &it.attrs, variants: None });
    }
    if let Item::Enum(it) = item {
        let names = it.variants.iter().map(|variant| variant.ident.unraw().to_string()).collect();
        return Some(Shape { kind: Kind::Enum, ident: &it.ident, visibility: &it.vis, attrs: &it.attrs, variants: Some(names) });
    }
    if let Item::Const(it) = item {
        return Some(Shape { kind: Kind::Const, ident: &it.ident, visibility: &it.vis, attrs: &it.attrs, variants: None });
    }
    if let Item::Type(it) = item {
        return Some(Shape { kind: Kind::Type, ident: &it.ident, visibility: &it.vis, attrs: &it.attrs, variants: None });
    }
    if let Item::Trait(it) = item {
        return Some(Shape { kind: Kind::Trait, ident: &it.ident, visibility: &it.vis, attrs: &it.attrs, variants: None });
    }
    None
}

/// The line of the `pub` of a plain `pub` visibility (None for `pub(crate)`, `pub(super)`, `pub(in …)`, or no visibility).
fn public_line(visibility: &Visibility) -> Option<usize> {
    match visibility {
        Visibility::Public(token) => Some(token.span.start().line),
        Visibility::Restricted(_) | Visibility::Inherited => None,
    }
}

/// Whether the attributes hold exactly `#[cfg(test)]`.
fn is_test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| matches!(&attr.meta, Meta::List(list) if list.path.is_ident("cfg") && list.tokens.to_string() == "test"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r##"use std::fmt;
pub struct Alpha { pub a: u32 }
pub(crate) struct Hidden;
/// doc comment: pub struct InDoc
// pub struct InLine
pub enum Mode {
    /// doc: Skipped,
    #[serde(rename = "a, b")]
    Fast,
    Slow(u32, String),
    Custom { name: String, deep: Vec<(u8, u8)>, },
    Last = 9,
}
pub const LIMIT: usize = 5;
pub const fn make() -> u32 { 1 }
pub type Id = String;
pub trait Reader { fn read(&self); }
const PRIVATE: u8 = 1;
const RAW: &str = r#"
pub struct InRaw
"#;
/* block
pub struct InBlock
*/
    pub const NESTED: u8 = 2;
#[cfg(test)]
mod tests {
    pub struct InTest;
    mod deeper { pub struct InDeeper; }
}
#[cfg(test)]
pub struct TestOnlyType;
pub mod inner {
    pub struct InMod;
}
pub struct After;
"##;

    #[test]
    fn items_skip_private_test_and_literal_text_and_enums_give_variant_names() {
        let items = items_of("x/src/lib.rs", SOURCE).unwrap();
        let shown: Vec<(Kind, &str, usize)> = items.iter().map(|item| (item.kind, item.name.as_str(), item.line)).collect();
        let line = |head: &str| SOURCE.lines().position(|text| text.trim_start().starts_with(head)).unwrap() + 1;
        assert_eq!(
            shown,
            vec![
                (Kind::Struct, "Alpha", 2),
                (Kind::Enum, "Mode", line("pub enum Mode")),
                (Kind::Const, "LIMIT", line("pub const LIMIT")),
                (Kind::Type, "Id", line("pub type Id")),
                (Kind::Trait, "Reader", line("pub trait Reader")),
                (Kind::Const, "NESTED", line("pub const NESTED")),
                (Kind::Struct, "InMod", line("pub struct InMod")),
                (Kind::Struct, "After", line("pub struct After")),
            ]
        );
        assert_eq!(items[1].line, 6);
        assert_eq!(items[1].variants.as_deref(), Some(&["Fast", "Slow", "Custom", "Last"].map(String::from)[..]));
        assert!(items.iter().filter(|item| item.kind != Kind::Enum).all(|item| item.variants.is_none()));
    }

    #[test]
    fn a_text_syn_cannot_read_is_an_error_naming_the_path() {
        assert!(items_of("x/src/bad.rs", "pub struct {").unwrap_err().starts_with("x/src/bad.rs: "));
    }
}
