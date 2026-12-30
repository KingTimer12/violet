//! What a run sends.

/// Which part of an editor to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunScope {
    /// The selection, else the statement under the cursor.
    Statement,
    /// Every statement in the editor.
    Script,
    /// A data tab's rows, read again from the first page.
    Data,
    /// How the server would run the statement under the cursor.
    Explain,
    /// The statement under the cursor run and timed by the server; reads
    /// only.
    ExplainAnalyze,
}
