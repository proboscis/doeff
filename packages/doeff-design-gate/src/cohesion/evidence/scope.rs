//! The scope of a change: what the tree after the change still says about the modules the change removed names from.

use std::collections::{BTreeMap, BTreeSet};

use doeff_indexer::hy_index::reader::{Form, Node, Reader};
use serde::Serialize;

use super::bindings::{file_bindings, Binding, Target};
use super::facts::{head, text, FileFacts};
use super::forms::FormFact;
use super::Evidence;
use crate::git::{grep_lines, CommitTree, FileRead, GrepHit};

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

/// A Hy file of the tree after the change, read once: its text, its top-level forms, the bindings of its imports and what could not be read.
#[derive(Default)]
struct HyFile {
    source: String,
    forms: Vec<Form>,
    bindings: Vec<Binding>,
    unresolved: Vec<String>,
}

impl HyFile {
    /// The file `path` of the tree `tree` read and parsed (what cannot be read is left in `unresolved`).
    fn read(tree: &CommitTree, path: &str) -> HyFile {
        let source = match tree.read(path) {
            FileRead::Present(text) => text,
            FileRead::Absent => return HyFile { unresolved: vec!["the file is absent".to_string()], ..HyFile::default() },
            FileRead::Unreadable(reason) => return HyFile { unresolved: vec![format!("the file cannot be read: {}", reason)], ..HyFile::default() },
        };
        let mut reader = Reader::new(&source, 0, source.len());
        let forms = reader.read_all();
        let readable = reader.issues.is_empty();
        if !readable {
            return HyFile { source, forms, unresolved: vec!["the Hy reader cannot read the file".to_string()], ..HyFile::default() };
        }
        let (bindings, unresolved) = file_bindings(&source, &forms);
        HyFile { source, forms, bindings, unresolved }
    }
}

/// The Hy files of the tree after the change, each read and parsed at most once.
struct HyFiles<'a, 'c> {
    tree: &'a CommitTree<'c>,
    read: BTreeMap<String, HyFile>,
}

impl<'a, 'c> HyFiles<'a, 'c> {
    fn new(tree: &'a CommitTree<'c>) -> Self {
        HyFiles { tree, read: BTreeMap::new() }
    }

    /// The file `path`, read on the first call.
    fn get(&mut self, path: &str) -> &mut HyFile {
        let tree = self.tree;
        self.read.entry(path.to_string()).or_insert_with(|| HyFile::read(tree, path))
    }
}

/// What carries the match on the line `hit` (its extension decides: a Hy line is read as code to tell a docstring from another string).
fn classify(hit: &GrepHit, files: &mut HyFiles, needles: &[String]) -> Carrier {
    let trimmed = hit.text.trim_start();
    let ext = hit.path.rsplit('.').next().unwrap_or("");
    let before_sign = |sign: char| hit.text.split(sign).next().is_some_and(|key| needles.iter().any(|n| key.contains(n.as_str())));
    match ext {
        "toml" if trimmed.starts_with('#') => Carrier::Comment,
        "toml" if hit.text.contains('=') => if before_sign('=') { Carrier::ConfigKey } else { Carrier::ConfigValue },
        "json" if hit.text.contains(':') => if before_sign(':') { Carrier::ConfigKey } else { Carrier::ConfigValue },
        "py" if trimmed.starts_with('#') => Carrier::Comment,
        "hy" if trimmed.starts_with(';') => Carrier::Comment,
        "hy" => hy_carrier(hit, files.get(&hit.path)),
        _ => Carrier::Unknown,
    }
}

/// What carries a match on a line of a Hy file that is not a comment line: a docstring (with the definition it documents and where it goes), another string, or unknown (code).
fn hy_carrier(hit: &GrepHit, file: &HyFile) -> Carrier {
    let source = file.source.as_str();
    let line_start: usize = source.split_inclusive('\n').take(hit.line.saturating_sub(1)).map(str::len).sum();
    let at = line_start + source[line_start..].find(hit.text.trim()).unwrap_or(0);
    let Some(form) = file.forms.iter().find(|f| f.span.start <= at && at < f.span.end) else { return Carrier::Unknown };
    let Some(string) = string_at(form, at) else { return Carrier::Unknown };
    let Some((head_name, items)) = head(source, form) else { return Carrier::Str };
    let docstring = items.iter().skip(1).find(|f| matches!(f.node, Node::Str { .. }));
    let is_doc = head_name.starts_with("def") && docstring.is_some_and(|d| d.span.start == string.0 && d.span.end == string.1);
    match (is_doc, items.get(1).filter(|f| matches!(f.node, Node::Symbol))) {
        (true, Some(owner)) => {
            let sink = if head_name == "defwire" { DocSink::DefwireDescription } else { DocSink::Other };
            Carrier::Docstring { owner: Some(text(source, owner).to_string()), sink }
        }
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

/// A moved module as the tree after the change spells it.
struct Module {
    /// The path of the `.hy` file.
    rel: String,
    /// The dotted spelling (`a.b.types`).
    dotted: String,
    /// The dotted parent package (`a.b`; empty at the top).
    parent: String,
    /// The last component (`types`).
    last: String,
}

impl Module {
    fn of(rel: &str) -> Module {
        let dotted = rel.trim_end_matches(".hy").replace('/', ".");
        let (parent, last) = match dotted.rsplit_once('.') {
            Some((parent, last)) => (parent.to_string(), last.to_string()),
            None => (String::new(), dotted.clone()),
        };
        Module { rel: rel.to_string(), dotted, parent, last }
    }

    /// The needles a line must carry to name the module: the dotted and slash spellings.
    fn needles(&self) -> Vec<String> {
        vec![self.dotted.clone(), self.rel.trim_end_matches(".hy").to_string()]
    }

    /// The package whose Hy files may import the module (its parent, or the module itself at the top).
    fn package(&self) -> &str {
        if self.parent.is_empty() { &self.dotted } else { &self.parent }
    }

    /// The directory of the module's file.
    fn dir(&self) -> &str {
        self.rel.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("")
    }
}

/// A moved module and the names the change removed from it.
struct Lost {
    module: Module,
    removed: BTreeSet<String>,
}

impl Lost {
    /// The module of `rel` when its evidence has both sides and the change removed names from it.
    fn of(rel: &str, evidence: &Evidence) -> Option<Lost> {
        let (before, after) = (evidence.before.as_ref()?, evidence.after.as_ref()?);
        let removed = removed_names(before, after);
        (!removed.is_empty()).then(|| Lost { module: Module::of(rel), removed })
    }

    /// The spellings `<last>.<name>` of the removed names (a module taken as a name, then its attribute).
    fn attributes(&self) -> Vec<String> {
        let last = &self.module.last;
        self.removed.iter().flat_map(|name| [format!("{}.{}", last, name), format!("{}.{}", last, name.replace('_', "-"))]).collect()
    }

    /// What the lines `hits` of the tree say of this module: the mentions with a removed name, the Python files that name it, the Hy files that still read it.
    fn read_hits(&self, hits: &[GrepHit], files: &mut HyFiles, scope: &mut Scope) {
        let (needles, attributes, package) = (self.module.needles(), self.attributes(), self.module.package());
        let (mut python, mut hy) = (BTreeSet::new(), BTreeSet::new());
        for hit in hits {
            if names_removed(&hit.text, &needles, &self.removed) || attributes.iter().any(|a| hit.text.contains(a.as_str())) {
                let carrier = classify(hit, files, &needles);
                scope.mentions.push(Mention { path: hit.path.clone(), line: hit.line, carrier, module: self.module.rel.clone(), text: hit.text.trim().chars().take(160).collect() });
            }
            if hit.path.ends_with(".py") && hit.text.contains(self.module.dotted.as_str()) {
                python.insert(hit.path.as_str());
            }
            if hit.path.ends_with(".hy") && hit.text.contains(package) {
                hy.insert(hit.path.as_str());
            }
        }
        for path in python {
            scope.leftovers.push(Leftover { path: path.to_string(), module: self.module.dotted.clone(), why: "a Python file names the module: its imports are not read".to_string() });
        }
        for path in hy {
            let file = files.get(path);
            scope.leftovers.extend(leftovers_of(path, &file.bindings, &self.module, &self.removed));
            scope.unresolved.extend(std::mem::take(&mut file.unresolved).into_iter().map(|why| format!("{}: {}", path, why)));
        }
    }
}

/// Whether the line names the module (one needle) together with one of the removed names.
fn names_removed(line: &str, needles: &[String], names: &BTreeSet<String>) -> bool {
    needles.iter().any(|needle| line.contains(needle.as_str())) && names.iter().any(|name| has_word(line, name) || has_word(line, &name.replace('_', "-")))
}

/// The leftovers the bindings of a Hy file after the change show for the moved module and its removed names: bindings that still take a removed name from it,
/// the module as a whole (a module alias or `*`), relative imports in the module's own dir.
fn leftovers_of(path: &str, bindings: &[Binding], module: &Module, removed: &BTreeSet<String>) -> Vec<Leftover> {
    let same_dir = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("") == module.dir();
    let mut out = Vec::new();
    for binding in bindings {
        let (via, target) = (binding.via.word(), &binding.target);
        let takes_removed = match target {
            Target::Module | Target::All => true,
            Target::Name(name) => removed.contains(name),
        };
        let why = if binding.module == module.dotted && takes_removed {
            let what = match target {
                Target::Module => "the module itself",
                Target::All => "*",
                Target::Name(name) => name.as_str(),
            };
            Some(format!("{} of {} takes {}", via, module.dotted, what))
        } else if !module.parent.is_empty() && binding.module == module.parent && *target == Target::Name(module.last.clone()) {
            Some(format!("{} takes the module {} as a name", via, module.dotted))
        } else if binding.module.starts_with('.') && same_dir {
            Some(format!("relative {} `{}` in the module's dir is not resolved", via, binding.module))
        } else {
            None
        };
        out.extend(why.map(|why| Leftover { path: path.to_string(), module: module.dotted.clone(), why }));
    }
    out
}

impl Scope {
    /// Notes a reading the scope could not complete.
    pub(super) fn leave_unresolved(&mut self, why: &str) {
        self.unresolved.push(why.to_string());
    }
}

/// The scope of the change read at the commit `head`: for each module of `evidences` (each with its path) that lost names, the lines that name it with such a name,
/// the files that still read it and what of them could not be read; Err when `git grep` fails.
pub(super) fn scope_of(head: &CommitTree, evidences: &[(&str, &Evidence)]) -> Result<Scope, String> {
    let mut scope = Scope::default();
    let lost: Vec<Lost> = evidences.iter().filter_map(|(rel, evidence)| Lost::of(rel, evidence)).collect();
    if lost.is_empty() {
        return Ok(scope);
    }
    let needles: Vec<String> = lost.iter().flat_map(|l| l.module.needles().into_iter().chain([l.module.package().to_string()]).chain(l.attributes())).collect();
    let hits = grep_lines(head, &needles)?;
    let mut files = HyFiles::new(head);
    for module in &lost {
        module.read_hits(&hits, &mut files, &mut scope);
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
