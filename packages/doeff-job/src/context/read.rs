//! The typed reading of the worker's variables: what is missing or ill-typed is kept, not defaulted.

use std::fmt;

/// A variable that is present but does not have the type it should have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidVar {
    pub name: &'static str,
    pub value: String,
    pub expected: &'static str,
}

/// Every variable the context lacks or holds wrongly. It is never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextError {
    pub missing: Vec<&'static str>,
    pub invalid: Vec<InvalidVar>,
}

impl fmt::Display for ContextError {
    /// The one line that names every variable the context lacks or holds wrongly.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the worker's context cannot be used")?;
        if !self.missing.is_empty() {
            write!(f, "; missing or empty: {}", self.missing.join(", "))?;
        }
        for bad in &self.invalid {
            write!(f, "; {} = {:?} is not {}", bad.name, bad.value, bad.expected)?;
        }
        Ok(())
    }
}

impl std::error::Error for ContextError {}

/// Reads the variables through a lookup and keeps every one that is missing or ill-typed.
pub(super) struct Reader<'a> {
    pub(super) lookup: &'a dyn Fn(&str) -> Option<String>,
    pub(super) missing: Vec<&'static str>,
    pub(super) invalid: Vec<InvalidVar>,
}

impl Reader<'_> {
    /// A text that must be there and not empty.
    pub(super) fn text(&mut self, name: &'static str) -> String {
        match (self.lookup)(name).filter(|value| !value.is_empty()) {
            Some(value) => value,
            None => {
                self.missing.push(name);
                String::new()
            }
        }
    }

    /// A text that may be absent (the empty text counts as absent).
    pub(super) fn optional_text(&mut self, name: &'static str) -> Option<String> {
        (self.lookup)(name).filter(|value| !value.is_empty())
    }

    /// A number that must be there.
    pub(super) fn number<T: std::str::FromStr + Default>(&mut self, name: &'static str, expected: &'static str) -> T {
        let Some(value) = (self.lookup)(name).filter(|value| !value.is_empty()) else {
            self.missing.push(name);
            return T::default();
        };
        value.parse().unwrap_or_else(|_| {
            self.invalid.push(InvalidVar { name, value, expected });
            T::default()
        })
    }

    /// A number that may be absent (absent and empty both mean none).
    pub(super) fn optional_number<T: std::str::FromStr>(&mut self, name: &'static str, expected: &'static str) -> Option<T> {
        let value = (self.lookup)(name).filter(|value| !value.is_empty())?;
        match value.parse() {
            Ok(number) => Some(number),
            Err(_) => {
                self.invalid.push(InvalidVar { name, value, expected });
                None
            }
        }
    }
}
