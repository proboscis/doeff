//! `cohesion --include-base-rules <watched>`: the machine rules of the base that a change's review must not tell its author to break — the types the
//! base's shapes ledger holds in the dirs of the changed paths (changed or not) with the fields the base's approvals let each grow (DOEFF212) plus the file
//! sets the base's layer tests watch (`<watched>`, a TOML the repo owns, passed as it is). The ledgers are opened by the same reads the judgment uses
//! (`crate::base_tables`), so the review is given what the change will be judged by.
//!
//! `base_rules` is one of three cases, each its own variant so a reader cannot take a missing part for an empty one: `declared` (both read), `undeclared`
//! (the base declares no `:design-evidence`) and `unreadable` (a ledger at the base cannot be read or parsed). In `declared`, the shapes and the watched file
//! have a bound each and are each a value or `over-limit` with the reason: a side larger than its bound is not cut silently and does not take the other side
//! with it. All are written with exit 0: the reason travels in the JSON, where the caller reads it.

use std::collections::{BTreeMap, BTreeSet};

use doeff_linter::project::ledger_guard::ApprovalLedger;
use serde::Serialize;

use crate::base_tables::{base_approvals, base_shapes};
use crate::declaration::{self, Declaration};
use crate::git::{BaseTree, FileRead};
use crate::timings::Clock;

/// The most types of the shapes ledger, over all the dirs of the changed paths, one outcome carries (the two largest dirs of agora-controllers, 1,349 and
/// 1,172 types, fit together).
pub(super) const MAX_BASE_SHAPES: usize = 2_600;
/// The most bytes of the watched file one outcome carries.
pub(super) const MAX_WATCHED_BYTES: usize = 65_536;

/// The machine rules of the base (the module comment).
#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum BaseRules {
    Declared { shapes: Shapes, watched: Watched },
    Undeclared(String),
    Unreadable(String),
}

/// The types of the shapes ledger in the dirs of the changed paths (written as the plain list), or why they are not given.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Shapes {
    Listed(Vec<ShapeRules>),
    Missing(MissingShapes),
}

/// Why the types are not given.
#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum MissingShapes {
    OverLimit(String),
}

/// One type of the shapes ledger: `site` = its ledger key (`<rel>::<Type>`), `approved` = the fields the base's approvals let it grow (sorted).
#[derive(Debug, Serialize)]
pub(super) struct ShapeRules {
    site: String,
    approved: Vec<String>,
}

/// The watched file at the base: its text as it is, why the base has none, or why it is not given.
#[derive(Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Watched {
    Present(String),
    Absent(String),
    OverLimit(String),
}

/// The dir of a path from the repo root ("" for a file at the root).
fn dir_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The base rules for the changed `paths`, with the watched file `watched` (a path from the repo root).
pub(super) fn base_rules(base: &BaseTree, watched: &str, paths: &[String]) -> BaseRules {
    let declared = match declaration::at_base(base, &Clock::start()) {
        Ok(Declaration::Declared(declared)) => declared,
        Ok(Declaration::Absent(why)) => return BaseRules::Undeclared(why),
        Err(why) => return BaseRules::Unreadable(why),
    };
    let (shapes, approvals) = match base_shapes(base, &declared.decl).and_then(|shapes| Ok((shapes, base_approvals(base, &declared.decl)?))) {
        Ok(read) => read,
        Err(why) => return BaseRules::Unreadable(why),
    };
    let dirs: BTreeSet<&str> = paths.iter().map(|rel| dir_of(rel)).collect();
    let sites: Vec<&str> = shapes.lines().map(|(key, _)| key).filter(|key| key.split_once("::").is_some_and(|(rel, _)| dirs.contains(dir_of(rel)))).collect();
    let watched = match base.read(watched) {
        FileRead::Present(text) if text.len() > MAX_WATCHED_BYTES => {
            Watched::OverLimit(format!("the watched file is {} bytes (at most {})", text.len(), MAX_WATCHED_BYTES))
        }
        FileRead::Present(text) => Watched::Present(text),
        FileRead::Absent => Watched::Absent(format!("{} is not at the base", watched)),
        FileRead::Unreadable(why) => return BaseRules::Unreadable(format!("{} at the base cannot be read: {}", watched, why)),
        FileRead::Link(kind) => return BaseRules::Unreadable(format!("{} at the base is a {:?}, not a file", watched, kind)),
    };
    if sites.len() > MAX_BASE_SHAPES {
        let why = format!("{} types in the dirs of the changed paths (at most {})", sites.len(), MAX_BASE_SHAPES);
        return BaseRules::Declared { shapes: Shapes::Missing(MissingShapes::OverLimit(why)), watched };
    }
    let mut approved: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for a in approvals.raw.approval.iter().filter(|a| a.ledger == ApprovalLedger::Fields && a.problem(approvals.pattern.as_ref()).is_none()) {
        approved.entry(a.key.as_str()).or_default().insert(a.value.as_str());
    }
    let shapes = sites
        .into_iter()
        .map(|site| ShapeRules {
            site: site.to_string(),
            approved: approved.get(site).into_iter().flatten().map(|field| field.to_string()).collect(),
        })
        .collect();
    BaseRules::Declared { shapes: Shapes::Listed(shapes), watched }
}
