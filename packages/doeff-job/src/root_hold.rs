//! Why an environment root stays whatever the limit: the named reasons a worker writes to its log and to a refusal.

use std::collections::HashSet;

use pyo3::prelude::*;

use crate::root_info::Root;
use crate::root_sweep::recent;
use crate::runtime_env::ENV_KEY_PREFIX;

/// The part of a worker's `PinSources` that says why it pins a root.
#[derive(FromPyObject)]
pub struct PinSources {
    desired: HashSet<String>,
    running: HashSet<String>,
    warm: HashSet<String>,
    preparing: HashSet<String>,
}

/// A root a sweep may not remove, with the names of the reasons.
#[pyclass(frozen, get_all, eq, skip_from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootHold {
    key: String,
    bytes: i64,
    reasons: Vec<&'static str>,
}

/// The pins a sweep reads, by who holds them.
struct Pins {
    /// Every pinned key, whoever holds it.
    all: HashSet<String>,
    /// This worker's own pins by reason, when it says them.
    sources: Option<PinSources>,
    /// The pins of the other workers that share the roots.
    others: HashSet<String>,
    /// The roots processes outside the workers use.
    users: HashSet<String>,
    /// The roots being prepared or waiting for it.
    preparing: HashSet<String>,
}

impl Pins {
    /// The names of what pins `key` in a fixed order, or "pinned" alone when no holder says why.
    fn reasons(&self, key: &str) -> Vec<&'static str> {
        let declared = |of: fn(&PinSources) -> &HashSet<String>| self.sources.as_ref().is_some_and(|sources| of(sources).contains(key));
        let named = [
            ("desired", declared(|s| &s.desired)),
            ("running", declared(|s| &s.running)),
            ("warm", declared(|s| &s.warm)),
            ("preparing", declared(|s| &s.preparing) || self.preparing.contains(key)),
            ("other-generation", self.others.contains(key)),
            ("in-use", self.users.contains(key)),
        ];
        let mut reasons: Vec<&'static str> = named.iter().filter(|(_, holds)| *holds).map(|(name, _)| *name).collect();
        if reasons.is_empty() && self.all.contains(key) {
            reasons.push("pinned");
        }
        reasons
    }
}

/// The roots that stay whatever the limit, the largest first.
fn holds(roots: &[Root], pins: &Pins) -> Vec<RootHold> {
    let recent = recent(roots);
    let hold = |root: &Root| match root {
        Root::Strange { key, bytes } => Some(RootHold { key: key.clone(), bytes: *bytes, reasons: vec!["unowned"] }),
        Root::Owned(root) => {
            let mut reasons = pins.reasons(&root.key);
            if recent.contains(root.key.as_str()) {
                reasons.push("recent-per-project");
            }
            (!reasons.is_empty()).then(|| RootHold { key: root.key.clone(), bytes: root.bytes, reasons })
        }
    };
    let mut held: Vec<RootHold> = roots.iter().filter_map(hold).collect();
    held.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.key.cmp(&b.key)));
    held
}

/// The roots a sweep may not remove, the largest first.
#[pyfunction]
#[pyo3(signature = (roots, pinned, sources = None, others = HashSet::new(), users = HashSet::new(), preparing = HashSet::new()))]
#[allow(clippy::needless_pass_by_value)]
pub fn held_roots(
    roots: Vec<Root>, pinned: HashSet<String>, sources: Option<PinSources>, others: HashSet<String>, users: HashSet<String>, preparing: HashSet<String>,
) -> Vec<RootHold> {
    holds(&roots, &Pins { all: pinned, sources, others, users, preparing })
}

/// The line that names the first `limit` holds.
#[pyfunction]
#[pyo3(signature = (holds, limit = 8))]
#[allow(clippy::needless_pass_by_value)]
pub fn held_roots_summary(holds: Vec<PyRef<'_, RootHold>>, limit: usize) -> String {
    let named = |hold: &PyRef<'_, RootHold>| {
        let short: String = hold.key.strip_prefix(ENV_KEY_PREFIX).unwrap_or(&hold.key).chars().take(8).collect();
        format!("{short}({}MiB:{})", hold.bytes / (1024 * 1024), hold.reasons.join(","))
    };
    let mut parts: Vec<String> = holds.iter().take(limit).map(named).collect();
    if holds.len() > limit {
        parts.push(format!("+{}", holds.len() - limit));
    }
    parts.join(", ")
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<RootHold>()?;
    m.add_function(wrap_pyfunction!(held_roots, m)?)?;
    m.add_function(wrap_pyfunction!(held_roots_summary, m)?)
}
