//! The agent-facing contract shared by every format, and a `Session` that adds
//! all-or-nothing commits, dry-run plans, idempotent op ids, revisions,
//! checkpoints/undo, verification and guarded saves on top of any engine.

use crate::package::{diff_parts, Fingerprint, Package};
use crate::receipt::Receipt;
use crate::refusal::{FixOption, Refusal, RefusalKind, Result};
use crate::save::{save_atomic, SaveGuard};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    /// Stable id, e.g. "package.reopens", "xlsx.stale_ranges", "acct.trial_balance".
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FixOption>,
}

impl Check {
    pub fn pass(name: &str, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Pass,
            detail: detail.into(),
            locations: vec![],
            options: vec![],
        }
    }
    pub fn fail(name: &str, detail: impl Into<String>, locations: Vec<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Fail,
            detail: detail.into(),
            locations,
            options: vec![],
        }
    }
    pub fn warn(name: &str, detail: impl Into<String>, locations: Vec<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Warn,
            detail: detail.into(),
            locations,
            options: vec![],
        }
    }
    pub fn skipped(name: &str, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: CheckStatus::Skipped,
            detail: detail.into(),
            locations: vec![],
            options: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub passed: bool,
    pub checks: Vec<Check>,
}

impl VerifyReport {
    pub fn from_checks(checks: Vec<Check>) -> Self {
        let passed = !checks.iter().any(|c| c.status == CheckStatus::Fail);
        Self { passed, checks }
    }
}

/// Implemented once per format (xlsx, docx, pptx).
/// `Any` lets callers reach format-specific methods through `Session::amend`
/// (e.g. `(engine as &mut dyn Any).downcast_mut::<XlsxEngine>()`).
pub trait FormatEngine: std::any::Any + Send + Sync {
    fn format(&self) -> &'static str;
    /// Current package state (including applied edits).
    fn package(&self) -> &Package;
    /// Compact, token-budgeted map of the document with stable ids.
    fn outline(&self, budget_tokens: usize) -> Result<Value>;
    /// Read content at a target (format-specific addressing), paged.
    fn read(&self, target: &str, offset: usize, limit: usize) -> Result<Value>;
    /// Search text/values (and formulas where relevant).
    fn find(&self, query: &str, options: &Value) -> Result<Value>;
    /// Dependencies / provenance of a target.
    fn explain(&self, target: &str) -> Result<Value>;
    /// Apply ops in order, recording item changes. May leave `self` partially
    /// modified on error; `Session` only ever calls this on a scratch clone.
    fn apply(&mut self, ops: &[Value], receipt: &mut Receipt) -> Result<()>;
    /// Format-specific checks (stale ranges, formula errors, accounting...).
    fn verify(&self) -> Result<Vec<Check>>;
    /// JSON Schema (or example list) of supported ops, for tool descriptions.
    fn op_schema(&self) -> Value;
    fn box_clone(&self) -> Box<dyn FormatEngine>;
    fn to_bytes(&self) -> Result<Vec<u8>> {
        self.package().to_bytes()
    }
}

/// Package-level checks every format gets.
pub fn core_checks(pkg: &Package) -> Vec<Check> {
    let mut checks = vec![];
    match crate::rels::dangling_targets(pkg) {
        Ok(d) if d.is_empty() => checks.push(Check::pass(
            "package.relationships",
            "every internal relationship resolves",
        )),
        Ok(d) => checks.push(Check::fail(
            "package.relationships",
            format!("{} relationship(s) point at missing parts", d.len()),
            d.iter()
                .map(|e| format!("{} -> {}", e.source, e.rel.target))
                .collect(),
        )),
        Err(r) => checks.push(Check::fail("package.relationships", r.why, vec![])),
    }
    match crate::content_types::ContentTypes::load(pkg) {
        Ok(ct) => {
            let untyped = ct.untyped_parts(pkg);
            if untyped.is_empty() {
                checks.push(Check::pass(
                    "package.content_types",
                    "every part has a content type",
                ));
            } else {
                checks.push(Check::fail(
                    "package.content_types",
                    "parts without a content type",
                    untyped,
                ));
            }
        }
        Err(r) => checks.push(Check::fail("package.content_types", r.why, vec![])),
    }
    let mut bad_xml = vec![];
    for info in pkg.parts_info() {
        if info.state == "original" || info.state == "deleted" {
            continue;
        }
        let lower = info.name.to_ascii_lowercase();
        if lower.ends_with(".xml") || lower.ends_with(".rels") {
            match pkg.part_str(&info.name) {
                Ok(s) => {
                    if let Err(e) = crate::xml::check_well_formed(&s) {
                        bad_xml.push(format!("{}: {e}", info.name));
                    }
                }
                Err(r) => bad_xml.push(format!("{}: {}", info.name, r.why)),
            }
        }
    }
    if bad_xml.is_empty() {
        checks.push(Check::pass(
            "package.xml_well_formed",
            "every edited XML part is well formed",
        ));
    } else {
        checks.push(Check::fail(
            "package.xml_well_formed",
            "edited XML parts are malformed",
            bad_xml,
        ));
    }
    match pkg.to_bytes() {
        Ok(_) => checks.push(Check::pass(
            "package.reopens",
            "the saved package reopens under the same limits",
        )),
        Err(r) => checks.push(Check::fail("package.reopens", r.why, vec![])),
    }
    checks
}

struct Checkpoint {
    engine: Box<dyn FormatEngine>,
    revision: u64,
    op_ids: HashSet<String>,
}

/// A stateful editing session over one document.
pub struct Session {
    engine: Box<dyn FormatEngine>,
    revision: u64,
    applied_op_ids: HashSet<String>,
    history: Vec<Checkpoint>,
    max_history: usize,
    path: Option<PathBuf>,
    /// Fingerprint of the file on disk when opened / last saved.
    disk_fingerprint: Option<Fingerprint>,
}

impl Session {
    pub fn new(engine: Box<dyn FormatEngine>, path: Option<PathBuf>) -> Self {
        let disk_fingerprint = path
            .as_ref()
            .map(|_| engine.package().source_fingerprint().clone());
        Self {
            engine,
            revision: 0,
            applied_op_ids: HashSet::new(),
            history: vec![],
            max_history: 50,
            path,
            disk_fingerprint,
        }
    }

    pub fn engine(&self) -> &dyn FormatEngine {
        self.engine.as_ref()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Opaque token for the current state; pass it back as `expect` to commit.
    pub fn revision(&self) -> String {
        format!(
            "{}-r{}",
            self.engine.package().source_fingerprint().short(),
            self.revision
        )
    }

    fn check_expect(&self, expect: Option<&str>) -> Result<()> {
        if let Some(exp) = expect {
            if exp != self.revision() {
                return Err(Refusal::new(
                    RefusalKind::StaleTarget,
                    format!("the document is at revision {}, not {exp}; something changed since you planned", self.revision()),
                )
                .with_option(FixOption::call("Re-read the outline and plan again", serde_json::json!({"tool": "outline"}))));
            }
        }
        Ok(())
    }

    fn run(&self, ops: &[Value], dry_run: bool) -> Result<(Box<dyn FormatEngine>, Receipt)> {
        let before = self.engine.package();
        let mut receipt = Receipt::new(
            self.engine.format(),
            dry_run,
            before.source_fingerprint().clone(),
        );
        let mut fresh: Vec<Value> = Vec::with_capacity(ops.len());
        let mut seen_now: HashSet<String> = HashSet::new();
        for op in ops {
            match op.get("id").and_then(|v| v.as_str()) {
                Some(id)
                    if self.applied_op_ids.contains(id) || !seen_now.insert(id.to_string()) =>
                {
                    receipt.skipped_duplicate_ops.push(id.to_string());
                }
                Some(id) => {
                    receipt.op_ids.push(id.to_string());
                    fresh.push(op.clone());
                }
                None => fresh.push(op.clone()),
            }
        }
        let mut scratch = self.engine.box_clone();
        scratch.apply(&fresh, &mut receipt).map_err(|r| {
            let mut r = r;
            if r.location.is_none() {
                r.location = Some("ops".into());
            }
            r
        })?;
        receipt.parts = diff_parts(before, scratch.package())?;
        Ok((scratch, receipt))
    }

    /// Dry run: what would change. Nothing is modified.
    pub fn plan(&self, ops: &[Value]) -> Result<Receipt> {
        Ok(self.run(ops, true)?.1)
    }

    /// Apply all ops or none. `expect` must match `revision()` when given.
    pub fn commit(&mut self, ops: &[Value], expect: Option<&str>) -> Result<Receipt> {
        self.check_expect(expect)?;
        let (next, mut receipt) = self.run(ops, false)?;
        let prev = std::mem::replace(&mut self.engine, next);
        self.history.push(Checkpoint {
            engine: prev,
            revision: self.revision,
            op_ids: self.applied_op_ids.clone(),
        });
        if self.history.len() > self.max_history {
            self.history.remove(0);
        }
        self.revision += 1;
        self.applied_op_ids.extend(receipt.op_ids.iter().cloned());
        receipt
            .warnings
            .push(format!("new revision: {}", self.revision()));
        Ok(receipt)
    }

    /// Apply a format-specific update to the current revision, all or nothing,
    /// e.g. writing recalculated formula values right after a commit. It joins
    /// the current revision: no new revision or checkpoint, so one `undo`
    /// reverts the commit together with its amendment.
    pub fn amend<F>(&mut self, f: F) -> Result<Receipt>
    where
        F: FnOnce(&mut dyn FormatEngine, &mut Receipt) -> Result<()>,
    {
        let mut scratch = self.engine.box_clone();
        let mut receipt = Receipt::new(
            self.engine.format(),
            false,
            self.engine.package().source_fingerprint().clone(),
        );
        f(scratch.as_mut(), &mut receipt)?;
        receipt.parts = diff_parts(self.engine.package(), scratch.package())?;
        self.engine = scratch;
        Ok(receipt)
    }

    pub fn undo(&mut self, steps: usize) -> Result<String> {
        if steps == 0 || steps > self.history.len() {
            return Err(Refusal::new(
                RefusalKind::NothingToUndo,
                format!(
                    "asked to undo {steps} step(s); {} available",
                    self.history.len()
                ),
            ));
        }
        let mut cp = None;
        for _ in 0..steps {
            cp = self.history.pop();
        }
        let cp = cp.expect("steps checked");
        self.engine = cp.engine;
        self.revision = cp.revision;
        self.applied_op_ids = cp.op_ids;
        Ok(self.revision())
    }

    pub fn verify(&self) -> Result<VerifyReport> {
        let mut checks = core_checks(self.engine.package());
        checks.extend(self.engine.verify()?);
        Ok(VerifyReport::from_checks(checks))
    }

    /// Save to `path` (or the opened path). Refuses to overwrite a file that
    /// changed on disk since it was opened, and files open in Office.
    pub fn save(&mut self, path: Option<&Path>) -> Result<Value> {
        let target: PathBuf = match (path, &self.path) {
            (Some(p), _) => p.to_path_buf(),
            (None, Some(p)) => p.clone(),
            (None, None) => {
                return Err(Refusal::new(
                    RefusalKind::InvalidOp,
                    "no path given and the document was not opened from a file",
                ))
            }
        };
        let same_file = self.path.as_deref() == Some(target.as_path());
        let guard = SaveGuard {
            expect_on_disk: if same_file {
                self.disk_fingerprint.clone()
            } else {
                None
            },
            respect_office_locks: true,
        };
        let bytes = self.engine.to_bytes()?;
        let fp = save_atomic(&target, &bytes, &guard)?;
        if same_file || self.path.is_none() {
            self.path = Some(target.clone());
            self.disk_fingerprint = Some(fp.clone());
        }
        Ok(serde_json::json!({
            "saved": target.display().to_string(),
            "bytes": bytes.len(),
            "fingerprint": fp,
            "revision": self.revision(),
        }))
    }
}
