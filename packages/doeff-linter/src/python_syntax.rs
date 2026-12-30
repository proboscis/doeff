//! Python syntax as the rules read it: the one entry of `doeff_indexer::python_syntax` (every rule and measurement gets its syntax tree from there), with the readings of a tree that only the
//! rules need (annotations written as strings, branches, class fields, string values).

pub use doeff_indexer::python_syntax::{module_in, module_of, parse_module, parse_with_tokens, text_in, ParseError, Unreadable};

pub mod annotations;
pub mod branches;
pub mod fields;
pub mod strings;
