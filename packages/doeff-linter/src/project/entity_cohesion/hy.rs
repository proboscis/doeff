//! The Hy reader of the EntityCohesionIR (doeff-indexer's reader — no macro expansion, no import, no run).
//!
//! Entities: the top-level forms whose head defines a function (`defn`, `defk`, `deff`, `defp`, `defh`, `defhandler`), a type (`defrecord`, `defclass`), or a
//! value (`val`, `var`, `setv`, and any other `def…` head). A function body is read as units: a binding form (`setv`, `val`, `var`, `<-`, `let`) binds, the
//! last form in tail position returns, and any other form is an effect. `if` / `when` / `unless` / `cond` / `match` / `for` / `while` condition what they hold.
//! The types (their fields and functions) are read by srp_metrics, so LCOM4 here is the number DOEFF217 judges.

use std::collections::{BTreeMap, BTreeSet};

use doeff_indexer::hy_index::reader::{Delim, Form, Node, Reader};

use super::hy_effects::{effect_decls, effect_joins, effect_of, failure_record, join_effects, listing};
use super::hy_expr::{head, is_carrier_source, live, normal, reads, text, Mentions, Reads};
use super::ir::{Access, Branch, Content, Declaration, Def, DefaultValue, EntityKind, FunctionBody, Language, MesoFacts, ModuleIr, Param, Unit, UnitKind, Visibility};
use super::lines::Lines;

pub(super) const FUNCTION_HEADS: &[&str] = &["defn", "defn/a", "defk", "deff", "defp", "defh", "defhandler"];
/// The heads of a function without a name.
const ANONYMOUS_HEADS: &[&str] = &["fn", "fn/a", "fnk"];
const TYPE_HEADS: &[&str] = &["defrecord", "defclass", "defdataclass", "defeffect"];
const VALUE_HEADS: &[&str] = &["val", "var", "setv"];

/// Reads one Hy module (Err = the reader finds unclosed or stray brackets). `base` = the module's text at the base, whose effects decide which answer
/// types are shared (`hy_effects` — None, or a base the reader cannot read, = the module read on its own).
pub(crate) fn read(rel: &str, source: &str, base: Option<&str>) -> Result<ModuleIr, String> {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if let Some(issue) = reader.issues.first() {
        return Err(format!("{} places the Hy reader cannot read (first = {:?})", reader.issues.len(), issue));
    }
    let lines = Lines::new(source);
    let first = forms.iter().find(|f| !matches!(f.node, Node::Discarded));
    let doc = match first.map(|f| &f.node) {
        Some(Node::Str { body, .. }) => source.get(body.start..body.end).map(str::to_string),
        _ => leading_comment(source, first.map(|f| f.span.start).unwrap_or(source.len())),
    };
    let mut ir = ModuleIr { rel: rel.to_string(), language: Language::Hy, doc, defs: Vec::new(), types: Vec::new(), effects: Vec::new(), meso: MesoFacts::default() };
    let (mut sites, mut failures) = (Vec::new(), Vec::new());
    for form in &forms {
        if let Some(def) = top_level(source, &lines, form) {
            ir.defs.push(def);
        }
        sites.extend(effect_of(source, form));
        failures.extend(failure_record(source, form));
    }
    let failure_names: BTreeSet<String> = failures.into_iter().collect();
    let anchor = base.and_then(base_listing).unwrap_or_default();
    let joins = effect_joins(&sites, &failure_names, &anchor);
    join_effects(&mut ir.defs, &joins);
    ir.effects = effect_decls(&ir.defs, &joins);
    Ok(ir)
}

/// How many effects of the Hy text `source` list each type in their `:answer` (None = the reader cannot read it).
fn base_listing(source: &str) -> Option<BTreeMap<String, usize>> {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    let sites: Vec<_> = forms.iter().filter_map(|form| effect_of(source, form)).collect();
    reader.issues.is_empty().then(|| listing(&sites))
}

/// The comment block at the top of the file (`;;;` lines before the first form, up to the first blank line).
fn leading_comment(source: &str, end: usize) -> Option<String> {
    let block: Vec<&str> = source[..end]
        .lines()
        .map(str::trim)
        .take_while(|l| l.starts_with(';'))
        .map(|l| l.trim_start_matches(';').trim())
        .take_while(|l| !l.is_empty())
        .collect();
    (!block.is_empty()).then(|| block.join(" "))
}

/// The comment lines right above a form (the doc of a definition without a docstring).
fn comment_above(source: &str, start: usize) -> Option<String> {
    let before = &source[..start];
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut block: Vec<&str> = before[..line_start]
        .lines()
        .rev()
        .map(str::trim)
        .take_while(|l| l.starts_with(';'))
        .map(|l| l.trim_start_matches(';').trim())
        .collect();
    block.reverse();
    (!block.is_empty()).then(|| block.join(" "))
}

fn top_level(source: &str, lines: &Lines, form: &Form) -> Option<Def> {
    let (head_name, items) = head(source, form)?;
    let kind = if FUNCTION_HEADS.contains(&head_name) {
        EntityKind::Function
    } else if TYPE_HEADS.contains(&head_name) {
        EntityKind::Type
    } else if VALUE_HEADS.contains(&head_name) || head_name.starts_with("def") {
        EntityKind::Value
    } else {
        return None;
    };
    // The name of a function or a type follows the decorators `[…]` (`(defclass [(dataclass :frozen True)] Name [Bases] …)`) and may carry its type
    // (`#^ T name`).
    let at = items.iter().skip(1).position(|f| !matches!(f.node, Node::Seq { delim: Delim::Bracket, .. }) || kind == EntityKind::Value)? + 1;
    let (name, returns) = match &items[at].node {
        Node::Symbol => (text(source, items[at]), None),
        Node::Annotated { target: Some(target), annotation } if matches!(target.node, Node::Symbol) => {
            (text(source, target), annotation.as_ref().map(|a| text(source, a).to_string()))
        }
        _ => return None,
    };
    let mut mentions = Mentions::default();
    for item in &items[at + 1..] {
        mentions.form(source, item);
    }
    let rest = &items[at + 1..];
    let docstring = match kind {
        EntityKind::Function => function_doc(source, rest),
        EntityKind::Type => type_doc(source, rest),
        _ => None,
    };
    let content = match kind {
        EntityKind::Function => Content::Function(function_body(source, lines, rest, returns)),
        EntityKind::Type => Content::Type(declaration(source, &rest[bases_len(rest)..])),
        _ => Content::Value(declaration(source, rest)),
    };
    Some(Def {
        name: normal(name),
        content,
        line: lines.line(form.span.start),
        private: name.starts_with('-') || name.starts_with('_'),
        visibility: Visibility::of_private(name.starts_with('-') || name.starts_with('_')),
        doc: docstring.or_else(|| comment_above(source, form.span.start)),
        names: mentions.names,
        members: mentions.members,
        owner: None,
        implements: None,
        text: text(source, form).to_string(),
    })
}

fn string_of(source: &str, form: &Form) -> Option<String> {
    match &form.node {
        Node::Str { body, .. } => source.get(body.start..body.end).map(str::to_string),
        _ => None,
    }
}

/// The number of forms the bases `[…]` of a class take at the head of `rest` (the forms after its name — `defrecord` has no bases).
fn bases_len(rest: &[&Form]) -> usize {
    usize::from(rest.first().is_some_and(|f| matches!(f.node, Node::Seq { delim: Delim::Bracket, .. })))
}

/// What the forms of a class body or of a value say outside the methods.
fn declaration(source: &str, forms: &[&Form]) -> Declaration {
    let mut mentions = Mentions::default();
    for form in forms.iter().filter(|f| !head(source, f).is_some_and(|(name, _)| makes_function(name))) {
        mentions.form(source, form);
    }
    Declaration { names: mentions.names, acts: forms.iter().any(|f| holds_function(source, f)) }
}

/// Whether a form with this head makes a function: a named one, or a `fn`.
fn makes_function(name: &str) -> bool {
    FUNCTION_HEADS.contains(&name) || ANONYMOUS_HEADS.contains(&name)
}

/// Whether `form` or a form in it makes a function.
fn holds_function(source: &str, form: &Form) -> bool {
    if head(source, form).is_some_and(|(name, _)| makes_function(name)) {
        return true;
    }
    match &form.node {
        Node::Seq { items, .. } => live(items).into_iter().any(|f| holds_function(source, f)),
        Node::Prefixed { inner, .. } | Node::Tagged { inner } => inner.as_ref().is_some_and(|f| holds_function(source, f)),
        Node::Annotated { annotation, target } => [annotation, target].into_iter().flatten().any(|f| holds_function(source, f)),
        Node::Symbol | Node::Keyword | Node::Str { .. } | Node::Number | Node::Discarded => false,
    }
}

/// The docstring of a type: the first string after the name, past the bases `[…]` of a `defclass` (`defrecord` has no bases).
fn type_doc(source: &str, rest: &[&Form]) -> Option<String> {
    rest.get(bases_len(rest)).and_then(|f| string_of(source, f))
}

/// The docstring of a function: the string after its parameters and its `{…}` contract, when more forms follow it.
fn function_doc(source: &str, rest: &[&Form]) -> Option<String> {
    let after = body_start(rest);
    let candidate = rest.get(after.saturating_sub(1)).filter(|_| after > 0)?;
    string_of(source, candidate)
}

/// The index in `rest` (the forms after the name) of the first body form: past the parameters, the contract map, and the docstring.
pub(super) fn body_start(rest: &[&Form]) -> usize {
    let mut i = usize::from(rest.first().is_some_and(|f| matches!(f.node, Node::Seq { delim: Delim::Bracket, .. })));
    if rest.get(i).is_some_and(|f| f.is_brace()) {
        i += 1;
    }
    if rest.get(i).is_some_and(|f| matches!(f.node, Node::Str { .. })) && i + 1 < rest.len() {
        i += 1;
    }
    i
}

fn function_body(source: &str, lines: &Lines, rest: &[&Form], returns: Option<String>) -> FunctionBody {
    let mut params = rest.first().and_then(|f| f.bracket_items()).map(|items| param_list(source, items)).unwrap_or_default();
    let mut returns = returns;
    if let Some(contract) = rest.get(1).filter(|f| f.is_brace()) {
        contract_types(source, contract, &mut params, &mut returns);
    }
    let mut reader = BodyReader { source, lines, out: FunctionBody { params, returns, ..FunctionBody::default() } };
    let body = &rest[body_start(rest)..];
    reader.block(body, true, &[]);
    reader.out
}

pub(super) fn param_list(source: &str, items: &[Form]) -> Vec<Param> {
    let mut out = Vec::new();
    for item in live(items) {
        let (name, annotation, default) = match &item.node {
            Node::Symbol => (text(source, item).to_string(), None, None),
            Node::Annotated { annotation, target: Some(target) } => {
                (text(source, target).to_string(), annotation.as_ref().map(|a| text(source, a).to_string()), None)
            }
            Node::Seq { delim: Delim::Bracket, items } => {
                let inner = live(items);
                let Some(first) = inner.first() else { continue };
                let (name, annotation) = match &first.node {
                    Node::Annotated { annotation, target: Some(target) } => {
                        (text(source, target).to_string(), annotation.as_ref().map(|a| text(source, a).to_string()))
                    }
                    _ => (text(source, first).to_string(), None),
                };
                let default = inner.get(1).map(|d| match text(source, d) {
                    "True" | "False" => DefaultValue::Bool,
                    "None" => DefaultValue::None,
                    _ => DefaultValue::Other,
                });
                (name, annotation, default)
            }
            Node::Prefixed { inner: Some(inner), .. } => (text(source, inner).to_string(), None, None),
            _ => continue,
        };
        if name == "*" || name == "/" || name.is_empty() {
            continue;
        }
        out.push(Param { name: normal(&name), annotation, default });
    }
    out
}

/// The types a defk contract declares: `:pre [(: x T) …]` for the parameters, `:post [(: % T)]` for the result.
fn contract_types(source: &str, contract: &Form, params: &mut [Param], returns: &mut Option<String>) {
    let Node::Seq { items, .. } = &contract.node else { return };
    let items = live(items);
    for pair in items.chunks(2) {
        let [key, value] = pair else { continue };
        let key = text(source, key);
        if key != ":pre" && key != ":post" {
            continue;
        }
        for check in value.bracket_items().map(live).unwrap_or_default() {
            let Some((":", parts)) = head(source, check) else { continue };
            let (Some(subject), Some(ty)) = (parts.get(1), parts.get(2)) else { continue };
            let (subject, ty) = (normal(text(source, subject)), text(source, ty).to_string());
            if subject == "%" {
                returns.get_or_insert(ty);
            } else if let Some(param) = params.iter_mut().find(|p| p.name == subject) {
                param.annotation.get_or_insert(ty);
            }
        }
    }
}

// ---- the units of a body ----

struct BodyReader<'a> {
    source: &'a str,
    lines: &'a Lines,
    out: FunctionBody,
}

fn joined(conds: &[Access], more: &[Access]) -> Vec<Access> {
    conds.iter().chain(more).cloned().collect()
}

impl BodyReader<'_> {
    fn push(&mut self, kind: UnitKind, form: &Form, binds: Vec<String>, found: Reads, conds: &[Access]) {
        let line = self.lines.line(form.span.start);
        self.out.units.push(Unit { kind, line, binds, uses: found.uses, calls: found.calls, conds: conds.to_vec() });
    }

    fn branch(&mut self, form: &Form, test: &Form) -> Vec<Access> {
        let found = reads(self.source, test);
        let flat = found.flat();
        self.out.branches.push(Branch { line: self.lines.line(form.span.start), uses: found.uses, calls: found.calls });
        flat
    }

    /// Reads a sequence of body forms; the last is in tail position when the sequence is.
    fn block(&mut self, forms: &[&Form], tail: bool, conds: &[Access]) {
        let mut conds = conds.to_vec();
        for (i, form) in forms.iter().enumerate() {
            if let Some(guard) = self.form(form, tail && i + 1 == forms.len(), &conds) {
                conds.extend(guard);
            }
        }
    }

    fn binding_name(&self, form: &Form) -> Option<String> {
        match &form.node {
            Node::Symbol => Some(normal(text(self.source, form))),
            Node::Annotated { target: Some(target), .. } => Some(normal(text(self.source, target))),
            _ => None,
        }
    }

    fn bind(&mut self, form: &Form, name: String, values: &[&Form], conds: &[Access]) {
        let mut found = Reads::default();
        for value in values {
            if is_carrier_source(self.source, value) {
                self.out.carriers.insert(name.clone());
            }
            found.absorb(reads(self.source, value));
        }
        self.push(UnitKind::Bind, form, vec![name], found, conds);
    }

    /// Reads one body form; returns the reads of a guard whose taken branch returns (they then condition the forms after it).
    fn form(&mut self, form: &Form, tail: bool, conds: &[Access]) -> Option<Vec<Access>> {
        let Some((name, items)) = head(self.source, form) else {
            self.output(form, tail, conds);
            return None;
        };
        let args = &items[1..];
        match name {
            "setv" | "setx" | "val" | "var" => {
                for pair in args.chunks(2) {
                    match (pair.first().and_then(|f| self.binding_name(f)), pair.get(1)) {
                        (Some(bound), Some(value)) => self.bind(form, bound, &[value], conds),
                        _ => self.push(UnitKind::Effect, form, Vec::new(), reads(self.source, form), conds),
                    }
                }
            }
            "<-" => match (args.len(), args.first().and_then(|f| self.binding_name(f))) {
                (n, Some(bound)) if n >= 2 => self.bind(form, bound, &args[1..], conds),
                _ => self.output(form, tail, conds),
            },
            "let" => {
                let pairs = args.first().and_then(|f| f.bracket_items()).map(live).unwrap_or_default();
                for pair in pairs.chunks(2) {
                    if let (Some(bound), Some(value)) = (pair.first().and_then(|f| self.binding_name(f)), pair.get(1)) {
                        self.bind(form, bound, &[value], conds);
                    }
                }
                self.block(args.get(1..).unwrap_or(&[]), tail, conds);
            }
            "do" => self.block(args, tail, conds),
            "if" => {
                let test = args.first().map(|t| self.branch(form, t)).unwrap_or_default();
                let inner = joined(conds, &test);
                for branch in args.iter().skip(1) {
                    self.block(std::slice::from_ref(branch), tail, &inner);
                }
                if args.iter().skip(1).any(|b| self.leaves(b)) {
                    return Some(test);
                }
            }
            "when" | "unless" => {
                let test = args.first().map(|t| self.branch(form, t)).unwrap_or_default();
                let body = args.get(1..).unwrap_or(&[]);
                self.block(body, tail, &joined(conds, &test));
                if body.last().is_some_and(|b| self.leaves(b)) {
                    return Some(test);
                }
            }
            "cond" => {
                let mut seen = conds.to_vec();
                for pair in args.chunks(2) {
                    let test = self.branch(form, pair[0]);
                    seen.extend(test);
                    self.block(pair.get(1..).unwrap_or(&[]), tail, &seen);
                }
            }
            "match" => {
                let subject = args.first().map(|s| self.branch(form, s)).unwrap_or_default();
                let inner = joined(conds, &subject);
                for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                    self.block(pair.get(1..).unwrap_or(&[]), tail, &inner);
                }
            }
            "for" | "with" | "with/a" => {
                let pairs = args.first().and_then(|f| f.bracket_items()).map(live).unwrap_or_default();
                let mut over = Vec::new();
                for pair in pairs.chunks(2) {
                    if let (Some(bound), Some(value)) = (pair.first().and_then(|f| self.binding_name(f)), pair.get(1)) {
                        over.extend(reads(self.source, value).flat());
                        self.bind(form, bound, &[value], conds);
                    }
                }
                let inner = if name == "for" { joined(conds, &over) } else { conds.to_vec() };
                self.block(args.get(1..).unwrap_or(&[]), false, &inner);
            }
            "while" => {
                let test = args.first().map(|t| self.branch(form, t)).unwrap_or_default();
                self.block(args.get(1..).unwrap_or(&[]), false, &joined(conds, &test));
            }
            "try" => {
                for part in args {
                    match head(self.source, part) {
                        Some(("except" | "else" | "finally", inner)) => {
                            let skip = usize::from(inner.get(1).is_some_and(|f| f.bracket_items().is_some())) + 1;
                            self.block(inner.get(skip..).unwrap_or(&[]), tail, conds);
                        }
                        _ => {
                            self.form(part, false, conds);
                        }
                    }
                }
            }
            "return" => self.returned(form, args.first().copied(), conds),
            "raise" => self.push(UnitKind::Raise, form, Vec::new(), reads(self.source, form), conds),
            _ => self.output(form, tail, conds),
        }
        None
    }

    /// Whether a form always returns (`(return …)`, `(raise …)`, or a `do` ending in one).
    fn leaves(&self, form: &Form) -> bool {
        match head(self.source, form) {
            Some(("return" | "raise", _)) => true,
            Some(("do", items)) => items.last().is_some_and(|f| self.leaves(f)),
            _ => false,
        }
    }

    fn returned(&mut self, form: &Form, value: Option<&Form>, conds: &[Access]) {
        match value {
            None => self.push(UnitKind::Return, form, Vec::new(), Reads::default(), conds),
            Some(value) => match &value.node {
                // A returned tuple or dict literal is one output per element (the bag of outputs is unpacked).
                Node::Seq { delim: Delim::Tuple, items } => {
                    for item in live(items) {
                        self.push(UnitKind::Return, item, Vec::new(), reads(self.source, item), conds);
                    }
                }
                Node::Seq { delim: Delim::Brace, items } => {
                    for item in live(items).chunks(2).filter_map(|pair| pair.get(1)) {
                        self.push(UnitKind::Return, item, Vec::new(), reads(self.source, item), conds);
                    }
                }
                _ => self.push(UnitKind::Return, value, Vec::new(), reads(self.source, value), conds),
            },
        }
    }

    fn output(&mut self, form: &Form, tail: bool, conds: &[Access]) {
        if tail {
            self.returned(form, Some(form), conds);
        } else if !matches!(form.node, Node::Symbol | Node::Str { .. } | Node::Number | Node::Keyword | Node::Discarded) {
            self.push(UnitKind::Effect, form, Vec::new(), reads(self.source, form), conds);
        }
    }
}
