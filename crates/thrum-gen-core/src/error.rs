//! Structured error and diagnostic contract shared by every crate and surfaced
//! verbatim through the CLI and the command service.

use serde::{Deserialize, Serialize};
use std::fmt;

/// A failure with a stable machine-readable `code` (dotted, e.g. `event.out_of_order`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OntogenError {
    /// Stable dotted identifier. Agents branch on this, never on `message`.
    pub code: String,
    /// Human-readable explanation of what failed.
    pub message: String,
    /// Identifiers of the things involved (structure ids, trait ids, event ids, paths).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
    /// What the caller can do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Further diagnostics that explain the failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

impl OntogenError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        OntogenError { code: code.to_string(), message: message.into(), subjects: Vec::new(), hint: None, diagnostics: Vec::new() }
    }
    pub fn subject(mut self, s: impl Into<String>) -> Self {
        self.subjects.push(s.into());
        self
    }
    pub fn subjects<I: IntoIterator<Item = S>, S: Into<String>>(mut self, it: I) -> Self {
        self.subjects.extend(it.into_iter().map(Into::into));
        self
    }
    pub fn hint(mut self, h: impl Into<String>) -> Self {
        self.hint = Some(h.into());
        self
    }
    pub fn with_diagnostics(mut self, d: Vec<Diagnostic>) -> Self {
        self.diagnostics = d;
        self
    }
}

impl fmt::Display for OntogenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        if !self.subjects.is_empty() {
            write!(f, " (subjects: {})", self.subjects.join(", "))?;
        }
        if let Some(h) = &self.hint {
            write!(f, " — hint: {h}")?;
        }
        Ok(())
    }
}
impl std::error::Error for OntogenError {}

impl From<std::io::Error> for OntogenError {
    fn from(e: std::io::Error) -> Self {
        OntogenError::new("io.failure", e.to_string())
    }
}
impl From<serde_json::Error> for OntogenError {
    fn from(e: serde_json::Error) -> Self {
        OntogenError::new("json.invalid", e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, OntogenError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

/// A non-fatal finding produced by validation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subjects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn new(severity: Severity, code: &str, message: impl Into<String>) -> Self {
        Diagnostic { severity, code: code.to_string(), message: message.into(), subjects: Vec::new(), hint: None }
    }
    pub fn error(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, message)
    }
    pub fn warning(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, message)
    }
    pub fn info(code: &str, message: impl Into<String>) -> Self {
        Self::new(Severity::Info, code, message)
    }
    pub fn subject(mut self, s: impl Into<String>) -> Self {
        self.subjects.push(s.into());
        self
    }
    pub fn hint(mut self, h: impl Into<String>) -> Self {
        self.hint = Some(h.into());
        self
    }
}

/// True when any diagnostic is an error.
pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

/// Turn a diagnostic list into `Err` when it contains errors.
pub fn diagnostics_to_result(code: &str, message: &str, diags: Vec<Diagnostic>) -> Result<Vec<Diagnostic>> {
    if has_errors(&diags) {
        let subjects: Vec<String> = diags.iter().filter(|d| d.severity == Severity::Error).flat_map(|d| d.subjects.iter().cloned()).collect();
        Err(OntogenError::new(code, message).subjects(subjects).with_diagnostics(diags))
    } else {
        Ok(diags)
    }
}
