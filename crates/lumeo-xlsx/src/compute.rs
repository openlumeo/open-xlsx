//! Values for formula cells the file has no saved value for.
//!
//! The engine never calculates by itself. A caller that owns a calculation
//! engine (lumeo-office wires in lumeo-calc / IronCalc) installs a
//! [`Computer`]; reads then show what the formula evaluates to instead of an
//! empty cell. Nothing is written to the package, and the calculation runs at
//! most once per document state: only when a read actually returns a formula
//! cell that has no saved value, and the result is shared by every clone of
//! the engine until the next edit.

use crate::addr::{parse_cell, Rect};
use crate::model::Val;
use crate::refmap::split_qualified;
use crate::XlsxEngine;
use lumeo_core::{Receipt, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Computes formula values from the bytes of an .xlsx.
pub type Computer = Arc<dyn Fn(&[u8]) -> Result<Computed> + Send + Sync>;

/// What a [`Computer`] returns. Keys are `Sheet!A1` with the sheet name
/// unquoted.
#[derive(Debug, Clone, Default)]
pub struct Computed {
    /// Value of formula cells (at least those without a saved value).
    pub values: HashMap<String, Val>,
    /// Cells whose value must not be trusted, with a short reason. Cells that
    /// depend on them are found here, through the dependency graph.
    pub untrusted: HashMap<String, String>,
    /// Set when no value of this workbook can be trusted, with the reason.
    pub untrusted_workbook: Option<String>,
}

/// Workbooks with more formula cells than this are not recalculated for a
/// read (about 1.3 s and 150 MB per 200,000 simple formulas, measured).
pub const AUTO_COMPUTE_MAX_FORMULAS: usize = 500_000;

/// Give up following dependencies of untrustworthy cells after this many
/// expansions; every computed value is then treated as untrusted.
const TAINT_BUDGET: usize = 2_000;

/// What a read shows for a formula cell without a saved value.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Shown {
    Value(Val),
    /// Not computed; a short reason.
    Unknown(String),
}

#[derive(Debug, Default)]
pub(crate) struct ComputedState {
    cells: HashMap<(usize, u32, u32), Shown>,
    /// Why nothing could be computed for the whole workbook.
    pub failed: Option<String>,
}

impl ComputedState {
    fn failed(why: impl Into<String>) -> ComputedState {
        ComputedState {
            cells: HashMap::new(),
            failed: Some(why.into()),
        }
    }

    pub(crate) fn get(&self, si: usize, r: u32, c: u32) -> Shown {
        if self.failed.is_some() {
            return Shown::Unknown("workbook not recalculated".into());
        }
        self.cells
            .get(&(si, r, c))
            .cloned()
            .unwrap_or_else(|| Shown::Unknown("not computed".into()))
    }
}

fn first_sentence(s: &str, max: usize) -> String {
    let s = s.split(". ").next().unwrap_or(s).trim_end_matches('.');
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

impl XlsxEngine {
    /// Install the calculation engine used for formula cells without a saved
    /// value. Without one, reads say such cells are not computed.
    pub fn set_computer(&mut self, computer: Computer) {
        self.computer = Some(computer);
        self.computed = Arc::new(std::sync::OnceLock::new());
    }

    /// Reuse values that were just computed for exactly this document state
    /// (e.g. by the recalculation after a commit), so the next read does not
    /// calculate again. Ignored when values were already computed.
    pub fn seed_computed(&mut self, out: &Computed) {
        if self.computed.get().is_none() {
            let state = Arc::new(self.computed_from(Ok(out)));
            let _ = self.computed.set(state);
        }
    }

    /// Fill the formula values an edit cleared ([`XlsxEngine::stale_formula_cells`])
    /// from `out`, which a calculation engine computed for exactly this
    /// document state. Only trustworthy values are written: a cell the engine
    /// cannot evaluate, and every cell that depends on one, stays cleared for
    /// Excel to recalculate on open. Returns (cells written, cells left
    /// cleared).
    pub fn fill_stale(
        &mut self,
        out: Computed,
        receipt: &mut Receipt,
    ) -> Result<(Vec<String>, Vec<String>)> {
        let state = self.computed_from(Ok(&out));
        let mut fill: BTreeMap<String, Value> = BTreeMap::new();
        let mut kept = vec![];
        for cell in self.stale_formula_cells() {
            let at = split_qualified(&cell).and_then(|(sheet, a1)| {
                let (r, c) = parse_cell(&a1)?;
                Some((self.wb.sheet_index(&sheet)?, r, c))
            });
            let value = match at.map(|(si, r, c)| state.get(si, r, c)) {
                Some(Shown::Value(Val::Err(code)))
                    if !crate::formula::ERRORS
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&code)) =>
                {
                    None
                }
                Some(Shown::Value(v)) => Some(v.to_json()),
                _ => None,
            };
            match value {
                Some(v) => {
                    fill.insert(cell, v);
                }
                None => kept.push(cell),
            }
        }
        if !fill.is_empty() {
            self.write_cached_values(&fill, receipt)?;
        }
        self.seed_computed(&out);
        Ok((fill.into_keys().collect(), kept))
    }

    /// Computed values of this document state (calculated on first use).
    pub(crate) fn computed(&self) -> Arc<ComputedState> {
        self.computed
            .get_or_init(|| Arc::new(self.compute_now()))
            .clone()
    }

    /// Formula cells without a saved value, and the number of formula cells.
    fn uncached(&self) -> (Vec<(usize, u32, u32)>, usize) {
        let mut want = vec![];
        let mut formulas = 0usize;
        for (si, s) in self.wb.sheets.iter().enumerate() {
            for (&(r, c), cell) in &s.data.cells {
                if cell.formula.is_some() {
                    formulas += 1;
                    if !cell.cached {
                        want.push((si, r, c));
                    }
                }
            }
        }
        (want, formulas)
    }

    fn compute_now(&self) -> ComputedState {
        let (want, formulas) = self.uncached();
        if want.is_empty() {
            return ComputedState::default();
        }
        let Some(computer) = self.computer.clone() else {
            return ComputedState::failed(
                "no calculation engine is attached, so formula cells without a saved value have no value here",
            );
        };
        if formulas > AUTO_COMPUTE_MAX_FORMULAS {
            return ComputedState::failed(format!(
                "the workbook has {formulas} formula cells, over the limit of {AUTO_COMPUTE_MAX_FORMULAS} for recalculating on read; cells without a saved value have no value here"
            ));
        }
        let out = self.pkg.to_bytes().and_then(|b| computer(&b));
        self.computed_from(out.as_ref().map_err(|r| r.clone()))
    }

    fn computed_from(&self, out: Result<&Computed>) -> ComputedState {
        let (want, _) = self.uncached();
        let out = match out {
            Ok(o) => o,
            Err(r) => {
                return ComputedState::failed(format!(
                    "formulas could not be recalculated ({})",
                    first_sentence(&r.why, 160)
                ))
            }
        };
        if let Some(why) = &out.untrusted_workbook {
            return ComputedState::failed(format!(
                "computed values are not reliable for this workbook ({why})"
            ));
        }
        let locate = |key: &str| -> Option<(usize, u32, u32)> {
            let (sheet, a1) = split_qualified(key)?;
            let si = self.wb.sheet_index(&sheet)?;
            let (r, c) = parse_cell(&a1)?;
            Some((si, r, c))
        };
        let mut bad: HashMap<(usize, u32, u32), String> = HashMap::new();
        for (k, why) in &out.untrusted {
            if let Some(at) = locate(k) {
                bad.insert(at, why.clone());
            }
        }
        if !bad.is_empty() {
            let seeds: Vec<(usize, Rect)> =
                bad.keys().map(|&(s, r, c)| (s, Rect::cell(r, c))).collect();
            let graph = self.graph();
            match graph.dependents_bounded(&seeds, TAINT_BUDGET) {
                Some(ids) => {
                    for id in ids {
                        let n = &graph.nodes[id];
                        bad.entry((n.sheet, n.row, n.col)).or_insert_with(|| {
                            "depends on a cell that could not be computed".into()
                        });
                    }
                }
                None => {
                    return ComputedState::failed(
                        "too many formulas of this workbook cannot be computed by Lumeo to tell which values are reliable",
                    )
                }
            }
        }
        let mut cells = HashMap::with_capacity(want.len());
        for (si, r, c) in want {
            let shown = match bad.get(&(si, r, c)) {
                Some(why) => Shown::Unknown(why.clone()),
                None => {
                    let key = format!(
                        "{}!{}",
                        self.wb.sheets[si].name,
                        crate::addr::cell_name(r, c)
                    );
                    match out.values.get(&key) {
                        Some(Val::Empty) | None => Shown::Unknown("no value was computed".into()),
                        Some(v) => Shown::Value(v.clone()),
                    }
                }
            };
            cells.insert((si, r, c), shown);
        }
        ComputedState {
            cells,
            failed: None,
        }
    }
}
