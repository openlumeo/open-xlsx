//! Structured refusals: every failure an agent can hit says what went wrong,
//! where, whether retrying can help, and offers ready-to-run alternatives.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;

/// Machine-readable refusal category. Agents branch on this, never on `why`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    // Intake
    NotAZip,
    FileTooLarge,
    TooManyParts,
    PartTooLarge,
    ExpansionTooLarge,
    SuspiciousCompressionRatio,
    EncryptedPackage,
    UnsupportedCompression,
    UnsafePartName,
    DuplicatePartName,
    TrailingOrLeadingBytes,
    CorruptPart,
    MissingPart,
    InvalidXml,
    // Targeting
    TargetNotFound,
    AmbiguousTarget,
    StaleTarget,
    // Editing
    InvalidOp,
    UnsupportedStructure,
    ProtectedContent,
    WouldBreakReferences,
    // Concurrency / saving
    FileChangedOnDisk,
    FileLockedByOffice,
    FingerprintMismatch,
    IoError,
    NothingToUndo,
    Internal,
}

/// A concrete alternative the agent can run as-is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixOption {
    /// One-line description of what this option does.
    pub label: String,
    /// Ready-to-run edit ops (same JSON format as `commit`). May be empty when
    /// the fix is a different tool call, described in `call`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Value>,
    /// A different tool call to make instead, e.g. {"tool":"open","path":...}.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<Value>,
}

impl FixOption {
    pub fn ops(label: impl Into<String>, ops: Vec<Value>) -> Self {
        Self {
            label: label.into(),
            ops,
            call: None,
        }
    }
    pub fn call(label: impl Into<String>, call: Value) -> Self {
        Self {
            label: label.into(),
            ops: vec![],
            call: Some(call),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub kind: RefusalKind,
    /// Location in agent terms: part name, sheet!cell, op index, file path.
    #[serde(rename = "where", default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Plain-language reason, written for the model.
    pub why: String,
    /// True when the same call can succeed later without changes (e.g. lock released).
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FixOption>,
}

impl Refusal {
    pub fn new(kind: RefusalKind, why: impl Into<String>) -> Self {
        Self {
            kind,
            location: None,
            why: why.into(),
            retryable: false,
            options: vec![],
        }
    }
    pub fn at(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
    pub fn with_option(mut self, opt: FixOption) -> Self {
        self.options.push(opt);
        self
    }
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("refusal serializes")
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = serde_json::to_value(self.kind).ok();
        let kind = kind.as_ref().and_then(|v| v.as_str()).unwrap_or("refusal");
        match &self.location {
            Some(loc) => write!(f, "{kind} at {loc}: {}", self.why),
            None => write!(f, "{kind}: {}", self.why),
        }
    }
}

impl std::error::Error for Refusal {}

pub type Result<T> = std::result::Result<T, Refusal>;

impl From<std::io::Error> for Refusal {
    fn from(e: std::io::Error) -> Self {
        Refusal::new(RefusalKind::IoError, e.to_string())
    }
}
