//! The scope of a change: what the tree after the change still says about the modules the change removed names from.

use std::collections::{BTreeSet, HashMap};

use aho_corasick::AhoCorasick;
use doeff_indexer::hy_index::reader::{Form, Node};
use serde::Serialize;

use super::bindings::{Binding, Target};
use super::facts::{head, text, FileFacts};
use super::forms::FormFact;
use super::file_texts::FileTexts;
use super::hy_files::{HyFile, HyFiles, HyReads};
use super::Evidence;
use crate::git::{grep_lines, CommitTree, GrepHit};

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

/// A line of the tree after the change that names a moved module, with where it is and what it says.
#[derive(Serialize, Debug, PartialEq, Eq)]
struct MentionLine {
    path: String,
    line: usize,
    #[serde(flatten)]
    carrier: Carrier,
    /// The module's path that is named.
    module: String,
    text: String,
}

/// One line of the tree after the change that names a moved module, either together with a name the change removed from it (Direct) or only because a removed name stands within a few
/// lines of it in a file that is neither Hy nor Python (Nearby, with the lines of that window that hold a removed name — a reader of the evidence tells the two apart by the variant).
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(untagged)]
enum Mention {
    Direct(MentionLine),
    Nearby {
        #[serde(flatten)]
        line: MentionLine,
        /// The lines (1-based) of the window that hold a removed name.
        near: Vec<usize>,
    },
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

/// What the computation of a scope read, with the milliseconds of its stages (for stderr, not part of the output).
#[derive(Default)]
pub(in crate::cohesion) struct ScopeStats {
    read: Reads,
    took: Took,
}

/// What a computation of a scope read.
#[derive(Default)]
struct Reads {
    /// The `git grep` runs (one, or none when no module lost a name), the lines it found, then the lines no module's reading had to look at closely.
    git_greps: usize,
    hits: usize,
    hits_unread: usize,
    /// The Hy files read and parsed: the parses and the files are the same number when no file is parsed twice, and the asks for a parsed file are answered from memory.
    hy: HyReads,
    /// The files of other kinds that were read.
    texts: usize,
}

/// The milliseconds of the stages of a computation of a scope.
#[derive(Default)]
struct Took {
    grep: u128,
    hits: u128,
    read: u128,
    finish: u128,
}

impl ScopeStats {
    /// What the computation read, as the one JSON object the gate writes on stderr.
    pub(in crate::cohesion) fn line(&self) -> String {
        let (s, took) = (&self.read, &self.took);
        serde_json::json!({
            "git_greps": s.git_greps, "grep_hits": s.hits, "grep_hits_not_read": s.hits_unread,
            "hy_parsed": s.hy.parsed, "hy_unique": s.hy.unique, "hy_answered_from_memory": s.hy.answered, "hy_read_workers": s.hy.workers, "text_files_read": s.texts,
            "ms": { "git_grep": took.grep, "lines": took.hits, "hy_files": took.read, "mentions_and_leftovers": took.finish },
        })
        .to_string()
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
        "hy" => {
            let file = files.get(&hit.path);
            match hy_carrier(hit, file, needles) {
                // a line that starts with `;` is a comment unless it sits inside a string literal
                Carrier::Unknown if trimmed.starts_with(';') => Carrier::Comment,
                carrier => carrier,
            }
        }
        _ => Carrier::Unknown,
    }
}

/// What carries the matches on a line of a Hy file that is not a comment line: a docstring (with the definition it documents and where it goes), another string, or unknown (code).
/// Each place a needle stands on the line is read; one of them in code makes the line code, and the strictest of the strings is the answer.
fn hy_carrier(hit: &GrepHit, file: &HyFile, needles: &[String]) -> Carrier {
    let source = file.source.as_str();
    let line_start: usize = source.split_inclusive('\n').take(hit.line.saturating_sub(1)).map(str::len).sum();
    let line = source[line_start..].split('\n').next().unwrap_or("");
    let mut places: Vec<usize> = needles.iter().flat_map(|needle| line.match_indices(needle.as_str()).map(|(at, _)| at)).collect();
    if places.is_empty() {
        places.push(line.len() - line.trim_start().len());
    }
    let carriers: Vec<Carrier> = places.into_iter().map(|at| carrier_at(file, line_start + at)).collect();
    let strictest = |carrier: &&Carrier| !matches!(carrier, Carrier::Docstring { sink: DocSink::DefwireDescription, .. });
    if carriers.iter().any(|carrier| *carrier == Carrier::Unknown) {
        return Carrier::Unknown;
    }
    let mut carriers = carriers;
    match carriers.iter().position(|carrier| strictest(&carrier)) {
        Some(at) => carriers.swap_remove(at),
        None => carriers.swap_remove(0),
    }
}

/// What carries byte `at` of a Hy file: the docstring or other string literal that holds it, or unknown (code).
fn carrier_at(file: &HyFile, at: usize) -> Carrier {
    let source = file.source.as_str();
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

/// A moved module as the tree after the change spells it. An import names a module by a suffix of its path (the root a package is imported from is not the repo's
/// root), with `-` read as `_`, so a spelling names the module when it is the whole path or a suffix of it at a segment boundary.
struct Module {
    /// The path of the `.hy` file.
    rel: String,
    /// The segments of the path without `.hy`, `-` read as `_` (`a`, `b`, `types`).
    segments: Vec<String>,
}

impl Module {
    /// The module of the `.hy` path `rel`.
    fn of(rel: &str) -> Module {
        let segments = rel.trim_end_matches(".hy").split('/').map(|s| s.replace('-', "_")).collect();
        Module { rel: rel.to_string(), segments }
    }

    /// The dotted spelling of the whole path (`a.b.types`).
    fn dotted(&self) -> String {
        self.segments.join(".")
    }

    /// The last component (`types`).
    fn last(&self) -> &str {
        self.segments.last().map_or("", String::as_str)
    }

    /// The segments of the parent package (empty at the top).
    fn parent(&self) -> &[String] {
        &self.segments[..self.segments.len().saturating_sub(1)]
    }

    /// Whether the dotted `spelling` (`-` already read as `_`) names the module: the whole path, or a suffix of it with at least two components
    /// (one component names a top-level module only when the path has just that one).
    fn spelled_by(&self, spelling: &str) -> bool {
        Self::suffix_of(&self.segments, spelling)
    }

    /// The segments a relative spelling (`.x`, `..a.x`, `.`) written in the Hy file `reader` names: the reader's directory (one level up per extra dot) and the rest.
    fn relative_segments(reader: &str, spelling: &str) -> Option<Vec<String>> {
        let dots = spelling.chars().take_while(|c| *c == '.').count();
        if dots == 0 {
            return None;
        }
        let dir: Vec<String> = reader.rsplit_once('/').map_or(Vec::new(), |(dir, _)| dir.split('/').map(|s| s.replace('-', "_")).collect());
        let keep = dir.len().checked_sub(dots - 1)?;
        let rest = &spelling[dots..];
        Some(dir[..keep].iter().cloned().chain(rest.split('.').filter(|part| !part.is_empty()).map(str::to_string)).collect())
    }

    /// Whether the relative `spelling` written in the Hy file `reader` names the module.
    fn relatively_spelled_by(&self, reader: &str, spelling: &str) -> bool {
        Self::relative_segments(reader, spelling).is_some_and(|full| full == self.segments)
    }

    /// Whether the relative `spelling` written in the Hy file `reader` names the module's parent package.
    fn parent_relatively_spelled_by(&self, reader: &str, spelling: &str) -> bool {
        !self.parent().is_empty() && Self::relative_segments(reader, spelling).is_some_and(|full| full == self.parent())
    }

    /// Whether the dotted `spelling` names the module's parent package, with the same rule.
    fn parent_spelled_by(&self, spelling: &str) -> bool {
        !self.parent().is_empty() && Self::suffix_of(self.parent(), spelling)
    }

    /// Whether `spelling` is `segments` or a suffix of them at a segment boundary (a single component only when it is all of `segments`).
    fn suffix_of(segments: &[String], spelling: &str) -> bool {
        if spelling.is_empty() || spelling.starts_with('.') {
            return false;
        }
        match spelling.split('.').count() {
            1 => segments.len() == 1 && segments[0] == spelling,
            n => n <= segments.len() && spelling.rsplit('.').zip(segments.iter().rev()).all(|(part, segment)| part == segment),
        }
    }

    /// The spellings of a path segment a line may carry: as the path writes it, with `_` or with `-`.
    fn variants(&self, at: usize) -> Vec<String> {
        let normal = self.segments[at].clone();
        let raw: Vec<&str> = self.rel.trim_end_matches(".hy").split('/').collect();
        let mut out = vec![normal.clone(), normal.replace('_', "-"), raw[at].to_string()];
        out.sort();
        out.dedup();
        out
    }

    /// The needles a line must carry to name the module: its last two components (`p.l` and `p/l`, each in its spellings; the last one alone at the top),
    /// whatever root the importer counts from.
    fn needles(&self) -> Vec<String> {
        let n = self.segments.len();
        let lasts = self.variants(n - 1);
        if n == 1 {
            return lasts;
        }
        let mut out: Vec<String> = Vec::new();
        for parent in self.variants(n - 2) {
            for last in &lasts {
                out.push(format!("{}.{}", parent, last));
                out.push(format!("{}/{}", parent, last));
            }
        }
        out
    }

    /// The needles of the dotted spellings only.
    fn dotted_needles(&self) -> Vec<String> {
        self.needles().into_iter().filter(|needle| !needle.contains('/')).collect()
    }

    /// The needles that find the Hy files that may import the module: the parent package's last component (the module itself at the top) plus the relative spellings.
    fn reader_needles(&self) -> Vec<String> {
        let n = self.segments.len();
        let parent = if n == 1 { self.variants(0) } else { self.variants(n - 2) };
        // a relative importer writes the module as `.<last>` (or `..a.<last>`) without the parent's name
        // and takes the module as a name from its package with `(import . [<last>])`
        let relative = ["import . ", "import .. "].map(str::to_string);
        parent.into_iter().chain(self.variants(n - 1).into_iter().map(|last| format!(".{}", last))).chain(relative).collect()
    }

    /// The word the Hy files that may import the module carry: the parent package's name (the module's own name at the top).
    fn importer_word(&self) -> &str {
        let n = self.segments.len();
        &self.segments[if n == 1 { 0 } else { n - 2 }]
    }

    /// The strings a relative importer carries instead of the parent package's name: `.<last>` (`..a.<last>`) and the `import .` / `import ..` forms.
    fn relative_words(&self) -> [String; 3] {
        [format!(".{}", self.last()), "import . ".to_string(), "import .. ".to_string()]
    }

    /// Whether the Hy line (`norm` = the line with `-` read as `_`) may be an importer of the module: it has `importer_word` as a whole word, or it writes the module relatively
    /// (`.<last>` ending a name, `import . `, `import .. `).
    fn may_import(&self, norm: &str) -> bool {
        let [dotted, from_dot, from_dots] = self.relative_words();
        Self::has_word(norm, self.importer_word()) || norm.contains(&from_dot) || norm.contains(&from_dots) || norm.match_indices(&dotted).any(|(at, found)| Self::ends_word(norm, at + found.len()))
    }

    /// Whether `c` goes on a Hy name (letters, digits, `-` and `_`).
    fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '_' || c == '-'
    }

    /// Whether no name character follows byte `at` of `line`.
    fn ends_word(line: &str, at: usize) -> bool {
        line[at..].chars().next().is_none_or(|c| !Self::is_word(c))
    }

    /// Whether `line` has `name` as a whole word (a Hy name goes on through letters, digits, `-` and `_`).
    fn has_word(line: &str, name: &str) -> bool {
        line.match_indices(name).any(|(at, _)| line[..at].chars().next_back().is_none_or(|c| !Self::is_word(c)) && Self::ends_word(line, at + name.len()))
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
        let removed = Lost::removed(before, after);
        (!removed.is_empty()).then(|| Lost { module: Module::of(rel), removed })
    }

    /// The names the base's Hy file binds that the Hy file after the change does not (normalized): the names it defines or declares, or takes in by `import` or `require` (a re-export is importable from it).
    fn removed(before: &FileFacts, after: &FileFacts) -> BTreeSet<String> {
        let bound = |facts: &FileFacts| -> BTreeSet<String> {
            let name = |form: &FormFact| match form {
                FormFact::Def { defined, .. } | FormFact::Decl(defined) => Some(defined.ident.name.clone()),
                FormFact::Import(_) | FormFact::Require(_) | FormFact::Other { .. } => None,
            };
            let imported = |binding: &Binding| match (&binding.target, &binding.alias) {
                (_, Some(alias)) => Some(alias.clone()),
                (Target::Name(name), None) => Some(name.clone()),
                (Target::Module | Target::All, None) => None,
            };
            facts.forms.iter().filter_map(name).chain(facts.bindings.iter().filter_map(imported)).collect()
        };
        let kept = bound(after);
        bound(before).into_iter().filter(|name| !kept.contains(name)).collect()
    }

    /// The spellings `<last>.<name>` of the removed names (a module taken as a name, then its attribute).
    fn attributes(&self) -> Vec<String> {
        let last = self.module.last();
        self.removed.iter().flat_map(|name| [format!("{}.{}", last, name), format!("{}.{}", last, name.replace('_', "-"))]).collect()
    }

    /// The lines (1-based) within a few lines of the line `hit` of a file that is neither Hy nor Python that hold a removed name (a registry row writes the module and the name on lines of their own).
    fn names_nearby(&self, hit: &GrepHit, words: &NameIndex, texts: &mut FileTexts) -> Vec<usize> {
        const WINDOW: usize = 6;
        let Some(text) = texts.get(&hit.path) else { return Vec::new() };
        let lines: Vec<&str> = text.lines().collect();
        let (from, to) = (hit.line.saturating_sub(1 + WINDOW), (hit.line + WINDOW).min(lines.len()));
        let from = from.min(to);
        lines[from..to].iter().enumerate().filter(|(_, line)| words.in_line(line)).map(|(at, _)| from + at + 1).collect()
    }

    /// The reading of the hits for this module, prepared once.
    fn reading(&self) -> Reading<'_> {
        let forms: BTreeSet<String> = self.removed.iter().flat_map(|name| [name.clone(), name.replace('_', "-")]).collect();
        Reading {
            lost: self,
            looking: Looking {
                needles: self.module.needles(),
                dotted: self.module.dotted_needles(),
                attributes: Attributes::of(self.module.last(), forms.clone()),
                words: NameIndex::of(&forms),
            },
            found: Found::default(),
        }
    }
}

/// The removed names of a module as words: each indexed under the word it begins with, so a line is looked up by its own words and not once per name.
struct NameIndex {
    by_lead: HashMap<String, Vec<String>>,
    /// The names that do not begin with a word character.
    odd: Vec<String>,
}

impl NameIndex {
    /// The index of the spellings `forms`.
    fn of(forms: &BTreeSet<String>) -> NameIndex {
        let mut by_lead: HashMap<String, Vec<String>> = HashMap::new();
        let mut odd = Vec::new();
        for form in forms {
            let lead: String = form.chars().take_while(|c| Module::is_word(*c)).collect();
            if lead.is_empty() { odd.push(form.clone()) } else { by_lead.entry(lead).or_default().push(form.clone()) }
        }
        NameIndex { by_lead, odd }
    }

    /// Whether `line` has one of the names as a whole word (the same words `Module::has_word` finds, found by walking the line once).
    fn in_line(&self, line: &str) -> bool {
        let mut start = None;
        for (at, c) in line.char_indices().chain(std::iter::once((line.len(), ' '))) {
            match (start, Module::is_word(c)) {
                (None, true) => start = Some(at),
                (Some(from), false) => {
                    start = None;
                    let hit = self.by_lead.get(&line[from..at]).is_some_and(|forms| forms.iter().any(|form| line[from..].starts_with(form.as_str()) && Module::ends_word(line, from + form.len())));
                    if hit {
                        return true;
                    }
                }
                _ => {}
            }
        }
        self.odd.iter().any(|form| Module::has_word(line, form))
    }
}

/// What finding a string in a line shows of a moved module.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Needle,
    Head,
    Importer,
}

/// What a line shows of a moved module before its reading looks at the line closely.
#[derive(Clone, Copy, Default)]
struct Seen {
    /// The line holds one of the module's needles.
    needle: bool,
    /// The line holds `<last>.`, the head of an attribute of the module.
    head: bool,
    /// The (normalized) line holds the word the module's importers carry, as a substring.
    importer: bool,
}

impl Seen {
    /// Notes that finding a string with the mark `mark` shows this about the module.
    fn mark(&mut self, mark: Mark) {
        match mark {
            Mark::Needle => self.needle = true,
            Mark::Head => self.head = true,
            Mark::Importer => self.importer = true,
        }
    }
}

/// Strings found in a line by one pass, each with the readings that look for it.
struct Finder {
    automaton: AhoCorasick,
    /// For each string (as the automaton numbers them), the readings that have it and what finding it shows of them.
    owners: Vec<Vec<(usize, Mark)>>,
}

impl Finder {
    /// The finder of the strings `wanted` (a reading, the string, what finding it sets).
    fn of(wanted: Vec<(usize, &str, Mark)>) -> Result<Finder, String> {
        let mut ids: HashMap<&str, usize> = HashMap::new();
        let mut owners: Vec<Vec<(usize, Mark)>> = Vec::new();
        for (reading, string, mark) in wanted {
            let id = *ids.entry(string).or_insert_with(|| {
                owners.push(Vec::new());
                owners.len() - 1
            });
            if !owners[id].contains(&(reading, mark)) {
                owners[id].push((reading, mark));
            }
        }
        let mut patterns: Vec<&str> = vec![""; ids.len()];
        for (string, id) in &ids {
            patterns[*id] = string;
        }
        let automaton = AhoCorasick::new(patterns).map_err(|e| format!("cannot build the line scan: {}", e))?;
        Ok(Finder { automaton, owners })
    }

    /// Marks in `seen` what every string found in `line` shows (all the matches are found, those that overlap another too).
    fn find(&self, line: &str, seen: &mut [Seen]) {
        for found in self.automaton.find_overlapping_iter(line) {
            for (reading, mark) in &self.owners[found.pattern().as_usize()] {
                seen[*reading].mark(*mark);
            }
        }
    }
}

/// The strings of all the moved modules, found in a line by one pass each over its text and over its normalized form (each module's own strings would be searched for
/// in every line).
struct LineScan {
    text: Finder,
    normalized: Finder,
}

impl LineScan {
    /// The scan for the needles, the attribute heads and the importer words of `readings`.
    fn of(readings: &[Reading]) -> Result<LineScan, String> {
        let mut text: Vec<(usize, &str, Mark)> = Vec::new();
        let mut normalized: Vec<(usize, &str, Mark)> = Vec::new();
        let relative: Vec<[String; 3]> = readings.iter().map(|reading| reading.lost.module.relative_words()).collect();
        for (at, reading) in readings.iter().enumerate() {
            text.extend(reading.looking.needles.iter().map(|needle| (at, needle.as_str(), Mark::Needle)));
            text.push((at, reading.looking.attributes.head.as_str(), Mark::Head));
            normalized.push((at, reading.lost.module.importer_word(), Mark::Importer));
            normalized.extend(relative[at].iter().map(|word| (at, word.as_str(), Mark::Importer)));
        }
        Ok(LineScan { text: Finder::of(text)?, normalized: Finder::of(normalized)? })
    }

    /// What the line `hit` of the file `file` shows of each reading.
    fn look(&self, hit: &GrepHit, file: &HitFile, seen: &mut [Seen]) {
        seen.fill(Seen::default());
        self.text.find(&hit.text, seen);
        if let HitFile::Hy { norm } = file {
            self.normalized.find(norm, seen);
        }
    }
}

/// The kind of file a line of the tree is in, with what that kind needs of the line.
enum HitFile {
    /// A Hy file, with the line read with `-` as `_`.
    Hy { norm: String },
    Python,
    /// A config, a document, any other file.
    Other,
}

impl HitFile {
    /// The kind of file the line `hit` is in.
    fn of(hit: &GrepHit) -> HitFile {
        if hit.path.ends_with(".hy") {
            HitFile::Hy { norm: hit.text.replace('-', "_") }
        } else if hit.path.ends_with(".py") {
            HitFile::Python
        } else {
            HitFile::Other
        }
    }
}

/// The attributes a module taken as a name can have: `<last>.` followed by a removed name.
struct Attributes {
    /// `<last>.`, the head of an attribute.
    head: String,
    forms: BTreeSet<String>,
    longest: usize,
}

impl Attributes {
    /// The attributes of the module whose last component is `last` and whose removed names are written `forms`.
    fn of(last: &str, forms: BTreeSet<String>) -> Attributes {
        Attributes { head: format!("{}.", last), longest: forms.iter().map(String::len).max().unwrap_or(0), forms }
    }

    /// Whether `line` has the head followed by the start of a removed name.
    fn in_line(&self, line: &str) -> bool {
        line.match_indices(self.head.as_str()).any(|(at, head)| {
            let rest = &line[at + head.len()..];
            rest.char_indices().map(|(end, _)| end).chain(std::iter::once(rest.len())).take_while(|end| *end <= self.longest).any(|end| self.forms.contains(&rest[..end]))
        })
    }
}

/// What a line is looked for with: the needles that name a module, the dotted ones, the attributes of the module and the removed names as words.
struct Looking {
    needles: Vec<String>,
    dotted: Vec<String>,
    attributes: Attributes,
    words: NameIndex,
}

/// A line of the tree (by its place in the lines) that names a module with a removed name, with the kind of file it is in.
enum NamedLine {
    Hy(usize),
    Other(usize),
    /// Kept only because a removed name stands within a few lines of it: the place of the line and the lines of that window that hold a removed name.
    Nearby { at: usize, near: Vec<usize> },
}

/// What the lines said of a module so far.
#[derive(Default)]
struct Found {
    /// The Python files that name the module.
    python: BTreeSet<String>,
    /// The Hy files that may import the module.
    hy: BTreeSet<String>,
    /// The lines that name the module with a removed name, to be told mention or import form once the Hy files they need are read.
    named: Vec<NamedLine>,
    mentions: Vec<Mention>,
}

/// A moved module read over the lines of the tree: what the lines say of it, kept until every line has been read.
struct Reading<'a> {
    lost: &'a Lost,
    looking: Looking,
    found: Found,
}

impl Reading<'_> {
    /// Reads the line `hit`, the `at`-th of the lines of the tree and in the file `file`, given what the line shows of this module (`seen`).
    /// A line that names the module with a removed name is kept to be told a mention, a Python line with a dotted needle is a file that names the module, and a Hy line with the importer word is a file that may import it.
    fn read(&mut self, at: usize, hit: &GrepHit, seen: Seen, file: &HitFile, texts: &mut FileTexts) {
        if !(seen.needle || seen.head || seen.importer) {
            return;
        }
        let named = (seen.needle && self.looking.words.in_line(&hit.text)) || (seen.head && self.looking.attributes.in_line(&hit.text));
        match file {
            HitFile::Hy { norm } => {
                if named {
                    self.found.named.push(NamedLine::Hy(at));
                }
                if seen.importer && !self.found.hy.contains(hit.path.as_str()) && self.lost.module.may_import(norm) {
                    self.found.hy.insert(hit.path.clone());
                }
            }
            HitFile::Python => {
                if named {
                    self.found.named.push(NamedLine::Other(at));
                }
                if seen.needle && !self.found.python.contains(hit.path.as_str()) && self.looking.dotted.iter().any(|needle| hit.text.contains(needle.as_str())) {
                    self.found.python.insert(hit.path.clone());
                }
            }
            HitFile::Other => {
                if named {
                    self.found.named.push(NamedLine::Other(at));
                } else if seen.needle {
                    let near = self.lost.names_nearby(hit, &self.looking.words, texts);
                    if !near.is_empty() {
                        self.found.named.push(NamedLine::Nearby { at, near });
                    }
                }
            }
        }
    }

    /// The Hy files that may import the module together with the Hy files of the lines `hits` kept as naming it, which are all read for the leftovers and the mentions.
    fn hy_files<'h>(&'h self, hits: &'h [GrepHit]) -> impl Iterator<Item = &'h str> {
        let named = self.found.named.iter().filter_map(|line| match line {
            NamedLine::Hy(at) => Some(hits[*at].path.as_str()),
            NamedLine::Other(_) | NamedLine::Nearby { .. } => None,
        });
        self.found.hy.iter().map(String::as_str).chain(named)
    }

    /// Tells the lines kept by `read` apart: a Hy line that sits whole inside an `import` or `require` form is read by its bindings (a leftover), any other is a mention
    /// with what carries it.
    fn mention(&mut self, hits: &[GrepHit], files: &mut HyFiles) {
        for line in std::mem::take(&mut self.found.named) {
            let (at, near, is_hy) = match line {
                NamedLine::Hy(at) => (at, None, true),
                NamedLine::Other(at) => (at, None, false),
                NamedLine::Nearby { at, near } => (at, Some(near), false),
            };
            let hit = &hits[at];
            if is_hy && files.get(&hit.path).holds_line_in_binding_form(hit.line) {
                continue;
            }
            let carrier = classify(hit, files, &self.looking.needles);
            let site = MentionLine { path: hit.path.clone(), line: hit.line, carrier, module: self.lost.module.rel.clone(), text: hit.text.trim().chars().take(160).collect() };
            self.found.mentions.push(match near {
                None => Mention::Direct(site),
                Some(near) => Mention::Nearby { line: site, near },
            });
        }
    }

    /// Puts what was read into `scope`: the mentions, the Python files that name the module, the Hy files that still read it.
    fn finish(self, files: &mut HyFiles, scope: &mut Scope) {
        let (module, removed) = (&self.lost.module, &self.lost.removed);
        scope.mentions.extend(self.found.mentions);
        for path in self.found.python {
            scope.leftovers.push(Leftover { path, module: module.dotted(), why: "a Python file names the module: its imports are not read".to_string() });
        }
        for path in self.found.hy {
            let file = files.get(&path);
            scope.leftovers.extend(leftovers_of(&path, &file.bindings, module, removed));
            for why in &file.unresolved {
                let note = format!("{}: {}", path, why);
                if !scope.unresolved.contains(&note) {
                    scope.unresolved.push(note);
                }
            }
        }
    }
}

/// The leftovers the bindings of a Hy file after the change show for the moved module and its removed names: bindings that still take a removed name from it, the module as a whole (a module alias or `*`) or the module as a name of its package, each spelled in full or relative to the reader's directory.
fn leftovers_of(path: &str, bindings: &[Binding], module: &Module, removed: &BTreeSet<String>) -> Vec<Leftover> {
    let mut out = Vec::new();
    for binding in bindings {
        let (via, target) = (binding.via.word(), &binding.target);
        let takes_removed = match target {
            Target::Module | Target::All => true,
            Target::Name(name) => removed.contains(name),
        };
        let named = module.spelled_by(&binding.module) || module.relatively_spelled_by(path, &binding.module);
        let parent_named = module.parent_spelled_by(&binding.module) || module.parent_relatively_spelled_by(path, &binding.module);
        let why = if named && takes_removed {
            let what = match target {
                Target::Module => "the module itself",
                Target::All => "*",
                Target::Name(name) => name.as_str(),
            };
            Some(format!("{} of {} takes {}", via, module.dotted(), what))
        } else if parent_named && *target == Target::Name(module.last().to_string()) {
            Some(format!("{} takes the module {} as a name", via, module.dotted()))
        } else {
            None
        };
        out.extend(why.map(|why| Leftover { path: path.to_string(), module: module.dotted(), why }));
    }
    out
}

impl Scope {
    /// Notes a reading the scope could not complete.
    pub(super) fn leave_unresolved(&mut self, why: &str) {
        self.unresolved.push(why.to_string());
    }
}

/// The scope of the change read at the commit `head` for the modules of `evidences` (each with its path) that lost names — the lines that name them with such a name,
/// the files that still read them and what of those could not be read — with what the computation read, or Err when `git grep` fails or the scan of the lines cannot be built.
pub(super) fn scope_of(head: &CommitTree, evidences: &[(&str, &Evidence)]) -> Result<(Scope, ScopeStats), String> {
    let (mut scope, mut stats) = (Scope::default(), ScopeStats::default());
    let lost: Vec<Lost> = evidences.iter().filter_map(|(rel, evidence)| Lost::of(rel, evidence)).collect();
    if lost.is_empty() {
        return Ok((scope, stats));
    }
    let needles: Vec<String> = lost.iter().flat_map(|l| l.module.needles().into_iter().chain(l.module.reader_needles()).chain(l.attributes())).collect();
    let started = std::time::Instant::now();
    let hits = grep_lines(head, &needles)?;
    stats.read.git_greps = 1;
    stats.read.hits = hits.len();
    stats.took.grep = started.elapsed().as_millis();
    let (mut files, mut texts) = (HyFiles::new(head), FileTexts::new(head));
    let mut readings: Vec<Reading> = lost.iter().map(Lost::reading).collect();
    let scan = LineScan::of(&readings)?;
    let mut seen = vec![Seen::default(); readings.len()];
    let started = std::time::Instant::now();
    for (at, hit) in hits.iter().enumerate() {
        let file = HitFile::of(hit);
        scan.look(hit, &file, &mut seen);
        if seen.iter().all(|seen| !(seen.needle || seen.head || seen.importer)) {
            stats.read.hits_unread += 1;
        }
        for (reading, seen) in readings.iter_mut().zip(&seen) {
            reading.read(at, hit, *seen, &file, &mut texts);
        }
    }
    stats.took.hits = started.elapsed().as_millis();
    let started = std::time::Instant::now();
    files.read_ahead(&readings.iter().flat_map(|reading| reading.hy_files(&hits)).collect());
    stats.took.read = started.elapsed().as_millis();
    let started = std::time::Instant::now();
    for reading in &mut readings {
        reading.mention(&hits, &mut files);
    }
    for reading in readings {
        reading.finish(&mut files, &mut scope);
    }
    stats.took.finish = started.elapsed().as_millis();
    stats.read.hy = files.reads();
    stats.read.texts = texts.len();
    Ok((scope, stats))
}
