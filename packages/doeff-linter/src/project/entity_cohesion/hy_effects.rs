//! The effects of a Hy module and the answer types each one is joined to in k_mod.
//!
//! An effect is a `defeffect`, or a `defclass` whose bases name `EffectBase` (a frozen dataclass written by hand). Its node in the module graph reads
//! only the types its `defeffect` `:answer` declares — the contract a handler resumes with, declared in the same file (ADR-DOE-CORE-EFFECTS-003 R5) — and
//! no other name: the types of its input fields (a deadline every effect carries), its docstring, and the names it resembles join nothing. A `defclass`
//! effect declares no answer, so it joins nothing and stands as its own island.
//!
//! Beside the types it joins, an effect names every type its `:answer` declares (`EffectDecl::declared` — the names, not the types the module defines):
//! a type written in another file, or one two effects answer with, cannot join a node of this file, yet it is still what the operation answers with.
//!
//! Three kinds of answer types join nothing, because they are shared failures rather than the answer of one operation:
//! - the members the effect itself lists under `:absent` or `:failure` (they leave `<-` as Absent or Raise);
//! - a `defrecord` that declares itself a failure value (`{:failure True}` in its head dict — ADR-DOE-HY-007 R10);
//! - a type two or more effects of the module list in their `:answer`. Read against a base (`entity_cohesion::read_against`), the base decides for the
//!   types its effects listed: a type two or more of them listed stays shared, and a type one of them listed joins every effect that lists it now (a new
//!   effect that reuses an existing effect's answer joins that effect's component instead of splitting it). Only a type no effect of the base listed is
//!   shared by the count of the effects that list it now.

use std::collections::{BTreeMap, BTreeSet};

use doeff_indexer::hy_index::reader::{Delim, Form, Node};

use super::hy_expr::{head, live, normal, text, Mentions};
use super::ir::{Def, EffectDecl, EntityKind};

const EFFECT_HEAD: &str = "defeffect";
const CLASS_HEAD: &str = "defclass";
const RECORD_HEAD: &str = "defrecord";
const EFFECT_BASE: &str = "EffectBase";
/// The keys of a `defeffect` contract whose members are not the success of the answer.
const OUTCOME_KEYS: &[&str] = &[":absent", ":failure"];
/// The words of a type form that name no type: the union operator and the absent value.
const NOT_A_TYPE: &[&str] = &["|", "None"];

/// One effect as its definition declares it: the types its `:answer` names, and those it lists under `:absent` / `:failure`.
pub(super) struct EffectSite {
    name: String,
    answer: BTreeSet<String>,
    outcomes: BTreeSet<String>,
    /// Every type the `:answer` declares (`declared_types`), fixed when the site is read.
    declared: Vec<String>,
}

impl EffectSite {
    fn new(name: String, answer: BTreeSet<String>, outcomes: BTreeSet<String>) -> Self {
        let declared = declared_types(&name, &answer, &outcomes);
        EffectSite { name, answer, outcomes, declared }
    }
}

/// The effect a top-level form defines (None = not an effect).
pub(super) fn effect_of(source: &str, form: &Form) -> Option<EffectSite> {
    let (head_name, items) = head(source, form)?;
    match head_name {
        EFFECT_HEAD => declared_effect(source, &items),
        CLASS_HEAD => class_effect(source, &items),
        _ => None,
    }
}

/// The name of a top-level `defrecord` that declares itself a failure value (`(defrecord Name "doc" {:failure True …} …)` — None otherwise).
pub(super) fn failure_record(source: &str, form: &Form) -> Option<String> {
    let (head_name, items) = head(source, form)?;
    if head_name != RECORD_HEAD {
        return None;
    }
    let name = items.get(1).filter(|f| matches!(f.node, Node::Symbol))?;
    let header = items.iter().skip(2).take_while(|f| !matches!(f.node, Node::Annotated { .. })).find(|f| f.is_brace())?;
    (contract_value(source, header, ":failure").map(|v| text(source, v)) == Some("True")).then(|| normal(text(source, name)))
}

/// `(defeffect Name "doc"? {:fields […] :answer T :absent […] :failure […] …})`.
fn declared_effect(source: &str, items: &[&Form]) -> Option<EffectSite> {
    let name = items.get(1).filter(|f| matches!(f.node, Node::Symbol))?;
    let contract = items.iter().skip(2).find(|f| f.is_brace());
    let names_of = |key: &str| contract.and_then(|c| contract_value(source, c, key)).map(|v| mentioned(source, v)).unwrap_or_default();
    Some(EffectSite::new(normal(text(source, name)), names_of(":answer"), OUTCOME_KEYS.iter().flat_map(|key| names_of(key)).collect()))
}

/// `(defclass [decorators]? Name [… EffectBase …] …)` — an effect with no declared answer.
fn class_effect(source: &str, items: &[&Form]) -> Option<EffectSite> {
    let at = items.iter().skip(1).position(|f| !is_bracket(f))? + 1;
    let name = items.get(at).filter(|f| matches!(f.node, Node::Symbol))?;
    let bases = items.get(at + 1).filter(|f| is_bracket(f))?.bracket_items()?;
    let on_effect_base = live(bases).iter().any(|base| text(source, base).rsplit('.').next() == Some(EFFECT_BASE));
    on_effect_base.then(|| EffectSite::new(normal(text(source, name)), BTreeSet::new(), BTreeSet::new()))
}

fn is_bracket(form: &Form) -> bool {
    matches!(form.node, Node::Seq { delim: Delim::Bracket, .. })
}

/// The value of the key `key` in the `{…}` form `contract` (None = no such key).
fn contract_value<'f>(source: &str, contract: &'f Form, key: &str) -> Option<&'f Form> {
    let Node::Seq { items, .. } = &contract.node else { return None };
    let items = live(items);
    items.chunks(2).find(|pair| pair.len() == 2 && text(source, pair[0]) == key).map(|pair| pair[1])
}

/// The names a type form mentions (`(| A B)` → `A`, `B`; `[A]` → `A`).
fn mentioned(source: &str, form: &Form) -> BTreeSet<String> {
    let mut mentions = Mentions::default();
    mentions.form(source, form);
    mentions.names
}

/// The types the `:answer` of the effect `name` declares: every name it writes, in this file or another, less the members listed under `:absent` /
/// `:failure`, the words that name no type and the effect itself (sorted — empty for a `defclass` effect, which declares no answer).
fn declared_types(name: &str, answer: &BTreeSet<String>, outcomes: &BTreeSet<String>) -> Vec<String> {
    answer.iter().filter(|a| !outcomes.contains(*a) && !NOT_A_TYPE.contains(&a.as_str()) && a.as_str() != name).cloned().collect()
}

/// How many of the effects `sites` list each type in their `:answer`.
pub(super) fn listing(sites: &[EffectSite]) -> BTreeMap<String, usize> {
    let mut listed: BTreeMap<String, usize> = BTreeMap::new();
    for answer in sites.iter().flat_map(|site| site.answer.iter()) {
        *listed.entry(answer.clone()).or_default() += 1;
    }
    listed
}

/// Makes each effect's definition in `defs` read only the answer types it joins (the module's head comment), and returns the effects with those of
/// its types the module defines. `failures` = the module's failure records, `base` = the base's `listing` (None = the module read on its own).
pub(super) fn join_effects(defs: &mut [Def], sites: &[EffectSite], failures: &BTreeSet<String>, base: Option<&BTreeMap<String, usize>>) -> Vec<EffectDecl> {
    let listed = listing(sites);
    let shared = |answer: &str| {
        let now = listed.get(answer).copied().unwrap_or_default();
        match base.map(|base| base.get(answer).copied().unwrap_or_default()) {
            None | Some(0) => now >= 2,
            Some(was) => was >= 2,
        }
    };
    let types: BTreeSet<String> = defs.iter().filter(|d| d.kind == EntityKind::Type && d.owner.is_none()).map(|d| d.name.clone()).collect();
    let mut out = Vec::new();
    for site in sites {
        let joined: BTreeSet<String> = site
            .answer
            .iter()
            .filter(|a| !site.outcomes.contains(*a) && !failures.contains(*a) && !shared(a.as_str()) && **a != site.name)
            .cloned()
            .collect();
        let Some(def) = defs.iter_mut().find(|d| d.kind == EntityKind::Type && d.owner.is_none() && d.name == site.name) else { continue };
        def.members.clear();
        def.names = joined.clone();
        let answer = joined.into_iter().filter(|a| types.contains(a)).collect();
        out.push(EffectDecl { name: site.name.clone(), line: def.line, answer, declared: site.declared.clone() });
    }
    out
}
