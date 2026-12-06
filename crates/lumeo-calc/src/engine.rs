//! The only module that talks to IronCalc. Every call into IronCalc is wrapped
//! in `catch_unwind`, so a panic inside the engine becomes a refusal.
//!
//! IronCalc is used to *compute*, never to write a file: its exporter would
//! drop parts it does not understand.

use crate::value::CalcValue;
use ironcalc_base::types::{Cell, FormulaValue, SpillValue};
use ironcalc_base::Model;
use lumeo_core::{Refusal, RefusalKind, Result};
use std::borrow::Cow;
use std::panic::{catch_unwind, AssertUnwindSafe};

const LOCALE: &str = "en";
const LANGUAGE: &str = "en";
const TZ: &str = "UTC";

pub(crate) struct Engine {
    model: Model<'static>,
    sheet_names: Vec<String>,
}

fn panic_message(p: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Run `f`, turning a panic into an `UnsupportedStructure` refusal.
pub(crate) fn guarded<T>(what: &str, f: impl FnOnce() -> T) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        Refusal::new(
            RefusalKind::UnsupportedStructure,
            format!(
                "the calculation engine (IronCalc) crashed while {what} ({}). \
                 Formula values for this workbook cannot be recomputed; keep the cached values \
                 and tell the user the file could not be recalculated",
                panic_message(p)
            ),
        )
        .at("workbook")
    })
}

impl Engine {
    /// Load the workbook into IronCalc and evaluate it once.
    pub fn load(xlsx: &[u8]) -> Result<Self> {
        let workbook = guarded("loading the workbook", || {
            ironcalc::import::load_from_xlsx_bytes(xlsx, "workbook", LOCALE, TZ)
        })?
        .map_err(|e| {
            Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "the calculation engine (IronCalc) could not load this workbook: {e}. \
                     Formula values cannot be recomputed; keep the cached values"
                ),
            )
            .at("workbook")
        })?;
        let model = guarded("building the calculation model", || {
            Model::from_workbook(workbook, LANGUAGE)
        })?
        .map_err(|e| {
            Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "the calculation engine (IronCalc) could not build a model from this workbook: {e}. \
                     Formula values cannot be recomputed; keep the cached values"
                ),
            )
            .at("workbook")
        })?;
        let sheet_names = model
            .workbook
            .worksheets
            .iter()
            .map(|w| w.name.clone())
            .collect();
        let mut engine = Engine { model, sheet_names };
        engine.evaluate()?;
        Ok(engine)
    }

    pub fn evaluate(&mut self) -> Result<()> {
        let model = &mut self.model;
        guarded("evaluating formulas", || model.evaluate())
    }

    pub fn sheet_names(&self) -> &[String] {
        &self.sheet_names
    }

    pub fn sheet_index(&self, name: &str) -> Option<u32> {
        self.sheet_names
            .iter()
            .position(|n| n == name)
            .or_else(|| {
                self.sheet_names
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(name))
            })
            .map(|i| i as u32)
    }

    /// Current value of a cell. Also returns IronCalc's error message, if any.
    pub fn value(&self, sheet: u32, row: i32, col: i32) -> Result<(CalcValue, Option<String>)> {
        let model = &self.model;
        guarded("reading a computed value", || {
            let cell = match model.workbook.worksheet(sheet) {
                Ok(ws) => ws.cell(row, col).map(Cow::into_owned),
                Err(_) => None,
            };
            let strings = &model.workbook.shared_strings;
            match cell {
                None => (CalcValue::Empty, None),
                Some(cell) => cell_value(&cell, strings),
            }
        })
    }

    fn set_result(&self, r: std::result::Result<(), String>, key: &str) -> Result<()> {
        r.map_err(|e| {
            Refusal::new(
                RefusalKind::InvalidOp,
                format!("could not set the input cell: {e}"),
            )
            .at(key.to_string())
        })
    }

    pub fn set_input(
        &mut self,
        key: &str,
        sheet: u32,
        row: i32,
        col: i32,
        v: &CalcValue,
    ) -> Result<()> {
        let model = &mut self.model;
        let r = guarded("setting an input cell", || match v {
            CalcValue::Number(n) => model.update_cell_with_number(sheet, row, col, *n),
            CalcValue::Text(t) => model.update_cell_with_text(sheet, row, col, t),
            CalcValue::Bool(b) => model.update_cell_with_bool(sheet, row, col, *b),
            CalcValue::Error(code) => model.set_user_input(sheet, row, col, code.clone()),
            CalcValue::Empty => model.set_user_input(sheet, row, col, String::new()),
        })?;
        self.set_result(r, key)
    }
}

fn cell_value(cell: &Cell, strings: &[String]) -> (CalcValue, Option<String>) {
    match cell {
        Cell::EmptyCell { .. } => (CalcValue::Empty, None),
        Cell::BooleanCell { v, .. } => (CalcValue::Bool(*v), None),
        Cell::NumberCell { v, .. } => (CalcValue::Number(*v), None),
        Cell::ErrorCell { ei, .. } => (CalcValue::Error(ei.to_string()), None),
        Cell::SharedString { si, .. } => (
            CalcValue::Text(
                usize::try_from(*si)
                    .ok()
                    .and_then(|i| strings.get(i))
                    .cloned()
                    .unwrap_or_default(),
            ),
            None,
        ),
        Cell::CellFormula { v, .. } | Cell::ArrayFormula { v, .. } => formula_value(v),
        Cell::SpillCell { v, .. } => (
            match v {
                SpillValue::Boolean(b) => CalcValue::Bool(*b),
                SpillValue::Number(n) => CalcValue::Number(*n),
                SpillValue::Text(t) => CalcValue::Text(t.clone()),
                SpillValue::Error(e) => CalcValue::Error(e.to_string()),
            },
            None,
        ),
    }
}

fn formula_value(v: &FormulaValue) -> (CalcValue, Option<String>) {
    match v {
        FormulaValue::Unevaluated => (
            CalcValue::Empty,
            Some("the formula was not evaluated".to_string()),
        ),
        FormulaValue::Boolean(b) => (CalcValue::Bool(*b), None),
        FormulaValue::Number(n) => (CalcValue::Number(*n), None),
        FormulaValue::Text(t) => (CalcValue::Text(t.clone()), None),
        FormulaValue::Error { ei, d } => {
            let msg = match (d.m.is_empty(), d.o.is_empty()) {
                (true, _) => None,
                (false, true) => Some(d.m.clone()),
                (false, false) => Some(format!("{} (origin {})", d.m, d.o)),
            };
            (CalcValue::Error(ei.to_string()), msg)
        }
    }
}
