//! Decides from the staged files' answer alone whether the HEAD version can change the judgment.

use super::{blocking_violations, criticals_to_stop, empty_report, major_warning_counts, relative_to_root};
use serde_json::Value;

/// Why a report has no measurement of the HEAD version (written to the report output, so it is not read as a HEAD version with no violations).
pub(super) const HEAD_NOT_NEEDED: &str = "not measured: the staged files have no critical, no major warning and no error outside the staged paths, so the HEAD version cannot change the judgment";

/// Pure: whether the judgment is the same for every HEAD version, or as Err why the staged files' answer (`tip`) cannot be read.
///
/// The HEAD version is compared with three things of the staged files only: their criticals, their major warnings per rule, their errors outside the staged paths. With none of them,
/// whatever HEAD has, nothing can be new; an error in a staged path stops whether HEAD has it or not.
pub(super) fn decided_without_head(tip: &Value, staged: &[String]) -> Result<bool, String> {
    let outside = |v: &Value| !staged.iter().any(|p| p == relative_to_root(tip, v["path"].as_str().unwrap_or("")));
    Ok(criticals_to_stop(&empty_report(), tip, |_| true)?.is_empty() && major_warning_counts(tip).is_empty() && !blocking_violations(tip).into_iter().any(outside))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decided(severity: &str, level: &str, path: &str) -> bool {
        let hit = json!({ "path": path, "rule": "DOEFF016", "message": "m", "severity": severity, "level": level });
        decided_without_head(&json!({ "root": "/r", "violations": [hit] }), &["a.py".to_string()]).unwrap()
    }

    /// Each of the three things HEAD is compared with asks for the HEAD version; an error in a staged path and a minor warning do not.
    #[test]
    fn commit_hook_only_what_is_compared_with_head_asks_for_head() {
        assert!(!decided("error", "critical", "/r/a.py"));
        assert!(!decided("warning", "critical", "/r/a.py"));
        assert!(!decided("warning", "major", "/r/a.py"));
        assert!(!decided("error", "major", "/r/b.py"));
        assert!(decided("error", "major", "/r/a.py"));
        assert!(decided("warning", "minor", "/r/b.py"));
    }

    /// An answer that is not a report is not read as one without violations.
    #[test]
    fn commit_hook_an_answer_without_violations_array_decides_nothing() {
        assert!(decided_without_head(&json!({}), &[]).is_err());
    }
}
