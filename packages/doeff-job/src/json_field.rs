//! One value of a request's field, before anything is known about its type.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyString};

/// The value JSON gave a field. A field that was left out is `None` of Python.
pub struct FieldValue<'a, 'py>(pub &'a Bound<'py, PyAny>);

impl FieldValue<'_, '_> {
    /// Whether it is an integer (a truth value is not).
    pub fn is_integer(&self) -> bool {
        self.0.is_instance_of::<PyInt>() && !self.0.is_instance_of::<PyBool>()
    }

    /// Whether it is an integer from 1 to `most` (without an upper bound when that is `None`).
    pub fn is_count(&self, most: Option<i64>) -> PyResult<bool> {
        Ok(self.is_integer() && self.0.ge(1)? && most.map_or(Ok(true), |most| self.0.le(most))?)
    }

    /// Whether it is a text that is not empty.
    pub fn is_filled_text(&self) -> PyResult<bool> {
        Ok(self.0.is_instance_of::<PyString>() && self.0.is_truthy()?)
    }

    /// Writes the value as the field `name` of `object`, or no field when the value is empty (zero and false are empty): that claim was not made.
    pub fn write_claim(&self, object: &Bound<'_, PyDict>, name: &str) -> PyResult<()> {
        if self.0.is_truthy()? {
            object.set_item(name, self.0)
        } else {
            Ok(())
        }
    }
}
