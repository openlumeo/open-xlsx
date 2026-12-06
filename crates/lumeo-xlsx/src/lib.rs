//! lumeo-xlsx: the Excel engine of Lumeo Office.
//!
//! Edits existing .xlsx files the way a careful human would: only the parts
//! an op really changes are rewritten, and those are streamed event by event
//! so everything the engine does not understand survives byte for byte.
//! Structural edits rewrite every reference in the workbook; cached values
//! are dropped only from formulas that depend on what changed.

#![allow(deprecated)]

pub mod addr;
mod author;
pub mod blank;
mod block_ops;
pub mod blocks;
pub mod cells;
mod charts;
pub mod compute;
pub mod deps;
mod format_ops;
pub mod formula;
pub mod images;
pub mod model;
mod ops;
mod pivots;
mod range_ops;
mod read;
mod read_more;
pub mod refmap;
pub mod structural;
mod style_ops;
pub mod styles;
pub mod target;
mod verify;
pub mod xml;

pub use crate::compute::{Computed, Computer};
pub use crate::ops::{op_escape_flags, op_fields};

use crate::addr::Rect;
use crate::cells::Patch;
use crate::deps::Graph;
use crate::model::Workbook;
use lumeo_core::{
    Cause, Check, FormatEngine, ItemChange, Package, Receipt, Refusal, RefusalKind, Result,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

/// Excel engine. Cheap to clone: the package shares its original bytes and
/// the parsed workbook is behind an `Arc`.
#[derive(Clone)]
pub struct XlsxEngine {
    pub(crate) pkg: Package,
    pub(crate) wb: Arc<Workbook>,
    graph: Arc<OnceLock<Arc<Graph>>>,
    /// Formula cells whose cached value was removed (or never existed after an edit).
    pub(crate) stale: BTreeSet<String>,
    pub(crate) caches_cleared: bool,
    /// Error cells of the workbook as opened, captured just before the first
    /// edit. Verify reports these as pre-existing instead of failing the edit.
    pub(crate) baseline_errors: Arc<OnceLock<verify::ErrorBaseline>>,
    /// Chart caches removed until their cells have values (see charts.rs).
    pub(crate) chart_dropped: BTreeMap<(String, usize, String), charts::Dropped>,
    /// Chart series (part, index) whose caches are recomputed at the next sync.
    pub(crate) chart_force: BTreeSet<(String, usize)>,
    /// Calculation engine for formula cells without a saved value (compute.rs).
    pub(crate) computer: Option<Computer>,
    /// Values computed for this document state; reset by every edit.
    pub(crate) computed: Arc<OnceLock<Arc<compute::ComputedState>>>,
}

impl std::fmt::Debug for XlsxEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XlsxEngine")
            .field("sheets", &self.wb.sheet_names())
            .field("stale", &self.stale.len())
            .finish()
    }
}

impl XlsxEngine {
    pub fn from_package(pkg: Package) -> Result<XlsxEngine> {
        let wb = Workbook::load(&pkg, None, &[])?;
        Ok(XlsxEngine {
            pkg,
            wb: Arc::new(wb),
            graph: Arc::new(OnceLock::new()),
            stale: BTreeSet::new(),
            caches_cleared: false,
            baseline_errors: Arc::new(OnceLock::new()),
            chart_dropped: BTreeMap::new(),
            chart_force: BTreeSet::new(),
            computer: None,
            computed: Arc::new(OnceLock::new()),
        })
    }

    pub fn workbook(&self) -> &Workbook {
        &self.wb
    }

    pub(crate) fn graph(&self) -> Arc<Graph> {
        self.graph
            .get_or_init(|| Arc::new(Graph::build(&self.wb)))
            .clone()
    }

    pub(crate) fn reload(&mut self, touched: &[String]) -> Result<()> {
        let wb = Workbook::load(&self.pkg, Some(&self.wb), touched)?;
        self.wb = Arc::new(wb);
        self.graph = Arc::new(OnceLock::new());
        self.computed = Arc::new(OnceLock::new());
        Ok(())
    }

    /// Write parts and refresh the parsed model.
    pub(crate) fn commit_parts(&mut self, parts: Vec<(String, String)>) -> Result<()> {
        let mut touched = vec![];
        for (p, x) in parts {
            if let Err(e) = lumeo_core::xml::check_well_formed(&x) {
                return Err(Refusal::new(
                    RefusalKind::Internal,
                    format!("refusing to write malformed XML: {e}"),
                )
                .at(p));
            }
            self.pkg.set_part(&p, x.into_bytes())?;
            touched.push(p);
        }
        if !touched.is_empty() {
            self.reload(&touched)?;
        }
        Ok(())
    }

    /// Apply cell patches grouped by sheet index.
    pub(crate) fn patch_cells(
        &mut self,
        by_sheet: BTreeMap<usize, BTreeMap<(u32, u32), Patch>>,
    ) -> Result<()> {
        let mut parts = vec![];
        for (si, patches) in by_sheet {
            if patches.is_empty() {
                continue;
            }
            let part = self.wb.sheets[si].part.clone();
            let xml = self.pkg.part_str(&part)?;
            let new = cells::patch_sheet(&xml, &part, &patches)?;
            if new != xml {
                parts.push((part, new));
            }
        }
        self.commit_parts(parts)
    }

    /// Formula cells whose cached values are missing because of edits, as "Sheet!A1".
    pub fn stale_formula_cells(&self) -> Vec<String> {
        self.stale.iter().cloned().collect()
    }

    /// Fill cached values computed elsewhere (e.g. by lumeo-calc).
    /// Keys are "Sheet!A1"; values are number / string / bool / {"error": "#DIV/0!"}.
    pub fn write_cached_values(
        &mut self,
        values: &BTreeMap<String, Value>,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let mut by_sheet: BTreeMap<usize, BTreeMap<(u32, u32), Patch>> = BTreeMap::new();
        let mut items = vec![];
        let mut done = vec![];
        for (k, v) in values {
            let (sheet, a1) = refmap::split_qualified(k).ok_or_else(|| {
                Refusal::new(RefusalKind::InvalidOp, "keys must look like \"Sheet1!B4\"").at(k)
            })?;
            let si = self.wb.sheet_index(&sheet).ok_or_else(|| {
                Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!("no sheet named '{sheet}'"),
                )
                .at(k)
            })?;
            let (r, c) = addr::parse_cell(&a1).ok_or_else(|| {
                Refusal::new(
                    RefusalKind::InvalidOp,
                    format!("'{a1}' is not a single cell"),
                )
                .at(k)
            })?;
            let cell = self
                .wb
                .data(si)
                .get(r, c)
                .filter(|c| c.formula.is_some())
                .ok_or_else(|| {
                    Refusal::new(
                        RefusalKind::TargetNotFound,
                        "this cell has no formula, so it has no cached value to write",
                    )
                    .at(k)
                })?;
            let val = match v {
                Value::Number(n) => model::Val::Num(n.as_f64().unwrap_or(0.0)),
                Value::String(s) => model::Val::Str(s.clone()),
                Value::Bool(b) => model::Val::Bool(*b),
                Value::Null => model::Val::Empty,
                Value::Object(o) => match o.get("error").and_then(|e| e.as_str()) {
                    Some(e) if formula::ERRORS.iter().any(|x| x.eq_ignore_ascii_case(e)) => {
                        model::Val::Err(e.to_ascii_uppercase())
                    }
                    _ => {
                        return Err(Refusal::new(
                            RefusalKind::InvalidOp,
                            "error values must look like {\"error\": \"#DIV/0!\"}",
                        )
                        .at(k))
                    }
                },
                Value::Array(_) => {
                    return Err(Refusal::new(
                        RefusalKind::InvalidOp,
                        "a cached value cannot be an array",
                    )
                    .at(k))
                }
            };
            let canon = addr::qcell(&self.wb.sheets[si].name, r, c);
            items.push(ItemChange {
                location: canon.clone(),
                what: "cached_value".into(),
                before: if cell.cached {
                    Some(cell.value.to_json())
                } else {
                    None
                },
                after: Some(val.to_json()),
                cause: Cause::Recalculated,
                op: None,
            });
            let patch = if val == model::Val::Empty {
                Patch::ClearCache
            } else {
                Patch::SetCache(val)
            };
            by_sheet.entry(si).or_default().insert((r, c), patch);
            done.push(canon);
        }
        self.patch_cells(by_sheet)?;
        let mut filled = vec![];
        for d in done {
            if let Some((s, a1)) = refmap::split_qualified(&d) {
                if let (Some(si), Some((r, c))) = (self.wb.sheet_index(&s), addr::parse_cell(&a1)) {
                    filled.push((si, r, c));
                }
            }
            self.stale.remove(&d);
        }
        receipt.items.extend(items);
        self.sync_chart_caches(&[], &filled, receipt, None)
    }

    /// Ensure `<calcPr fullCalcOnLoad="1"/>` so Excel recomputes on open.
    pub(crate) fn ensure_full_calc(&mut self) -> Result<bool> {
        let part = self.wb.part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = xml::Doc::parse(&xml, &part)?;
        let mut sp = xml::Splicer::new(&xml);
        if let Some(i) = doc.find_first("calcPr") {
            if doc.attr(i, "fullCalcOnLoad").as_deref() == Some("1") {
                return Ok(false);
            }
            sp.replace(
                doc.evs[i].start,
                doc.evs[i].end,
                &xml::set_attr(doc.raw(i), "fullCalcOnLoad", "1"),
            );
        } else {
            let root = doc.root().ok_or_else(|| {
                Refusal::new(
                    RefusalKind::CorruptPart,
                    "workbook part has no root element",
                )
                .at(&part)
            })?;
            let p = doc.prefix(root).to_string();
            const AFTER: &[&str] = &[
                "oleSize",
                "customWorkbookViews",
                "pivotCaches",
                "smartTagPr",
                "smartTagTypes",
                "webPublishing",
                "fileRecoveryPr",
                "webPublishObjects",
                "extLst",
            ];
            let at = doc
                .children(root)
                .into_iter()
                .find(|&c| AFTER.contains(&doc.local(c)))
                .map(|c| doc.evs[c].start)
                .unwrap_or_else(|| doc.evs[doc.evs[root].close].start);
            if doc.evs[root].kind != xml::K::Start {
                return Ok(false);
            }
            sp.insert(at, &format!("<{p}calcPr fullCalcOnLoad=\"1\"/>"));
        }
        let new = sp.finish();
        self.commit_parts(vec![(part, new)])?;
        Ok(true)
    }

    /// Pivot caches whose source range saw changed inputs or recalculated
    /// formulas get `refreshOnLoad="1"` so Excel rebuilds them on open.
    fn flag_pivots(
        &mut self,
        seeds: &[(usize, Rect)],
        cells: &[(usize, u32, u32)],
        receipt: &mut Receipt,
        op: usize,
    ) -> Result<()> {
        let mut parts = vec![];
        for p in self.wb.pivots.clone() {
            let src = match (&p.sheet, &p.reference, &p.name) {
                (Some(s), Some(r), _) => self.wb.sheet_index(s).zip(Rect::parse(r)),
                (_, _, Some(n)) => self.wb.table(n).map(|t| (t.sheet, t.rect)),
                _ => None,
            };
            let Some((ps, rect)) = src else { continue };
            let hit = seeds.iter().any(|(s, a)| *s == ps && a.intersects(&rect))
                || cells
                    .iter()
                    .any(|(s, r, c)| *s == ps && rect.contains(*r, *c));
            if !hit {
                continue;
            }
            let xml = self.pkg.part_str(&p.part)?;
            let doc = xml::Doc::parse(&xml, &p.part)?;
            let Some(root) = doc.root() else { continue };
            if doc.attr(root, "refreshOnLoad").as_deref() == Some("1") {
                continue;
            }
            let mut sp = xml::Splicer::new(&xml);
            sp.replace(
                doc.evs[root].start,
                doc.evs[root].end,
                &xml::set_attr(doc.raw(root), "refreshOnLoad", "1"),
            );
            parts.push((p.part.clone(), sp.finish()));
            receipt.items.push(ItemChange {
                location: format!("pivot:{}", p.part),
                what: "pivot_refresh".into(),
                before: None,
                after: Some(Value::from("refreshOnLoad=1")),
                cause: Cause::SideEffect,
                op: Some(op),
            });
            receipt.warnings.push(format!(
                "the pivot cache {} summarizes changed data; it is marked to refresh when Excel opens the file",
                p.part
            ));
        }
        self.commit_parts(parts)
    }

    /// Clear caches of formulas depending on `seeds` (plus `extra` cells known
    /// stale). Records each cleared cache as cause=recalculated.
    pub(crate) fn invalidate(
        &mut self,
        seeds: &[(usize, Rect)],
        extra: &[(usize, u32, u32)],
        receipt: &mut Receipt,
        op: usize,
    ) -> Result<()> {
        let graph = self.graph();
        let (deps, dynamic) = graph.dependents(seeds);
        let mut cells: BTreeSet<(usize, u32, u32)> = extra.iter().copied().collect();
        for id in deps {
            let n = &graph.nodes[id];
            cells.insert((n.sheet, n.row, n.col));
        }
        if dynamic {
            let n = graph.dynamic_nodes().len();
            receipt.warnings.push(format!(
                "{n} formula(s) use INDIRECT/OFFSET/external or unresolved references, so their dependencies cannot be traced; their cached values were cleared as a precaution"
            ));
        }
        let mut by_sheet: BTreeMap<usize, BTreeMap<(u32, u32), Patch>> = BTreeMap::new();
        let mut any = false;
        let touched_cells: Vec<(usize, u32, u32)> = cells.iter().copied().collect();
        for (si, r, c) in cells {
            let Some(cell) = self.wb.data(si).get(r, c) else {
                continue;
            };
            if cell.formula.is_none() {
                continue;
            }
            let addr = addr::qcell(&self.wb.sheets[si].name, r, c);
            any = true;
            if cell.cached {
                receipt.items.push(ItemChange {
                    location: addr.clone(),
                    what: "cached_value".into(),
                    before: Some(cell.value.to_json()),
                    after: None,
                    cause: Cause::Recalculated,
                    op: Some(op),
                });
                by_sheet
                    .entry(si)
                    .or_default()
                    .insert((r, c), Patch::ClearCache);
                self.caches_cleared = true;
            }
            self.stale.insert(addr);
        }
        self.patch_cells(by_sheet)?;
        self.flag_pivots(seeds, &touched_cells, receipt, op)?;
        self.sync_chart_caches(seeds, &touched_cells, receipt, Some(op))?;
        if (any || !self.stale.is_empty()) && self.ensure_full_calc()? {
            receipt.items.push(ItemChange {
                location: "workbook".into(),
                what: "calc_flag".into(),
                before: None,
                after: Some(Value::from("fullCalcOnLoad=1")),
                cause: Cause::SideEffect,
                op: Some(op),
            });
        }
        Ok(())
    }
}

impl FormatEngine for XlsxEngine {
    fn format(&self) -> &'static str {
        "xlsx"
    }
    fn package(&self) -> &Package {
        &self.pkg
    }
    fn outline(&self, budget_tokens: usize) -> Result<Value> {
        read::outline(self, budget_tokens)
    }
    fn read(&self, target: &str, offset: usize, limit: usize) -> Result<Value> {
        read::read(self, target, offset, limit)
    }
    fn find(&self, query: &str, options: &Value) -> Result<Value> {
        read::find(self, query, options)
    }
    fn explain(&self, target: &str) -> Result<Value> {
        read::explain(self, target)
    }
    fn apply(&mut self, ops: &[Value], receipt: &mut Receipt) -> Result<()> {
        if !ops.is_empty() {
            let wb = self.wb.clone();
            self.baseline_errors
                .get_or_init(|| verify::ErrorBaseline::of(&wb));
        }
        for (i, op) in ops.iter().enumerate() {
            self.apply_op(op, i, receipt).map_err(|mut r| {
                let w = match op.get("id").and_then(|v| v.as_str()) {
                    Some(id) => format!("ops[{i}] (id {id})"),
                    None => format!("ops[{i}]"),
                };
                r.location = Some(match r.location.take() {
                    Some(l) => format!("{w}: {l}"),
                    None => w,
                });
                r
            })?;
        }
        Ok(())
    }
    fn verify(&self) -> Result<Vec<Check>> {
        verify::verify(self)
    }
    fn op_schema(&self) -> Value {
        ops::op_schema()
    }
    fn box_clone(&self) -> Box<dyn FormatEngine> {
        Box::new(self.clone())
    }
}
