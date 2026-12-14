//! `cohesion --include-evidence` — what a reader needs to tell a pure move of types between Hy files from a change of them, as facts.
//!
//! Each changed path carries `evidence`: every top-level form of the file at the base and after the change, classified in a closed way (a definition with its
//! kind, name, head, the names it reads, and where its spec is written; an `import`; a `require`; the module's declaration; anything else), each with the
//! sha256 of the form's own bytes (so a space inside a string changes it); the names the file's `import` and `require` forms bind; the components of the base
//! (`islands_before`); and what the reading could not read (`unresolved`). A path that is not Hy is `unresolved`: nothing is resolved for it.
//!
//! The outcome carries `scope`, read from the tree after the change for the names the change removed from a Hy file: the Hy files that still import them
//! (or the module itself as a whole) and the lines of the tree that name the module with such a name, each classified by what carries it (a comment, a
//! docstring and the closed sink it reaches, another string, a value or key of a config, or unknown). Nothing here decides: the review reads these facts.

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Delim, Form, Node, Reader};
use doeff_linter::project::entity_cohesion::ir::Def;
use doeff_linter::project::entity_cohesion::{self, EntityKind};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::ChangedEntry;
use crate::git::{BaseTree, ChangedTree, FileRead, GrepHit};

/// One top-level form, classified (`class` = def | import | require | decl | other).
#[derive(Serialize)]
pub(super) struct FormFact {
    class: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// The head of a definition (`defrecord`, `val`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    /// sha256 of the form's bytes.
    digest: String,
    /// What a definition reads: the names it mentions, and `macro:<head>`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reads: Vec<String>,
    /// Where a definition's spec is written: `docstring`, `comment` (the block right above it), or `none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    spec: Option<&'static str>,
    /// sha256 of the comment block right above a definition whose spec is that comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    above: Option<String>,
}

/// One name an `import` or `require` form binds: `name` None = the module itself (`(import a.b)` or `:as`), `*` = all of it.
#[derive(Serialize, Clone, PartialEq, Eq)]
pub(super) struct Binding {
    via: &'static str,
    module: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
}

/// One side (base or after) of a Hy file.
#[derive(Serialize, Default)]
pub(super) struct FileFacts {
    forms: Vec<FormFact>,
    bindings: Vec<Binding>,
    /// How many bindings of the module's declaration variable the file has, at any depth.
    decl_count: usize,
    unresolved: Vec<String>,
}

/// The evidence of one changed path.
#[derive(Serialize)]
pub(super) struct Evidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<FileFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<FileFacts>,
    /// The components of the base's k_mod* (sorted names), when the path has a base.
    #[serde(skip_serializing_if = "Option::is_none")]
    islands_before: Option<Vec<Vec<String>>>,
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{:02x}", b)).collect()
}

/// A Hy name with `-` read as `_`.
pub(super) fn normal(name: &str) -> String {
    name.replace('-', "_")
}

fn text<'a>(source: &'a str, form: &Form) -> &'a str {
    source.get(form.span.start..form.span.end).unwrap_or("")
}

fn live(items: &[Form]) -> Vec<&Form> {
    items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect()
}

/// The head symbol of a `( … )` form and its live items.
fn head<'a, 'f>(source: &'a str, form: &'f Form) -> Option<(&'a str, Vec<&'f Form>)> {
    let items = live(form.paren_items()?);
    let first = items.first()?;
    matches!(first.node, Node::Symbol).then(|| (text(source, first), items))
}

/// The heads of the forms that bind a value at the top (the declaration of a module is one of them).
const BINDERS: &[&str] = &["setv", "val", "var", "setx"];
/// The heads that define a macro or a reader: not types or values, so they are `other`.
const MACRO_HEADS: &[&str] = &["defmacro", "defmacro!", "defreader", "deftag", "defmacro/g!"];

/// The comment block right above byte `start` (the lines that start with `;`, no blank line between) as written, None when there is none.
fn comment_block(source: &str, start: usize) -> Option<String> {
    let before = &source[..start];
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut block: Vec<&str> = before[..line_start].lines().rev().take_while(|l| l.trim().starts_with(';')).collect();
    block.reverse();
    (!block.is_empty()).then(|| block.join("\n"))
}

/// Counts the bindings of `variable` at any depth of `form` (`(setv a 1 b 2)` binds each target).
fn count_binding(source: &str, form: &Form, variable: &str, out: &mut usize) {
    if let Some((name, items)) = head(source, form) {
        if BINDERS.contains(&name) {
            *out += items.iter().skip(1).step_by(2).filter(|f| matches!(f.node, Node::Symbol) && normal(text(source, f)) == variable).count();
        }
    }
    match &form.node {
        Node::Seq { items, .. } => items.iter().for_each(|item| count_binding(source, item, variable, out)),
        Node::Prefixed { inner: Some(inner), .. } | Node::Tagged { inner: Some(inner) } => count_binding(source, inner, variable, out),
        Node::Annotated { annotation, target } => [annotation, target].into_iter().flatten().for_each(|part| count_binding(source, part, variable, out)),
        _ => {}
    }
}

/// The bindings of an `import` or `require` form whose live items are `items` (the head first): `(import a.b [X :as Y] c.d)`.
fn bindings_of(source: &str, via: &'static str, items: &[&Form], out: &mut Vec<Binding>, unresolved: &mut Vec<String>) {
    let mut pending: Option<String> = None;
    let mut rest = items.iter().skip(1).peekable();
    let flush = |pending: &mut Option<String>, out: &mut Vec<Binding>| {
        if let Some(module) = pending.take() {
            out.push(Binding { via, module, name: None, alias: None });
        }
    };
    while let Some(item) = rest.next() {
        match &item.node {
            Node::Symbol if text(source, item) == "*" => match pending.take() {
                Some(module) => out.push(Binding { via, module, name: Some("*".to_string()), alias: None }),
                None => unresolved.push(format!("{} `*` without a module", via)),
            },
            Node::Symbol => {
                flush(&mut pending, out);
                pending = Some(normal(text(source, item)));
            }
            Node::Seq { delim: Delim::Bracket, items: names } => match pending.take() {
                Some(module) => {
                    let names = live(names);
                    let mut at = names.iter().peekable();
                    while let Some(name) = at.next() {
                        if !matches!(name.node, Node::Symbol) {
                            unresolved.push(format!("{} of {}: a name that is not a symbol", via, module));
                            continue;
                        }
                        let alias = match at.peek() {
                            Some(next) if matches!(next.node, Node::Keyword) && text(source, next) == ":as" => {
                                at.next();
                                at.next().filter(|a| matches!(a.node, Node::Symbol)).map(|a| normal(text(source, a)))
                            }
                            _ => None,
                        };
                        out.push(Binding { via, module: module.clone(), name: Some(normal(text(source, name))), alias });
                    }
                }
                None => unresolved.push(format!("{} names without a module", via)),
            },
            Node::Keyword if text(source, item) == ":as" => match (pending.take(), rest.next()) {
                (Some(module), Some(alias)) if matches!(alias.node, Node::Symbol) => {
                    out.push(Binding { via, module, name: None, alias: Some(normal(text(source, alias))) })
                }
                _ => unresolved.push(format!("{} :as that is not read", via)),
            },
            _ => {
                flush(&mut pending, out);
                unresolved.push(format!("{} form with a part that is not read: {}", via, text(source, item)));
            }
        }
    }
    flush(&mut pending, out);
}

/// The facts of one Hy text for the declaration variable `variable`.
pub(super) fn file_facts(rel: &str, source: &str, variable: &str) -> FileFacts {
    let mut facts = FileFacts::default();
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    if !reader.issues.is_empty() {
        facts.unresolved.push("the Hy reader cannot read the file".to_string());
        return facts;
    }
    let defs: Vec<Def> = match entity_cohesion::read(rel, source) {
        Ok(ir) => ir.defs,
        Err(error) => {
            facts.unresolved.push(format!("the file cannot be measured: {}", error));
            return facts;
        }
    };
    let mut next_def = 0;
    for form in forms.iter().filter(|f| !matches!(f.node, Node::Discarded)) {
        count_binding(source, form, variable, &mut facts.decl_count);
        let digest = sha(text(source, form).as_bytes());
        let other = |facts: &mut FileFacts| {
            facts.forms.push(FormFact { class: "other", kind: None, name: None, head: None, digest: digest.clone(), reads: Vec::new(), spec: None, above: None })
        };
        let Some((head_name, items)) = head(source, form) else {
            other(&mut facts);
            continue;
        };
        match head_name {
            "import" | "require" => {
                let via = if head_name == "import" { "import" } else { "require" };
                bindings_of(source, via, &items, &mut facts.bindings, &mut facts.unresolved);
                facts.forms.push(FormFact { class: via, kind: None, name: None, head: Some(head_name.to_string()), digest, reads: Vec::new(), spec: None, above: None });
            }
            _ if MACRO_HEADS.contains(&head_name) => other(&mut facts),
            _ => match defs.get(next_def).filter(|def| def.text == text(source, form)) {
                None => other(&mut facts),
                Some(def) => {
                    next_def += 1;
                    let declared = BINDERS.contains(&head_name) && def.name == variable;
                    let above = comment_block(source, form.span.start);
                    let joined = above.as_ref().map(|block| block.lines().map(|l| l.trim().trim_start_matches(';').trim()).collect::<Vec<_>>().join(" "));
                    let spec = match (&def.doc, &joined) {
                        (Some(doc), Some(joined)) if doc == joined => "comment",
                        (Some(_), _) => "docstring",
                        (None, _) => "none",
                    };
                    let mut reads: BTreeSet<String> = def.names.clone();
                    reads.insert(format!("macro:{}", normal(head_name)));
                    facts.forms.push(FormFact {
                        class: if declared { "decl" } else { "def" },
                        kind: Some(match def.kind {
                            EntityKind::Function => "function",
                            EntityKind::Type => "type",
                            EntityKind::Value => "value",
                            EntityKind::Module => "module",
                        }),
                        name: Some(def.name.clone()),
                        head: Some(head_name.to_string()),
                        digest,
                        reads: reads.into_iter().collect(),
                        spec: Some(spec),
                        above: (spec == "comment").then(|| above.as_deref().map(|block| sha(block.as_bytes()))).flatten(),
                    });
                }
            },
        }
    }
    facts
}

/// The facts of a path that is not Hy: nothing about it is resolved.
fn not_hy(rel: &str) -> FileFacts {
    FileFacts { unresolved: vec![format!("{} is not a Hy file: its forms and imports are not read", rel)], ..FileFacts::default() }
}

/// The evidence of the changed path `rel` from its text at the base (`was`), after the change (`now`), and the base's components.
pub(super) fn evidence_of(rel: &str, was: Option<&str>, now: &str, islands_before: Option<Vec<Vec<String>>>, variable: &str) -> Evidence {
    let read = |text: &str| if rel.ends_with(".hy") { file_facts(rel, text, variable) } else { not_hy(rel) };
    Evidence { before: was.map(read), after: Some(read(now)), islands_before }
}

/// The names the base's Hy file defines that the Hy file after the change does not (normalized).
pub(super) fn removed_names(before: &FileFacts, after: &FileFacts) -> BTreeSet<String> {
    let defined = |facts: &FileFacts| -> BTreeSet<String> { facts.forms.iter().filter(|f| f.class == "def" || f.class == "decl").filter_map(|f| f.name.clone()).collect() };
    let kept = defined(after);
    defined(before).into_iter().filter(|name| !kept.contains(name)).collect()
}

impl Evidence {
    /// The facts of the base side and the after side, for the scope's reading.
    pub(super) fn sides(&self) -> (Option<&FileFacts>, Option<&FileFacts>) {
        (self.before.as_ref(), self.after.as_ref())
    }
}

/// One line of the tree after the change that names a moved module together with a name the change removed from it.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub(super) struct Mention {
    pub(super) path: String,
    pub(super) line: usize,
    /// comment | docstring | string | config_value | config_key | unknown.
    pub(super) class: &'static str,
    /// For a docstring: the definition it documents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) owner: Option<String>,
    /// For a docstring: where it goes (`defwire-description` for a `defwire` — a JSON Schema description — else `other`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) sink: Option<&'static str>,
    /// The module's path that is named.
    pub(super) module: String,
    pub(super) text: String,
}

/// A place in the tree after the change that still reads a removed name from its module (or the module as a whole).
#[derive(Serialize, Debug, PartialEq, Eq)]
pub(super) struct Leftover {
    pub(super) path: String,
    pub(super) module: String,
    pub(super) why: String,
}

/// What the tree after the change still says about the modules the change removed names from.
#[derive(Serialize, Default)]
pub(super) struct Scope {
    pub(super) mentions: Vec<Mention>,
    pub(super) leftovers: Vec<Leftover>,
    pub(super) unresolved: Vec<String>,
}

/// Whether `line` has `name` as a whole word (a Hy name goes on through letters, digits, `-` and `_`).
fn has_word(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(at, _)| {
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        let before = line[..at].chars().next_back().is_none_or(|c| !word(c));
        let after = line[at + name.len()..].chars().next().is_none_or(|c| !word(c));
        before && after
    })
}

/// What carries the match on the line `hit` of the file `source`: a comment, a docstring (and where it goes), another string, a value or key of a config.
pub(super) fn classify(hit: &GrepHit, source: &str, needles: &[String]) -> (&'static str, Option<String>, Option<&'static str>) {
    let trimmed = hit.text.trim_start();
    let ext = hit.path.rsplit('.').next().unwrap_or("");
    let before_sign = |sign: char| hit.text.split(sign).next().is_some_and(|key| needles.iter().any(|n| key.contains(n.as_str())));
    match ext {
        "toml" if trimmed.starts_with('#') => ("comment", None, None),
        "toml" if hit.text.contains('=') => (if before_sign('=') { "config_key" } else { "config_value" }, None, None),
        "json" if hit.text.contains(':') => (if before_sign(':') { "config_key" } else { "config_value" }, None, None),
        "py" if trimmed.starts_with('#') => ("comment", None, None),
        "hy" if trimmed.starts_with(';') => ("comment", None, None),
        "hy" => hy_carrier(hit, source),
        _ => ("unknown", None, None),
    }
}

/// The carrier of a match on a line of a Hy file that is not a comment line: the docstring of a definition, another string, or neither (code).
fn hy_carrier(hit: &GrepHit, source: &str) -> (&'static str, Option<String>, Option<&'static str>) {
    let line_start: usize = source.split_inclusive('\n').take(hit.line.saturating_sub(1)).map(str::len).sum();
    let at = line_start + source[line_start..].find(hit.text.trim()).unwrap_or(0);
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    let Some(form) = forms.iter().find(|f| f.span.start <= at && at < f.span.end) else { return ("unknown", None, None) };
    let Some(string) = string_at(form, at) else { return ("unknown", None, None) };
    let Some((head_name, items)) = head(source, form) else { return ("string", None, None) };
    let docstring = items.iter().skip(1).find(|f| matches!(f.node, Node::Str { .. }));
    let is_doc = docstring.is_some_and(|d| d.span.start == string.0 && d.span.end == string.1);
    match (is_doc, items.get(1).filter(|f| matches!(f.node, Node::Symbol))) {
        (true, Some(owner)) => ("docstring", Some(text(source, owner).to_string()), Some(if head_name == "defwire" { "defwire-description" } else { "other" })),
        (true, None) => ("docstring", None, Some("other")),
        _ => ("string", None, None),
    }
}

/// The span of the string literal that holds byte `at` in `form` (None = `at` is in code).
fn string_at(form: &Form, at: usize) -> Option<(usize, usize)> {
    match &form.node {
        Node::Str { .. } if form.span.start <= at && at < form.span.end => Some((form.span.start, form.span.end)),
        Node::Seq { items, .. } => items.iter().find_map(|item| string_at(item, at)),
        Node::Prefixed { inner: Some(inner), .. } | Node::Tagged { inner: Some(inner) } => string_at(inner, at),
        Node::Annotated { annotation, target } => [annotation, target].into_iter().flatten().find_map(|part| string_at(part, at)),
        _ => None,
    }
}

/// The needles a line must carry together to name `module_rel` (a `.hy` path) with one of `names`: the dotted and slash spellings of the module.
pub(super) fn module_needles(module_rel: &str) -> Vec<String> {
    let slash = module_rel.trim_end_matches(".hy").to_string();
    vec![slash.replace('/', "."), slash]
}

/// Whether the line names the module (one needle) together with one of the removed names.
pub(super) fn names_removed(line: &str, needles: &[String], names: &BTreeSet<String>) -> bool {
    needles.iter().any(|needle| line.contains(needle.as_str())) && names.iter().any(|name| has_word(line, name) || has_word(line, &name.replace('_', "-")))
}

/// The last component of the module and its parent package, dotted (`a.b.types` → `types`, `a.b`).
pub(super) fn dotted_parts(module_rel: &str) -> (String, String) {
    let dotted = module_rel.trim_end_matches(".hy").replace('/', ".");
    match dotted.rsplit_once('.') {
        Some((parent, last)) => (parent.to_string(), last.to_string()),
        None => (String::new(), dotted),
    }
}

/// The leftovers a Hy file after the change shows for the moved module `module_rel` and its removed names: bindings that still take a removed name from it,
/// the module as a whole (a module alias or `*`), relative imports in the module's own dir.
pub(super) fn leftovers_of(path: &str, facts: &FileFacts, module_rel: &str, removed: &BTreeSet<String>) -> Vec<Leftover> {
    let dotted = module_rel.trim_end_matches(".hy").replace('/', ".");
    let (parent, last) = dotted_parts(module_rel);
    let module_dir = module_rel.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let same_dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("") == module_dir;
    let mut out = Vec::new();
    for binding in &facts.bindings {
        let name = binding.name.as_deref();
        let why = if binding.module == dotted && name.is_none_or(|n| n == "*" || removed.contains(n)) {
            Some(format!("{} of {} takes {}", binding.via, dotted, name.unwrap_or("the module itself")))
        } else if !parent.is_empty() && binding.module == parent && name == Some(last.as_str()) {
            Some(format!("{} takes the module {} as a name", binding.via, dotted))
        } else if binding.module.starts_with('.') && same_dir {
            Some(format!("relative {} `{}` in the module's dir is not resolved", binding.via, binding.module))
        } else {
            None
        };
        out.extend(why.map(|why| Leftover { path: path.to_string(), module: dotted.clone(), why }));
    }
    out
}

/// The name of the variable that declares a module (`tag_reading`'s `module_variable_hy`), from the settings at the base and after the change.
pub(super) struct ModuleVariable {
    pub(super) base: String,
    head: String,
}

/// The default spelling of the module's declaration (doeff-hy's).
const DEFAULT_VARIABLE: &str = "MODULE-TAGS";

fn variable_in(read: FileRead) -> Result<String, String> {
    let text = match read {
        FileRead::Absent => return Ok(normal(DEFAULT_VARIABLE)),
        FileRead::Present(text) => text,
        FileRead::Unreadable(reason) => return Err(format!("pyproject.toml cannot be read: {}", reason)),
    };
    let table: toml::Table = text.parse().map_err(|e| format!("pyproject.toml is not TOML: {}", e))?;
    let set = table.get("tool").and_then(|t| t.get("doeff-linter")).and_then(|t| t.get("tags")).and_then(|t| t.get("module_variable_hy")).and_then(|v| v.as_str());
    Ok(normal(set.unwrap_or(DEFAULT_VARIABLE)))
}

pub(super) fn module_variable(tree: &BaseTree, now: &ChangedTree) -> Result<ModuleVariable, String> {
    Ok(ModuleVariable { base: variable_in(tree.read("pyproject.toml"))?, head: variable_in(now.read("pyproject.toml"))? })
}

/// What the tree after the change still says about the modules the changed entries removed names from (the tree is read at a commit).
pub(super) fn scope_of(now: &ChangedTree, modules: &[ChangedEntry], variable: &ModuleVariable) -> Result<Scope, String> {
    if now.as_commit().is_none() {
        return Err("--include-evidence reads the tree after the change at a commit (--head)".to_string());
    }
    let mut scope = Scope::default();
    if variable.base != variable.head {
        scope.unresolved.push("the setting of the module's declaration variable differs between the base and the change".to_string());
    }
    for entry in modules {
        let (Some(before), Some(after)) = entry.evidence.as_ref().map(Evidence::sides).unwrap_or((None, None)) else { continue };
        let removed = removed_names(before, after);
        if removed.is_empty() {
            continue;
        }
        let rel = entry.path.as_str();
        let needles = module_needles(rel);
        let (parent, last) = dotted_parts(rel);
        let attribute: Vec<String> = removed.iter().flat_map(|name| [format!("{}.{}", last, name), format!("{}.{}", last, name.replace('_', "-"))]).collect();
        let mut seen = BTreeSet::new();
        let hits = now.grep(&needles, false)?.into_iter().filter(|hit| names_removed(&hit.text, &needles, &removed));
        for hit in hits.chain(now.grep(&attribute, false)?) {
            if !seen.insert((hit.path.clone(), hit.line)) {
                continue;
            }
            let source = match now.read(&hit.path) {
                FileRead::Present(text) => text,
                FileRead::Absent | FileRead::Unreadable(_) => String::new(),
            };
            let (class, owner, sink) = classify(&hit, &source, &needles);
            scope.mentions.push(Mention { path: hit.path, line: hit.line, class, owner, sink, module: rel.to_string(), text: hit.text.trim().chars().take(160).collect() });
        }
        let dotted = needles[0].clone();
        for hit in now.grep(std::slice::from_ref(&dotted), true)?.into_iter().filter(|hit| hit.path.ends_with(".py")) {
            scope.leftovers.push(Leftover { path: hit.path, module: dotted.clone(), why: "a Python file names the module: its imports are not read".to_string() });
        }
        let package = if parent.is_empty() { dotted.clone() } else { parent };
        for hit in now.grep(&[package], true)?.into_iter().filter(|hit| hit.path.ends_with(".hy")) {
            if let FileRead::Present(text) = now.read(&hit.path) {
                scope.leftovers.extend(leftovers_of(&hit.path, &file_facts(&hit.path, &text, &variable.head), rel, &removed));
            }
        }
    }
    Ok(scope)
}
