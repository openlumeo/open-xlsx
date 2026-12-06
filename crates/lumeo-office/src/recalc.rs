//! Formula values for xlsx, computed with IronCalc (lumeo-calc).
//!
//! Two uses of the same calculation:
//! - **After a commit.** lumeo-xlsx clears the cached value of every formula
//!   that depends on an edit. Here those cells are recomputed and the results
//!   written back, so readers that never recalculate (pandas, Google Sheets
//!   imports, pipelines) see real numbers.
//! - **On read.** A formula cell the file has no saved value for is shown
//!   with its computed value instead of as empty ([`computer`]); nothing is
//!   written.
//!
//! A value is only used when IronCalc is trustworthy for that cell: cells
//! IronCalc cannot evaluate, cells that depend on one, IronCalc-only error
//! codes and empty results are left cleared on write (Excel still
//! recalculates them on open: fullCalcOnLoad) and reported as not computed
//! on read. lumeo-xlsx applies that rule; this module only translates.

use lumeo_core::{Receipt, Session};
use lumeo_xlsx::model::Val;
use lumeo_xlsx::{Computed, Computer, XlsxEngine};
use std::any::Any;
use std::sync::Arc;

/// Error codes IronCalc produces that Excel never does.
const NON_EXCEL_ERRORS: &[&str] = &["#N/IMPL", "#CIRC!", "#ERROR!"];

/// lumeo-calc's result in the form the xlsx engine consumes.
fn to_computed(calc: lumeo_calc::CalcResult) -> Computed {
    let mut out = Computed {
        untrusted: calc.untrusted.into_iter().collect(),
        untrusted_workbook: calc.untrusted_workbook,
        ..Default::default()
    };
    for (key, v) in calc.values {
        let val = match v {
            lumeo_calc::CalcValue::Number(n) => Val::Num(n),
            lumeo_calc::CalcValue::Text(s) => Val::Str(s),
            lumeo_calc::CalcValue::Bool(b) => Val::Bool(b),
            lumeo_calc::CalcValue::Empty => Val::Empty,
            lumeo_calc::CalcValue::Error(code) => {
                if NON_EXCEL_ERRORS.contains(&code.as_str()) {
                    out.untrusted
                        .entry(key.clone())
                        .or_insert_with(|| format!("IronCalc returned {code}"));
                }
                Val::Err(code)
            }
        };
        out.values.insert(key, val);
    }
    out
}

/// The calculation engine the xlsx engine uses to show formula cells that
/// have no saved value. Runs IronCalc over the whole workbook, in memory.
pub fn computer() -> Computer {
    Arc::new(|xlsx: &[u8]| Ok(to_computed(lumeo_calc::recalc(xlsx)?)))
}

/// After a commit: recompute cleared formula cells and write trustworthy values
/// into the same revision. Never fails the commit; problems become warnings.
pub fn fill_after_commit(session: &mut Session, receipt: &mut Receipt) {
    let stale = {
        let any: &dyn Any = session.engine();
        match any.downcast_ref::<XlsxEngine>() {
            Some(x) => x.stale_formula_cells(),
            None => return,
        }
    };
    if stale.is_empty() {
        return;
    }
    let bytes = match session.engine().to_bytes() {
        Ok(b) => b,
        Err(r) => {
            receipt
                .warnings
                .push(format!("recalculation skipped: {}", r.why));
            return;
        }
    };
    let calc = match lumeo_calc::recalc(&bytes) {
        Ok(c) => c,
        Err(r) => {
            receipt.warnings.push(format!(
                "recalculation skipped ({}); {} formula value(s) stay cleared until the file is opened in Excel",
                r.why,
                stale.len()
            ));
            return;
        }
    };
    let computed = to_computed(calc);

    let mut outcome: Option<(Vec<String>, Vec<String>)> = None;
    let amended = session.amend(|engine, r| {
        let any: &mut dyn Any = engine;
        let x = any
            .downcast_mut::<XlsxEngine>()
            .expect("engine checked to be XlsxEngine above");
        outcome = Some(x.fill_stale(computed, r)?);
        Ok(())
    });
    let (filled, kept_cleared) = match (amended, outcome) {
        (Ok(r), Some(o)) => {
            // Collapse "cleared" + "refilled" into one before -> after item.
            for item in r.items {
                let cleared = receipt.items.iter_mut().find(|i| {
                    i.location == item.location && i.what == item.what && i.after.is_none()
                });
                match cleared {
                    Some(prev) => prev.after = item.after,
                    None => receipt.items.push(item),
                }
            }
            for p in r.parts {
                if !receipt.parts.iter().any(|q| q.part == p.part) {
                    receipt.parts.push(p);
                }
            }
            o
        }
        (Err(r), _) => {
            receipt.warnings.push(format!(
                "recalculated values could not be written: {}",
                r.why
            ));
            return;
        }
        (Ok(_), None) => return,
    };
    if !filled.is_empty() {
        receipt.warnings.push(format!(
            "recalculated {} formula value(s) with IronCalc",
            filled.len()
        ));
    }
    if !kept_cleared.is_empty() {
        let shown: Vec<&str> = kept_cleared.iter().take(10).map(|s| s.as_str()).collect();
        receipt.warnings.push(format!(
            "{} formula value(s) left for Excel to recalculate on open (IronCalc not trusted for them): {}{}",
            kept_cleared.len(),
            shown.join(", "),
            if kept_cleared.len() > 10 { ", ..." } else { "" }
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumeo_calc::CalcValue;

    #[test]
    fn ironcalc_only_errors_are_untrusted() {
        let calc = lumeo_calc::CalcResult {
            values: [
                ("S!A1".to_string(), CalcValue::Number(2.0)),
                ("S!A2".to_string(), CalcValue::Error("#N/IMPL".into())),
                ("S!A3".to_string(), CalcValue::Error("#DIV/0!".into())),
            ]
            .into_iter()
            .collect(),
            unsupported_functions: Default::default(),
            warnings: vec![],
            untrusted: Default::default(),
            untrusted_workbook: None,
        };
        let c = to_computed(calc);
        assert_eq!(c.values["S!A1"], Val::Num(2.0));
        assert!(c.untrusted.contains_key("S!A2"));
        assert!(!c.untrusted.contains_key("S!A3"));
        assert_eq!(c.values["S!A3"], Val::Err("#DIV/0!".into()));
    }
}
