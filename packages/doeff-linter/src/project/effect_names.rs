//! The names of effects traced to the module that defines them.

use std::collections::BTreeMap;

/// A reading that resolves an effect's name (fully qualified) to the canonical name of its defining origin (the resolver of `crate::origins`), and the spellings that could not be resolved. The keys, table matching and layer judgments of DOEFF143, 157, 164, 167 and 206
/// read the names resolved here, on both the clause side and the table-row side (they do not match by import spelling — merely re-importing the same effect from an entry that re-exports it
/// changed the key and table rows stopped matching).
pub(super) struct EffectNames<'a> {
    pub(super) origins: crate::origins::Origins<'a>,
    /// Spellings that could not be resolved -> where first seen.
    pub(super) unresolved: BTreeMap<String, String>,
}

impl<'a> EffectNames<'a> {
    pub(super) fn new(origins: crate::origins::Origins<'a>) -> Self {
        Self { origins, unresolved: BTreeMap::new() }
    }

    /// The canonical name for the spelling `written` (a name written in file `from` — if none, looked up from the root origin only). If it cannot be resolved, the spelling is returned as is and the fact that it could not be resolved is
    /// remembered (shown in the findings — it does not silently fall back to the spelling).
    pub(super) fn name(&mut self, written: &str, from: Option<&str>, at: impl FnOnce() -> String) -> String {
        match self.origins.origin_from(written, from) {
            Some(origin) => origin,
            None => {
                self.unresolved.entry(written.to_string()).or_insert_with(at);
                written.to_string()
            }
        }
    }

    /// For a key `<path>::<handler>::<effect>` (a key without `::` is the effect's fully qualified name itself), the key with the effect part resolved to the canonical name.
    pub(super) fn key(&mut self, key: &str, at: impl FnOnce() -> String) -> String {
        match key.rsplit_once("::") {
            Some((place, effect)) => {
                let file = place.split("::").next();
                format!("{}::{}", place, self.name(effect, file, at))
            }
            None => self.name(key, None, at),
        }
    }

    /// A table (key -> reason) with keys resolved to canonical names, and the mapping from resolved key -> key written in the table. If two rows hit the same canonical key, it is reported.
    pub(super) fn table(&mut self, table: &BTreeMap<String, String>, dir: Option<&str>, problems: &mut Vec<String>) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
        let mut out = BTreeMap::new();
        let mut written = BTreeMap::new();
        let shown = dir.unwrap_or("-");
        for (key, reason) in table {
            let canonical = self.key(key, || format!("table {} row {}", shown, key));
            if let Some(first) = written.insert(canonical.clone(), key.clone()) {
                problems.push(format!("rows {} and {} of table {} get the same key {} by the effect's defining-origin name — merge them into one row", first, key, shown, canonical));
            }
            out.insert(canonical, reason.clone());
        }
        (out, written)
    }

    /// Findings for the spellings that could not be resolved (one line per spelling).
    pub(super) fn problems(&self) -> Vec<String> {
        self.unresolved
            .iter()
            .map(|(written, at)| {
                format!("cannot resolve the defining origin of effect {} ({}) — neither the defining module's file nor a re-export leading to it was found. Matched by the spelling as written", written, at)
            })
            .collect()
    }
}
