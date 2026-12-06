//! One receipt format for every edit in every format.

use crate::package::Fingerprint;
use crate::refusal::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RECEIPT_SCHEMA: &str = "lumeo.receipt/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartChange {
    pub part: String,
    pub kind: PartChangeKind,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

/// Why an item changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The agent asked for it directly.
    Requested,
    /// Moved by a structural edit (e.g. rows inserted above).
    Shifted,
    /// Rewritten so it keeps pointing at the same thing (reference repair).
    Repaired,
    /// Recomputed value (formula recalculation).
    Recalculated,
    /// Side effect the agent should review.
    SideEffect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemChange {
    /// Agent-facing address, e.g. "Sheet1!B12", "paragraph:14", "slide:3/shape:Title 1".
    pub location: String,
    /// e.g. "value", "formula", "text", "range_ref", "style".
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
    pub cause: Cause,
    /// Index into the submitted ops, when attributable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub schema: String,
    pub format: String,
    /// True for `plan` (nothing written), false for `commit`.
    pub dry_run: bool,
    pub fingerprint_before: Fingerprint,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_after: Option<Fingerprint>,
    /// Op ids applied (for idempotent retries).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub op_ids: Vec<String>,
    pub parts: Vec<PartChange>,
    pub items: Vec<ItemChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Ops skipped because their id was already applied.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_duplicate_ops: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refusal>,
}

impl Receipt {
    pub fn new(format: &str, dry_run: bool, before: Fingerprint) -> Self {
        Self {
            schema: RECEIPT_SCHEMA.to_string(),
            format: format.to_string(),
            dry_run,
            fingerprint_before: before,
            fingerprint_after: None,
            op_ids: vec![],
            parts: vec![],
            items: vec![],
            warnings: vec![],
            skipped_duplicate_ops: vec![],
            refused: vec![],
        }
    }

    /// Short plain-language summary for humans and model context.
    pub fn summary(&self) -> String {
        let requested = self
            .items
            .iter()
            .filter(|i| i.cause == Cause::Requested)
            .count();
        let other = self.items.len() - requested;
        let verb = if self.dry_run {
            "would change"
        } else {
            "changed"
        };
        format!(
            "{verb} {requested} requested item(s) and {other} dependent item(s) across {} part(s){}",
            self.parts.len(),
            if self.warnings.is_empty() { String::new() } else { format!("; {} warning(s)", self.warnings.len()) }
        )
    }
}
