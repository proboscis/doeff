//! The scope of a change: what the tree after the change still says about the modules the change removed names from.

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Form, Node, Reader};
use serde::Serialize;

use super::facts::{file_facts, head, text, FileFacts};
use super::bindings::Target;
use super::forms::FormFact;
use super::Evidence;
use super::variable::ModuleVariable;
use crate::git::{grep_files, grep_lines, ChangedTree, FileRead, GrepHit};

/// Where a docstring goes (a `defwire` docstring only explains, being a JSON Schema description).
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum DocSink {
    DefwireDescription,
    Other,
}

/// What carries a match: a comment, a docstring (the definition it documents and where it goes), another string, a value or key of a config, or unknown.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(tag = "class", rename_all = "snake_case")]
enum Carrier {
    Comment,
    Docstring {
        #[serde(skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        sink: DocSink,
    },
    #[serde(rename = "string")]
    Str,
    ConfigValue,
    ConfigKey,
    Unknown,
}

/// One line of the tree after the change that names a moved module together with a name the change removed from it.
#[derive(Serialize, Debug, PartialEq, Eq)]
struct Mention {
    path: String,
    line: usize,
    #[serde(flatten)]
    carrier: Carrier,
    /// The module's path that is named.
    module: String,
    text: String,
}

/// A place in the tree after the change that still reads a removed name from its module (or the module as a whole).
#[derive(Serialize, Debug, PartialEq, Eq)]
struct Leftover {
    path: String,
    module: String,
    why: String,
}

/// What the tree after the change still says about the modules the change removed names from.
#[derive(Serialize, Default)]
pub(in crate::cohesion) struct Scope {
    mentions: Vec<Mention>,
    leftovers: Vec<Leftover>,
    unresolved: Vec<String>,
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

/// What carries the match on the line `hit` of the file `source` (its extension decides: a Hy line is read as code to tell a docstring from another string).
fn classify(hit: &GrepHit, source: &str, needles: &[String]) -> Carrier {
    let trimmed = hit.text.trim_start();
    let ext = hit.path.rsplit('.').next().unwrap_or("");
    let before_sign = |sign: char| hit.text.split(sign).next().is_some_and(|key| needles.iter().any(|n| key.contains(n.as_str())));
    match ext {
        "toml" if trimmed.starts_with('#') => Carrier::Comment,
        "toml" if hit.text.contains('=') => if before_sign('=') { Carrier::ConfigKey } else { Carrier::ConfigValue },
        "json" if hit.text.contains(':') => if before_sign(':') { Carrier::ConfigKey } else { Carrier::ConfigValue },
        "py" if trimmed.starts_with('#') => Carrier::Comment,
        "hy" if trimmed.starts_with(';') => Carrier::Comment,
        "hy" => hy_carrier(hit, source),
        _ => Carrier::Unknown,
    }
}

/// What carries a match on a line of a Hy file that is not a comment line: a docstring (with the definition it documents and where it goes), another string, or unknown (code).
fn hy_carrier(hit: &GrepHit, source: &str) -> Carrier {
    let line_start: usize = source.split_inclusive('\n').take(hit.line.saturating_sub(1)).map(str::len).sum();
    let at = line_start + source[line_start..].find(hit.text.trim()).unwrap_or(0);
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    let Some(form) = forms.iter().find(|f| f.span.start <= at && at < f.span.end) else { return Carrier::Unknown };
    let Some(string) = string_at(form, at) else { return Carrier::Unknown };
    let Some((head_name, items)) = head(source, form) else { return Carrier::Str };
    let docstring = items.iter().skip(1).find(|f| matches!(f.node, Node::Str { .. }));
    let is_doc = docstring.is_some_and(|d| d.span.start == string.0 && d.span.end == string.1);
    match (is_doc, items.get(1).filter(|f| matches!(f.node, Node::Symbol))) {
        (true, Some(owner)) => {
            let sink = if head_name == "defwire" { DocSink::DefwireDescription } else { DocSink::Other };
            Carrier::Docstring { owner: Some(text(source, owner).to_string()), sink }
        }
        (true, None) => Carrier::Docstring { owner: None, sink: DocSink::Other },
        _ => Carrier::Str,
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
fn module_needles(module_rel: &str) -> Vec<String> {
    let slash = module_rel.trim_end_matches(".hy").to_string();
    vec![slash.replace('/', "."), slash]
}

/// Whether the line names the module (one needle) together with one of the removed names.
fn names_removed(line: &str, needles: &[String], names: &BTreeSet<String>) -> bool {
    needles.iter().any(|needle| line.contains(needle.as_str())) && names.iter().any(|name| has_word(line, name) || has_word(line, &name.replace('_', "-")))
}

/// The dotted parent package and the last component of the module (`a.b.types` → `a.b`, `types`).
fn dotted_parts(module_rel: &str) -> (String, String) {
    let dotted = module_rel.trim_end_matches(".hy").replace('/', ".");
    match dotted.rsplit_once('.') {
        Some((parent, last)) => (parent.to_string(), last.to_string()),
        None => (String::new(), dotted),
    }
}

/// The leftovers a Hy file after the change shows for the moved module `module_rel` and its removed names: bindings that still take a removed name from it,
/// the module as a whole (a module alias or `*`), relative imports in the module's own dir.
fn leftovers_of(path: &str, facts: &FileFacts, module_rel: &str, removed: &BTreeSet<String>) -> Vec<Leftover> {
    let dotted = module_rel.trim_end_matches(".hy").replace('/', ".");
    let (parent, last) = dotted_parts(module_rel);
    let module_dir = module_rel.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
    let same_dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("") == module_dir;
    let mut out = Vec::new();
    for binding in &facts.bindings {
        let (via, target) = (binding.via.word(), &binding.target);
        let takes_removed = match target {
            Target::Module | Target::All => true,
            Target::Name(name) => removed.contains(name),
        };
        let why = if binding.module == dotted && takes_removed {
            let what = match target {
                Target::Module => "the module itself",
                Target::All => "*",
                Target::Name(name) => name.as_str(),
            };
            Some(format!("{} of {} takes {}", via, dotted, what))
        } else if !parent.is_empty() && binding.module == parent && *target == Target::Name(last.clone()) {
            Some(format!("{} takes the module {} as a name", via, dotted))
        } else if binding.module.starts_with('.') && same_dir {
            Some(format!("relative {} `{}` in the module's dir is not resolved", via, binding.module))
        } else {
            None
        };
        out.extend(why.map(|why| Leftover { path: path.to_string(), module: dotted.clone(), why }));
    }
    out
}

/// What the tree after the change still says about the modules whose evidence is `evidences` (each with its path), read at a commit.
pub(in crate::cohesion) fn scope_of(now: &ChangedTree, evidences: &[(&str, &Evidence)], variable: &ModuleVariable) -> Result<Scope, String> {
    if now.as_commit().is_none() {
        return Err("--include-evidence reads the tree after the change at a commit (--head)".to_string());
    }
    let mut scope = Scope::default();
    if variable.base != variable.head {
        scope.unresolved.push("the setting of the module's declaration variable differs between the base and the change".to_string());
    }
    for (rel, evidence) in evidences {
        let (Some(before), Some(after)) = (evidence.before.as_ref(), evidence.after.as_ref()) else { continue };
        let removed = removed_names(before, after);
        if removed.is_empty() {
            continue;
        }
        let needles = module_needles(rel);
        let (parent, last) = dotted_parts(rel);
        let attribute: Vec<String> = removed.iter().flat_map(|name| [format!("{}.{}", last, name), format!("{}.{}", last, name.replace('_', "-"))]).collect();
        let mut seen = BTreeSet::new();
        let hits = grep_lines(now, &needles)?.into_iter().filter(|hit| names_removed(&hit.text, &needles, &removed));
        for hit in hits.chain(grep_lines(now, &attribute)?) {
            if !seen.insert((hit.path.clone(), hit.line)) {
                continue;
            }
            let source = match now.read(&hit.path) {
                FileRead::Present(text) => text,
                FileRead::Absent | FileRead::Unreadable(_) => String::new(),
            };
            let carrier = classify(&hit, &source, &needles);
            scope.mentions.push(Mention { path: hit.path, line: hit.line, carrier, module: rel.to_string(), text: hit.text.trim().chars().take(160).collect() });
        }
        let dotted = needles[0].clone();
        for path in grep_files(now, std::slice::from_ref(&dotted))?.into_iter().filter(|path| path.ends_with(".py")) {
            scope.leftovers.push(Leftover { path, module: dotted.clone(), why: "a Python file names the module: its imports are not read".to_string() });
        }
        let package = if parent.is_empty() { dotted.clone() } else { parent };
        for path in grep_files(now, &[package])?.into_iter().filter(|path| path.ends_with(".hy")) {
            if let FileRead::Present(text) = now.read(&path) {
                scope.leftovers.extend(leftovers_of(&path, &file_facts(&path, &text, &variable.head), rel, &removed));
            }
        }
    }
    Ok(scope)
}

/// The names the base's Hy file defines that the Hy file after the change does not (normalized).
fn removed_names(before: &FileFacts, after: &FileFacts) -> BTreeSet<String> {
    let defined = |facts: &FileFacts| -> BTreeSet<String> {
        let name = |form: &FormFact| match form {
            FormFact::Def(defined) | FormFact::Decl(defined) => Some(defined.ident.name.clone()),
            FormFact::Import(_) | FormFact::Require(_) | FormFact::Other { .. } => None,
        };
        facts.forms.iter().filter_map(name).collect()
    };
    let kept = defined(after);
    defined(before).into_iter().filter(|name| !kept.contains(name)).collect()
}
