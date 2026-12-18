//! The values `inventory` collects, as the one JSON line of the subcommand.
//!
//! The spelling (the keys, `kind`, `role`, the `variants` of an enum only) is the `inventory` field of the SRP review packet, the same as the Hy reference's `inventory-wire`.

use serde::Serialize;

/// Whether the change touched a crate or the crate is a direct path dependency of one the change touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Role {
    Changed,
    Dependency,
}

/// The kind of a public item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Struct,
    Enum,
    Const,
    Type,
    Trait,
}

/// One public item: where it is defined (`path`, `line` from 1) and, for an enum, the names of its variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Item {
    pub(super) kind: Kind,
    pub(super) name: String,
    pub(super) path: String,
    pub(super) line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) variants: Option<Vec<String>>,
}

/// The public items of one crate, in the order of path and line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Crate {
    pub(super) name: String,
    pub(super) role: Role,
    pub(super) dir: String,
    pub(super) items: Vec<Item>,
}

/// One table of the records service: its columns in the order of the JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Table {
    pub(super) name: String,
    pub(super) columns: Vec<String>,
}

/// One view of RisingWave and the SQL file that defines it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct View {
    pub(super) name: String,
    pub(super) path: String,
}

/// A table or a view as it is written under `stores`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum Store {
    Table(Table),
    View(View),
}

/// What was collected: the crates (changed ones first), the stores (tables first), the number of items the limit dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct Extracted {
    pub(super) crates: Vec<Crate>,
    pub(super) stores: Vec<Store>,
    pub(super) omitted: usize,
}

/// The one line the subcommand writes: the list, or the reason nothing was measured (the review goes on either way).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Outcome {
    Extracted(Extracted),
    Unmeasured(String),
}
