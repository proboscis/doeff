//! The defks that the call heads of one Hy file reach, as the judgment of DOEFF126 asks for them (`defk_finder` finds them).

use std::collections::{BTreeMap, BTreeSet};

use doeff_indexer::hy_index::reader::{Form, Node, Reader, StrKind};

use super::bare_calls::{DefkNames, ValueParams};
use super::smells::{children, live, Hy, Scope};

/// The defks one file's call heads reach: the head as written -> the parameter list and types of the defk.
#[derive(Debug, Default)]
pub struct CalledDefks {
    by_head: BTreeMap<String, ValueParams>,
}

impl FromIterator<(String, ValueParams)> for CalledDefks {
    /// From the heads that reach a defk, each with the parameter list and types of that defk.
    fn from_iter<I: IntoIterator<Item = (String, ValueParams)>>(found: I) -> Self {
        CalledDefks { by_head: found.into_iter().collect() }
    }
}

impl CalledDefks {
    /// The heads of `source` whose module-qualified spelling is in `defks`, for a caller that already holds the names it asks about.
    pub fn by_name(source: &str, scope: Scope<'_>, defks: &DefkNames) -> Self {
        call_heads(source)
            .into_iter()
            .filter_map(|head| {
                let qualified = scope.qualify(&head);
                defks.contains(&qualified).then(|| (head, defks.params_of(&qualified).cloned().unwrap_or_default()))
            })
            .collect()
    }

    /// Whether the call head `head` (as written) is a defk.
    pub fn contains(&self, head: &str) -> bool {
        self.by_head.contains_key(head)
    }

    /// The parameter list and types of the defk that `head` reaches.
    pub(super) fn params_of(&self, head: &str) -> Option<&ValueParams> {
        self.by_head.get(head)
    }

    /// The same defks under the module-qualified spelling of their heads, for the judgment of calls to a function's own arguments.
    pub fn names(&self, scope: Scope<'_>) -> DefkNames {
        let mut names = DefkNames::default();
        for (head, params) in &self.by_head {
            names.insert(scope.qualify(head), params.clone());
        }
        names
    }
}

/// The spellings of every call head in one source (symbols only — keywords, methods and literals are not heads), the replacement fields of f-strings included.
pub(super) fn call_heads(source: &str) -> BTreeSet<String> {
    let (shared, _) = super::shared_forms::read(source);
    let forms: &Vec<Form> = &shared;
    let mut heads = BTreeSet::new();
    heads_under(source, forms.iter().collect(), &mut heads);
    heads
}

/// Adds the call heads under `pending` to `heads`.
fn heads_under(source: &str, mut pending: Vec<&Form>, heads: &mut BTreeSet<String>) {
    let hy = Hy { src: source };
    while let Some(form) = pending.pop() {
        if let Some(head) = live(form).and_then(|items| items.first().and_then(|h| hy.head_text(h))) {
            if !head.starts_with(':') && !head.starts_with('.') {
                heads.insert(head.to_string());
            }
        }
        if let Node::Str { kind: StrKind::Format | StrKind::FormatBracket, body } = &form.node {
            for (start, end) in Reader::format_fields(source, body.start, body.end) {
                let field = Reader::new(source, start, end).read_all();
                heads_under(source, field.iter().take(1).collect(), heads);
            }
        }
        pending.extend(children(form));
    }
}
