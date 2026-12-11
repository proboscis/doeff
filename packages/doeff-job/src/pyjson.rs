//! Python's `json.dumps` for the values a declaration row holds, written without Python's `json` module.
//!
//! The coordinator spells some JSON into fingerprints and keys (the runtime env text a job is compared by, the identity hash of a Program job), so the
//! bytes must be the ones `json.dumps(value, sort_keys=True, ensure_ascii=False)` made: keys sorted by code point, strings escaped only for the quote,
//! the backslash and the control characters, integers as written, floats as Python's `repr`. The separators are either Python's defaults (`", "` and
//! `": "`) or the compact pair (`","` and `":"`).

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};

/// A JSON value read from a Python object. Integers and floats keep the text Python spells them with.
pub enum Jv {
    Null,
    Bool(bool),
    Int(String),
    Float(String),
    Str(String),
    List(Vec<Jv>),
    Dict(Vec<(String, Jv)>),
}

/// Read a Python object the way `json.dumps` reads it: `None`, `bool`, `int`, `float`, `str`, `list` / `tuple` and `dict` with string keys. Anything
/// else is a `TypeError` with the message Python gives.
pub fn from_py(obj: &Bound<'_, PyAny>) -> PyResult<Jv> {
    if obj.is_none() {
        return Ok(Jv::Null);
    }
    if obj.is_instance_of::<PyBool>() {
        return Ok(Jv::Bool(obj.extract::<bool>()?));
    }
    if obj.is_instance_of::<PyInt>() {
        return Ok(Jv::Int(obj.str()?.to_string()));
    }
    if obj.is_instance_of::<PyFloat>() {
        let value: f64 = obj.extract()?;
        let text = if value.is_nan() {
            "NaN".to_string()
        } else if value.is_infinite() {
            if value > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() }
        } else {
            obj.repr()?.to_string()
        };
        return Ok(Jv::Float(text));
    }
    if obj.is_instance_of::<PyString>() {
        return Ok(Jv::Str(obj.extract::<String>()?));
    }
    if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        let mut items = Vec::new();
        for item in obj.try_iter()? {
            items.push(from_py(&item?)?);
        }
        return Ok(Jv::List(items));
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        let mut rows = Vec::new();
        for (key, value) in dict.iter() {
            if !key.is_instance_of::<PyString>() {
                return Err(PyTypeError::new_err(format!("keys must be str, int, float, bool or None, not {}", key.get_type().name()?)));
            }
            rows.push((key.extract::<String>()?, from_py(&value)?));
        }
        return Ok(Jv::Dict(rows));
    }
    Err(PyTypeError::new_err(format!("Object of type {} is not JSON serializable", obj.get_type().name()?)))
}

fn escape(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `spaced` picks Python's default separators; otherwise the compact ones. Keys are sorted by code point when `sort_keys` is set, else kept in the order read.
pub fn dumps(value: &Jv, sort_keys: bool, spaced: bool) -> String {
    let mut out = String::new();
    write(value, sort_keys, spaced, &mut out);
    out
}

fn write(value: &Jv, sort_keys: bool, spaced: bool, out: &mut String) {
    let (item_sep, key_sep) = if spaced { (", ", ": ") } else { (",", ":") };
    match value {
        Jv::Null => out.push_str("null"),
        Jv::Bool(true) => out.push_str("true"),
        Jv::Bool(false) => out.push_str("false"),
        Jv::Int(text) | Jv::Float(text) => out.push_str(text),
        Jv::Str(text) => escape(text, out),
        Jv::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(item_sep);
                }
                write(item, sort_keys, spaced, out);
            }
            out.push(']');
        }
        Jv::Dict(rows) => {
            let mut order: Vec<&(String, Jv)> = rows.iter().collect();
            if sort_keys {
                order.sort_by(|a, b| a.0.cmp(&b.0));
            }
            out.push('{');
            for (index, (key, item)) in order.into_iter().enumerate() {
                if index > 0 {
                    out.push_str(item_sep);
                }
                escape(key, out);
                out.push_str(key_sep);
                write(item, sort_keys, spaced, out);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(rows: Vec<(&str, Jv)>) -> Jv {
        Jv::Dict(rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    #[test]
    fn keys_are_sorted_and_the_separators_follow_the_flag() {
        let value = d(vec![("b", Jv::Int("1".into())), ("a", Jv::List(vec![Jv::Null, Jv::Bool(true), Jv::Str("x".into())]))]);
        assert_eq!(dumps(&value, true, true), r#"{"a": [null, true, "x"], "b": 1}"#);
        assert_eq!(dumps(&value, true, false), r#"{"a":[null,true,"x"],"b":1}"#);
        assert_eq!(dumps(&value, false, false), r#"{"b":1,"a":[null,true,"x"]}"#);
    }

    #[test]
    fn strings_are_escaped_the_way_python_does_with_ensure_ascii_off() {
        assert_eq!(dumps(&Jv::Str("a\"b\\c\n\t\u{1}é\u{7f}".into()), true, false), "\"a\\\"b\\\\c\\n\\t\\u0001é\u{7f}\"");
    }

    #[test]
    fn keys_sort_by_code_point() {
        let value = d(vec![("é", Jv::Null), ("z", Jv::Null), ("B", Jv::Null)]);
        assert_eq!(dumps(&value, true, false), r#"{"B":null,"z":null,"é":null}"#);
    }

    #[test]
    fn empty_containers() {
        assert_eq!(dumps(&Jv::List(vec![]), true, true), "[]");
        assert_eq!(dumps(&Jv::Dict(vec![]), true, true), "{}");
    }
}
