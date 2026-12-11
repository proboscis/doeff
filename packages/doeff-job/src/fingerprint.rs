//! The fingerprint `spec-hash` of a job declaration — the part of [`JobSpec`](crate::job_spec::JobSpec) that needs no Python.
//!
//! The worker stamps the fingerprint on the process it started and the coordinator computes it again from the current declaration and compares, so the
//! string must be the same value the Hy implementation (doeff_cluster._shared.intent.job_model `JobSpec.fingerprint`) computed: a sha256 of a compact
//! JSON array, cut to 16 hex digits. The JSON spelling is Python's `json.dumps(..., ensure_ascii=False, separators=(",", ":"))`; serde_json's compact
//! writer gives the same bytes for strings (quote, backslash and control characters escaped, everything else raw UTF-8) and for the integers and booleans
//! that appear here.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// The places a child's entry module can live (the newer place first). A job's `entry` is a module name under one of them.
pub const CHILD_ENTRY_PLACES: [&str; 2] = ["doeff_cluster._worker.entry", "doeff_cluster.worker.entry"];

/// The place a root without a place field in its completion marker has (a worker that prepared it before the field existed; every doeff of that time
/// resolves the second place's names). It is also the place the fingerprint spells the entry in, so renaming the place never restarts a service.
pub const LEGACY_ENTRY_PLACE: &str = "doeff_cluster.worker.entry";

/// `entry` (a module name under one of [`CHILD_ENTRY_PLACES`]) spelled under `place`. `place = None` and a name outside the places come back unchanged.
pub fn entry_at(entry: &str, place: Option<&str>) -> String {
    if let Some(place) = place {
        for known in CHILD_ENTRY_PLACES {
            if let Some(rest) = entry.strip_prefix(known).filter(|rest| rest.starts_with('.')) {
                return format!("{place}{rest}");
            }
        }
    }
    entry.to_string()
}

/// The fields that make up the fingerprint. Everything else in a JobSpec is not compared.
pub struct Materials<'a> {
    pub name: &'a str,
    pub entry: &'a str,
    pub args: &'a [String],
    pub revision: &'a str,
    pub once: bool,
    pub runtime_env: Option<&'a str>,
    pub environ: &'a [(String, String)],
    pub content: Option<&'a str>,
    /// The declared Rust executable `(source, ref, sha256)`; absent for every job that runs a Python entry.
    pub binary: Option<(&'a str, &'a str, &'a str)>,
}

fn strings(items: &[String]) -> Value {
    Value::Array(items.iter().map(|s| Value::String(s.clone())).collect())
}

/// Reject what Python and serde_json would spell differently (a float: `1e+22` against `1e22`). The runtime env the senders write holds strings,
/// integers, booleans, lists and objects only.
fn reject_floats(value: &Value) -> Result<(), String> {
    match value {
        Value::Number(n) if !(n.is_i64() || n.is_u64()) => Err(format!("the runtime env holds a number that is not an integer: {n}")),
        Value::Array(items) => items.iter().try_for_each(reject_floats),
        Value::Object(map) => map.values().try_for_each(reject_floats),
        _ => Ok(()),
    }
}

/// The runtime env's JSON (a normalized string) with every repo's `commit` removed and the keys sorted — the material of a job that has a content key (the
/// content key carries the commit's effect).
pub fn env_without_commits(runtime_env: &str) -> Result<String, String> {
    let declared: Value = serde_json::from_str(runtime_env).map_err(|e| format!("the runtime env is not JSON: {e}"))?;
    reject_floats(&declared)?;
    let Value::Object(mut declared) = declared else {
        return Err("the runtime env is a JSON object".to_string());
    };
    let repos = match declared.get("repos") {
        None => Vec::new(),
        Some(Value::Array(repos)) => repos
            .iter()
            .map(|repo| match repo {
                Value::Object(fields) => Ok(Value::Object(fields.iter().filter(|(k, _)| k.as_str() != "commit").map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>())),
                _ => Err("an element of the runtime env repos is a JSON object".to_string()),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("the runtime env repos is an array".to_string()),
    };
    declared.insert("repos".to_string(), Value::Array(repos));
    serde_json::to_string(&Value::Object(declared)).map_err(|e| e.to_string())
}

/// The fingerprint: the first 16 hex digits of the sha256 of the compact JSON of the materials.
///
/// Without a content key the materials are `[name, entry, args, revision, once]`; with one the revision and the repos' commits are replaced by the key:
/// `["content", name, entry, args, once, content]`. The runtime env follows when it is not empty, then the environ (a list of `[name, value]` pairs)
/// when it is not empty, then `["binary", source, ref, sha256]` when the job declares a Rust executable (nothing is added without one, so every job that
/// has no binary keeps the fingerprint it had). The entry is spelled under [`LEGACY_ENTRY_PLACE`].
pub fn fingerprint(m: &Materials<'_>) -> Result<String, String> {
    let entry = entry_at(m.entry, Some(LEGACY_ENTRY_PLACE));
    let mut items: Vec<Value> = Vec::new();
    let runtime = m.runtime_env.filter(|text| !text.is_empty());
    match m.content {
        None => {
            items.push(Value::String(m.name.to_string()));
            items.push(Value::String(entry));
            items.push(strings(m.args));
            items.push(Value::String(m.revision.to_string()));
            items.push(Value::Bool(m.once));
            if let Some(text) = runtime {
                items.push(Value::String(text.to_string()));
            }
        }
        Some(content) => {
            items.push(Value::String("content".to_string()));
            items.push(Value::String(m.name.to_string()));
            items.push(Value::String(entry));
            items.push(strings(m.args));
            items.push(Value::Bool(m.once));
            items.push(Value::String(content.to_string()));
            if let Some(text) = runtime {
                items.push(Value::String(env_without_commits(text)?));
            }
        }
    }
    if !m.environ.is_empty() {
        items.push(Value::Array(
            m.environ.iter().map(|(k, v)| Value::Array(vec![Value::String(k.clone()), Value::String(v.clone())])).collect(),
        ));
    }
    if let Some((source, reference, sha256)) = m.binary {
        items.push(Value::Array(vec![
            Value::String("binary".to_string()),
            Value::String(source.to_string()),
            Value::String(reference.to_string()),
            Value::String(sha256.to_string()),
        ]));
    }
    let text = serde_json::to_string(&Value::Array(items)).map_err(|e| e.to_string())?;
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        hex.push_str(&format!("{byte:02x}"));
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain<'a>(name: &'a str, entry: &'a str, args: &'a [String], revision: &'a str) -> Materials<'a> {
        Materials { name, entry, args, revision, once: false, runtime_env: None, environ: &[], content: None, binary: None }
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    // The three values below were computed by the Hy JobSpec before it moved (tests/test_spec_hash.hy GOLDEN, doeff-agent-tools 7fbbfa9).
    #[test]
    fn a_plain_job_has_the_fingerprint_the_hy_spec_gave() {
        let args = s(&["x", "y"]);
        assert_eq!(fingerprint(&plain("a", "m", &args, "r1")).unwrap(), "94f50811d9bce4fd");
    }

    #[test]
    fn a_job_with_once_a_runtime_env_and_an_environ_has_the_fingerprint_the_hy_spec_gave() {
        let args = s(&["x", "y"]);
        let environ = vec![("A".to_string(), "1".to_string()), ("B".to_string(), "ü".to_string())];
        let m = Materials { once: true, runtime_env: Some("{\"k\":1}"), environ: &environ, ..plain("a", "m", &args, "r1") };
        assert_eq!(fingerprint(&m).unwrap(), "dec1fef94656ce60");
    }

    #[test]
    fn the_fields_that_are_not_compared_are_not_in_the_materials() {
        let args: Vec<String> = Vec::new();
        assert_eq!(fingerprint(&plain("t/1", "m", &args, "r2")).unwrap(), "72d20e1c2eced251");
    }

    #[test]
    fn the_entry_is_spelled_under_the_legacy_place() {
        let args: Vec<String> = Vec::new();
        let new = fingerprint(&plain("a", "doeff_cluster._worker.entry.job_entry", &args, "r")).unwrap();
        let old = fingerprint(&plain("a", "doeff_cluster.worker.entry.job_entry", &args, "r")).unwrap();
        assert_eq!(new, old);
    }

    #[test]
    fn entry_at_moves_a_known_place_and_leaves_the_rest() {
        assert_eq!(entry_at("doeff_cluster.worker.entry.job_entry", Some("doeff_cluster._worker.entry")), "doeff_cluster._worker.entry.job_entry");
        assert_eq!(entry_at("doeff_cluster._worker.entry.job_entry", None), "doeff_cluster._worker.entry.job_entry");
        assert_eq!(entry_at("other.module", Some("doeff_cluster._worker.entry")), "other.module");
        // a name that only starts with the place's text is not under it
        assert_eq!(entry_at("doeff_cluster.worker.entryx", Some("p")), "doeff_cluster.worker.entryx");
    }

    #[test]
    fn a_content_key_replaces_the_revision_and_the_commits() {
        let args = s(&["service"]);
        let env_a = r#"{"repos": [{"commit": "aaa", "name": "r"}], "python": "3.14"}"#;
        let env_b = r#"{"python": "3.14", "repos": [{"name": "r", "commit": "bbb"}]}"#;
        let with = |env, revision| Materials { content: Some("sha256:k"), runtime_env: Some(env), ..plain("a", "m", &args, revision) };
        assert_eq!(fingerprint(&with(env_a, "r1")).unwrap(), fingerprint(&with(env_b, "r2")).unwrap());
        // without a content key the commit is part of the runtime env text and the revision is a material
        let without = |env, revision| Materials { runtime_env: Some(env), ..plain("a", "m", &args, revision) };
        assert_ne!(fingerprint(&without(env_a, "r1")).unwrap(), fingerprint(&without(env_b, "r1")).unwrap());
    }

    #[test]
    fn env_without_commits_sorts_keys_and_adds_the_repos_key() {
        assert_eq!(env_without_commits(r#"{"b": 1, "a": "ü"}"#).unwrap(), r#"{"a":"ü","b":1,"repos":[]}"#);
        assert_eq!(env_without_commits(r#"{"repos": [{"name": "r", "commit": "c", "url": "u"}]}"#).unwrap(), r#"{"repos":[{"name":"r","url":"u"}]}"#);
    }

    #[test]
    fn env_without_commits_refuses_what_python_would_spell_differently() {
        assert!(env_without_commits(r#"{"x": 1.5}"#).is_err());
        assert!(env_without_commits("[1]").is_err());
        assert!(env_without_commits(r#"{"repos": [1]}"#).is_err());
        assert!(env_without_commits("not json").is_err());
    }

    #[test]
    fn an_empty_runtime_env_text_is_no_runtime_env() {
        let args = s(&["x"]);
        let empty = Materials { runtime_env: Some(""), ..plain("a", "m", &args, "r") };
        assert_eq!(fingerprint(&empty).unwrap(), fingerprint(&plain("a", "m", &args, "r")).unwrap());
    }

    #[test]
    fn a_binary_adds_one_item_at_the_end_and_a_job_without_one_keeps_its_fingerprint() {
        let args = s(&["x"]);
        let plain_print = fingerprint(&plain("a", "m", &args, "r")).unwrap();
        let with = |sha: &'static str| Materials { binary: Some(("oci", "reg/x:1", sha)), ..plain("a", "m", &args, "r") };
        assert_ne!(fingerprint(&with("aa")).unwrap(), plain_print);
        assert_ne!(fingerprint(&with("aa")).unwrap(), fingerprint(&with("bb")).unwrap());
        assert_eq!(fingerprint(&with("aa")).unwrap(), fingerprint(&with("aa")).unwrap());
    }
}
