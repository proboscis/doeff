//! The effects of a Hy module and the answer types each one is joined to in k_mod.
//!
//! An effect is a `defeffect`, or a `defclass` whose bases name `EffectBase` (a frozen dataclass written by hand). Its node in the module graph reads
//! only the types its `defeffect` `:answer` declares — the contract a handler resumes with, declared in the same file (ADR-DOE-CORE-EFFECTS-003 R5) — and
//! no other name: the types of its input fields (a deadline every effect carries), its docstring, and the names it resembles join nothing. A `defclass`
//! effect declares no answer, so it joins nothing and stands as its own island.
//!
//! Beside the types it joins, an effect names every type its input fields declare (`EffectDecl::inputs` — the type of each `(: name T)` of `:fields`, in the `T` position only;
//! `None` when a field is not written that way, so a reader never mistakes an unread input for no input).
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
use super::ir::{Content, Declaration, Def, EffectDecl, EntityKind};

const EFFECT_HEAD: &str = "defeffect";
const CLASS_HEAD: &str = "defclass";
const RECORD_HEAD: &str = "defrecord";
const EFFECT_BASE: &str = "EffectBase";
/// The keys of a `defeffect` contract whose members are not the success of the answer.
const OUTCOME_KEYS: &[&str] = &[":absent", ":failure"];
/// The words of a type form that name no type: the union operator and the absent value.
const NOT_A_TYPE: &[&str] = &["|", "None"];
/// The key of a `defeffect` contract that lists the inputs.
const FIELDS_KEY: &str = ":fields";
/// The head of one input field `(: name T)`.
const FIELD_HEAD: &str = ":";

/// The type names one effect's definition declares: its `:answer` types with the `:absent`/`:failure` members, along with the types of its input fields.
pub(super) struct EffectSite {
    name: String,
    answer: BTreeSet<String>,
    outcomes: BTreeSet<String>,
    /// The types its input fields name (None = a field is not written as `(: name T)`).
    inputs: Option<BTreeSet<String>>,
}

/// One effect's computed type sets: the joined `:answer` types, the declared `:answer` types, along with the input types (less the words that name no type).
pub(super) struct EffectJoin {
    name: String,
    joined: BTreeSet<String>,
    declared: Vec<String>,
    inputs: Option<Vec<String>>,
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
    Some(EffectSite {
        name: normal(text(source, name)),
        answer: names_of(":answer"),
        outcomes: OUTCOME_KEYS.iter().flat_map(|key| names_of(key)).collect(),
        inputs: input_types(source, contract.copied()),
    })
}

/// The types the input fields of a `defeffect` contract name: the `T` of each `(: name T)` in `:fields [...]` (empty when the contract has no `:fields`; None when
/// `:fields` is not a bracketed list of such forms, so the inputs cannot be read).
fn input_types(source: &str, contract: Option<&Form>) -> Option<BTreeSet<String>> {
    let Some(fields) = contract.and_then(|c| contract_value(source, c, FIELDS_KEY)) else { return Some(BTreeSet::new()) };
    let mut types = BTreeSet::new();
    for field in live(fields.bracket_items()?) {
        let (name, parts) = head(source, field)?;
        let (FIELD_HEAD, [_, _, type_form, ..]) = (name, parts.as_slice()) else { return None };
        types.extend(mentioned(source, type_form));
    }
    Some(types)
}

/// `(defclass [decorators]? Name [… EffectBase …] …)` — an effect with no declared answer.
fn class_effect(source: &str, items: &[&Form]) -> Option<EffectSite> {
    let at = items.iter().skip(1).position(|f| !is_bracket(f))? + 1;
    let name = items.get(at).filter(|f| matches!(f.node, Node::Symbol))?;
    let bases = items.get(at + 1).filter(|f| is_bracket(f))?.bracket_items()?;
    let on_effect_base = live(bases).iter().any(|base| text(source, base).rsplit('.').next() == Some(EFFECT_BASE));
    on_effect_base.then(|| EffectSite { name: normal(text(source, name)), answer: BTreeSet::new(), outcomes: BTreeSet::new(), inputs: None })
}

/// Whether `form` is a bracketed `[…]` sequence.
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

/// The types the `:answer` of the effect `name` declares: every name it writes, in this file or another, less the members listed under `:absent` / `:failure`, the
/// words that name no type and the effect itself (sorted — empty for a `defclass` effect, which declares no answer).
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

/// Returns the `:answer` type names shared across two or more effects.
fn shared_answers(listed: BTreeMap<String, usize>, base: &BTreeMap<String, usize>) -> BTreeSet<String> {
    listed
        .into_iter()
        .filter(|(answer, now)| base.get(answer).copied().filter(|&was| was > 0).unwrap_or(*now) >= 2)
        .map(|(answer, _)| answer)
        .collect()
}

/// Computes the joined `:answer` types, the declared `:answer` types, along with the input types (less the words that name no type) for each effect in `sites`.
pub(super) fn effect_joins(sites: &[EffectSite], failures: &BTreeSet<String>, base: &BTreeMap<String, usize>) -> Vec<EffectJoin> {
    let shared = shared_answers(listing(sites), base);
    sites
        .iter()
        .map(|site| {
            let joined = site
                .answer
                .iter()
                .filter(|a| !site.outcomes.contains(*a) && !failures.contains(*a) && !shared.contains(*a) && **a != site.name)
                .cloned()
                .collect();
            let inputs = site.inputs.as_ref().map(|types| types.iter().filter(|t| !NOT_A_TYPE.contains(&t.as_str())).cloned().collect());
            EffectJoin { name: site.name.clone(), joined, declared: declared_types(&site.name, &site.answer, &site.outcomes), inputs }
        })
        .collect()
}

/// Whether `def` is a top-level type definition.
fn is_type_def(def: &Def) -> bool {
    def.content.kind() == EntityKind::Type && def.owner.is_none()
}

/// Rewrites each effect entry in `defs` so its `names` hold only its joined `:answer` types.
pub(super) fn join_effects(defs: &mut [Def], joins: &[EffectJoin]) {
    for join in joins {
        let Some(def) = defs.iter_mut().find(|d| is_type_def(d) && d.name == join.name) else { continue };
        def.members.clear();
        def.names = join.joined.clone();
        def.content = Content::Type(Declaration { names: def.names.clone(), acts: true });
    }
}

/// Builds `EffectDecl` records for defined effects in `defs`, each carrying its joined types, declared types, along with input types.
pub(super) fn effect_decls(defs: &[Def], joins: &[EffectJoin]) -> Vec<EffectDecl> {
    let types: BTreeSet<&str> = defs.iter().filter(|d| is_type_def(d)).map(|d| d.name.as_str()).collect();
    joins
        .iter()
        .filter_map(|join| {
            let def = defs.iter().find(|d| is_type_def(d) && d.name == join.name)?;
            let answer = join.joined.iter().filter(|a| types.contains(a.as_str())).cloned().collect();
            Some(EffectDecl { name: join.name.clone(), line: def.line, answer, declared: join.declared.clone(), inputs: join.inputs.clone() })
        })
        .collect()
}
