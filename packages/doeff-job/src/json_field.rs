//! The values of a request's fields, as the rules of `task_claims` and `group_limit` read and write them.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyList, PyString};

/// Whether `value` is an integer; `True` and `False` are not.
pub fn is_integer(value: &Bound<'_, PyAny>) -> bool {
    value.is_instance_of::<PyInt>() && !value.is_instance_of::<PyBool>()
}

/// Whether `value` is an integer of 1 or more, and at most `most` when there is one.
pub fn is_count(value: &Bound<'_, PyAny>, most: Option<i64>) -> PyResult<bool> {
    Ok(is_integer(value) && value.ge(1)? && most.map_or(Ok(true), |most| value.le(most))?)
}

/// Whether `value` is a text that is not empty.
pub fn is_filled_text(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(value.is_instance_of::<PyString>() && value.is_truthy()?)
}

/// `names` sorted and written as a Python list, or `None` when there is none.
pub fn sorted_names<'py>(mut names: impl Iterator<Item = Bound<'py, PyAny>>) -> PyResult<Option<String>> {
    let Some(first) = names.next() else { return Ok(None) };
    let sorted = PyList::new(first.py(), [&first])?;
    for name in names {
        sorted.append(name)?;
    }
    sorted.sort()?;
    Ok(Some(sorted.repr()?.to_string()))
}

/// The keys of `object` outside `known`, sorted and written as a Python list, or `None` when there is none.
pub fn unknown_keys(object: &Bound<'_, PyDict>, known: &[&str]) -> PyResult<Option<String>> {
    sorted_names(object.keys().iter().filter(|key| !key.extract::<&str>().is_ok_and(|key| known.contains(&key))))
}

/// Sets the field `name` when `value` claims something: a claim that was not made (empty, zero, false) leaves no field.
pub fn set_claimed(object: &Bound<'_, PyDict>, name: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
    if value.is_truthy()? { object.set_item(name, value) } else { Ok(()) }
}
