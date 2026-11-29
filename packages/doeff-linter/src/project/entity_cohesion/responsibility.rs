//! ResponsibilitySpec: the one-sentence, one-clause declaration of what an entity is responsible for — the first sentence of its docstring or doc comment.
//!
//! The spec is missing when the entity has no doc; it is compound when its first sentence joins clauses (`;`, `, and`, `and then`, `as well as`, `also`, a verb
//! after `and`; Japanese `し、`, a te-form `て、`, `また`, `および`, `かつ`, `ながら`, `とともに`); it is vague when its verb names no responsibility (`handle`,
//! `manage`, `process`, `処理する`, `扱う`, `管理する`). Asides in brackets and code spans are not read. Only the first sentence is the spec: what follows it
//! is detail.

use serde::Serialize;

use super::ir::EntityKind;

const ENGLISH_JOINS: &[&str] = &["; ", " and then ", " and also ", " as well as ", ", and ", ", then ", " also ", " additionally ", ", plus ", " while also "];
/// Verbs that make `and <verb>` a second clause.
const ENGLISH_VERBS: &[&str] = &[
    "returns", "writes", "reads", "sends", "records", "stores", "updates", "builds", "checks", "calls", "runs", "starts", "stops", "logs", "prints", "emits",
    "saves", "loads", "parses", "validates", "creates", "deletes", "sets", "gets", "handles", "makes", "return", "write", "read", "send", "record", "store",
    "update", "build", "check", "call", "run", "start", "stop", "log", "print", "emit", "save", "load", "parse", "validate", "create", "delete", "set", "get",
    "handle", "make",
];
const ENGLISH_VAGUE: &[&str] =
    &["handle", "handles", "manage", "manages", "process", "processes", "deal", "deals", "misc", "miscellaneous", "utility", "utilities", "helper", "helpers", "stuff", "various", "do", "does"];
const JAPANESE_JOINS: &[&str] = &["し、", "て、", "んで、", "いで、", "また、", "、また", "および", "かつ", "と同時に", "ながら", "たうえで", "た上で", "、さらに", "さらに、", "とともに", "つつ", "しかし"];
/// Spellings that hold a join marker but join no clause (a particle phrase, not a te-form verb).
const JAPANESE_NOT_JOINS: &[&str] = &[
    "について、", "として、", "によって、", "において、", "に対して、", "に関して、", "に際して、", "に従って、", "に沿って、", "に応じて、", "にとって、", "を通して、", "を通じて、",
    "にわたって、", "をもって、", "ただし、", "もし、", "少し、",
];
const JAPANESE_VAGUE: &[&str] = &["処理する", "処理を行う", "扱う", "管理する", "対応する", "色々", "いろいろ", "諸々", "雑多"];

/// What is wrong with a spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SpecProblem {
    Missing,
    Compound,
    Vague,
}

/// The responsibility declaration of one entity.
#[derive(Debug, Clone, Serialize)]
pub struct ResponsibilitySpec {
    pub entity: EntityKind,
    pub name: String,
    pub line: usize,
    pub spec: Option<String>,
    pub problem: Option<SpecProblem>,
    /// The spelling that made it compound or vague.
    pub detail: Option<String>,
}

/// The first sentence of the first paragraph of a doc.
fn first_sentence(doc: &str) -> Option<String> {
    let paragraph: Vec<&str> = doc.lines().map(str::trim).skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty()).collect();
    let text = paragraph.join(" ");
    if text.is_empty() {
        return None;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (n, &(at, c)) in chars.iter().enumerate() {
        let next = chars.get(n + 1).map(|(_, c)| *c);
        let ends = match c {
            '。' => true,
            '.' => next.is_none_or(char::is_whitespace) && !["e.g", "i.e", "etc", "vs"].iter().any(|a| text[..at].ends_with(a)),
            _ => false,
        };
        if ends {
            return Some(text[..at + c.len_utf8()].to_string());
        }
    }
    Some(text)
}

/// The sentence without its asides: brackets and code spans are replaced by a space.
fn without_asides(sentence: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut code = false;
    for c in sentence.chars() {
        match c {
            '`' => {
                code = !code;
                out.push(' ');
            }
            '(' | '（' | '[' | '「' | '『' if !code => depth += 1,
            ')' | '）' | ']' | '」' | '』' if !code && depth > 0 => {
                depth -= 1;
                out.push(' ');
            }
            _ if depth > 0 || code => {}
            _ => out.push(c),
        }
    }
    out
}

fn compound(text: &str) -> Option<String> {
    let lower = format!(" {} ", text.to_lowercase());
    if let Some(join) = ENGLISH_JOINS.iter().find(|j| lower.contains(*j)) {
        return Some(join.trim().to_string());
    }
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if let Some(pair) = words.windows(2).find(|w| w[0] == "and" && ENGLISH_VERBS.contains(&w[1])) {
        return Some(format!("and {}", pair[1]));
    }
    let mut japanese = text.to_string();
    for phrase in JAPANESE_NOT_JOINS {
        japanese = japanese.replace(phrase, " ");
    }
    JAPANESE_JOINS.iter().find(|j| japanese.contains(*j)).map(|j| j.to_string())
}

fn vague(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let first = lower.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty());
    if let Some(word) = first.filter(|w| ENGLISH_VAGUE.contains(w)) {
        return Some(word.to_string());
    }
    if lower.contains(" etc") {
        return Some("etc".to_string());
    }
    JAPANESE_VAGUE.iter().find(|v| text.contains(*v)).map(|v| v.to_string())
}

/// The spec of one entity from its doc.
pub(super) fn spec_of(entity: EntityKind, name: &str, line: usize, doc: Option<&str>) -> ResponsibilitySpec {
    let spec = doc.and_then(first_sentence);
    let (problem, detail) = match &spec {
        None => (Some(SpecProblem::Missing), None),
        Some(sentence) => {
            let plain = without_asides(sentence);
            match (compound(&plain), vague(&plain)) {
                (Some(join), _) => (Some(SpecProblem::Compound), Some(join)),
                (None, Some(word)) => (Some(SpecProblem::Vague), Some(word)),
                (None, None) => (None, None),
            }
        }
    };
    ResponsibilitySpec { entity, name: name.to_string(), line, spec, problem, detail }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(doc: &str) -> Option<SpecProblem> {
        spec_of(EntityKind::Function, "f", 1, Some(doc)).problem
    }

    #[test]
    fn one_clause_passes_and_joined_clauses_are_compound() {
        assert_eq!(problem("Turns the parsed arguments into the run mode.\n\nDetails and more details follow."), None);
        assert_eq!(problem("Reads the ledger and writes the report."), Some(SpecProblem::Compound));
        assert_eq!(problem("Reads the ledger; writes the report."), Some(SpecProblem::Compound));
        assert_eq!(problem("この周期に取り置く数を、割合と持ち越しから決めるため。続きの説明はここに書き、別の文にする。"), None);
        assert_eq!(problem("盤を読んで、配りを決めるため。"), Some(SpecProblem::Compound));
        assert_eq!(problem("宣言について、名を引くため。"), None);
    }

    #[test]
    fn asides_are_not_read_and_vague_verbs_and_missing_docs_are_named() {
        assert_eq!(problem("Picks the slot (reads the table and writes nothing)."), None);
        assert_eq!(problem("Handles the request."), Some(SpecProblem::Vague));
        assert_eq!(problem("要求を処理する。"), Some(SpecProblem::Vague));
        assert_eq!(spec_of(EntityKind::Module, "m", 1, None).problem, Some(SpecProblem::Missing));
    }
}
