//! Changes the SQL editor makes to its text: commenting lines out, and
//! finding text.

use std::ops::Range;

/// The text after an edit, and the byte range to select in it.
#[derive(Debug, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub selection: Range<usize>,
}
