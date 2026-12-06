//! lumeo-calc: compute the values of formula cells in an existing .xlsx.
//!
//! This crate only *computes*. It never writes a file: the xlsx engine writes
//! the values back into the original package so unknown parts survive.
//! Calculation is done by [IronCalc](https://www.ironcalc.com) (MIT OR Apache-2.0);
//! cached values are read independently from the package XML.
//!
//! - [`recalc`]: value of every formula cell.
//! - [`evaluate`]: what-if; set some inputs, read some outputs, nothing written.
//! - [`certify`]: compare IronCalc's results with the values cached in the file.

mod cached;
mod engine;
mod functions;
mod prepare;
mod value;

pub use value::{CalcValue, NUMBER_TOLERANCE};

use cached::{CachedBook, FormulaCell};
use engine::Engine;
use lumeo_core::{Package, Refusal, RefusalKind, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Result of [`recalc`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalcResult {
    /// Computed value of every formula cell, keyed `Sheet!A1` (sheet name unquoted).
    pub values: BTreeMap<String, CalcValue>,
    /// Functions used in the workbook that IronCalc does not implement. Cells
    /// that call them are named in `warnings`; their values are not trustworthy.
    pub unsupported_functions: BTreeSet<String>,
    /// Things a caller should know before writing these values into the file.
    pub warnings: Vec<String>,
    /// Cells whose computed value must not be shown or written as the cell's
    /// value, keyed like `values`, each with a short reason (IronCalc lacks the
    /// function, cannot parse the formula, circular reference, ...). Cells that
    /// depend on one of these are not listed: the caller follows dependencies.
    #[serde(default)]
    pub untrusted: BTreeMap<String, String>,
    /// Set when no computed value of this workbook can be trusted, with the
    /// reason (today: the 1904 date system).
    #[serde(default)]
    pub untrusted_workbook: Option<String>,
}

/// Result of [`certify`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CertifyReport {
    pub formula_cells: usize,
    /// Cells whose cached value agrees with IronCalc's.
    pub matched: usize,
    pub diverged: Vec<Divergence>,
    /// Formula cells the file has no cached value for (`Sheet!A1`).
    pub no_cached_value: Vec<String>,
    pub unsupported_functions: BTreeSet<String>,
}

/// One formula cell where the cached value and IronCalc disagree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Divergence {
    pub cell: String,
    pub cached: CalcValue,
    pub computed: CalcValue,
}

const VOLATILE: &[&str] = &["NOW", "TODAY", "RAND", "RANDBETWEEN", "RANDARRAY"];

struct Run {
    book: CachedBook,
    computed: Vec<CalcValue>,
    unsupported: BTreeSet<String>,
    warnings: Vec<String>,
    untrusted: BTreeMap<String, String>,
    untrusted_workbook: Option<String>,
}

/// Safe intake, cached-value reading, and IronCalc load + first evaluation.
fn open(xlsx: &[u8]) -> Result<(CachedBook, Engine)> {
    let pkg = Package::open_bytes(xlsx.to_vec())?;
    let book = cached::read(&pkg)?;
    let copy = prepare::compute_copy(&pkg, &book, xlsx)?;
    let engine = Engine::load(&copy)?;
    Ok((book, engine))
}

fn run(xlsx: &[u8]) -> Result<Run> {
    let (book, engine) = open(xlsx)?;
    let mut warnings = book.warnings.clone();
    let mut untrusted: BTreeMap<String, String> = BTreeMap::new();
    let mut untrusted_workbook = None;
    if book.date1904 {
        untrusted_workbook =
            Some("IronCalc computes 1904-date workbooks with 1900 date serials".to_string());
        warnings.push(
            "the workbook uses the 1904 date system; IronCalc computes with the 1900 system, \
             so date serial numbers may be off by 1462 days"
                .to_string(),
        );
    }
    let mut unsupported = BTreeSet::new();
    let mut volatile = BTreeSet::new();
    let mut computed = Vec::with_capacity(book.formulas.len());
    for f in &book.formulas {
        let key = f.key();
        let mut bad = functions::unsupported_in(&f.formula, &book.defined_names);
        if f.kind == "dataTable" {
            bad.push("TABLE".to_string());
        }
        if !bad.is_empty() {
            bad.sort();
            bad.dedup();
            warnings.push(format!(
                "{key} calls {} which IronCalc does not implement; its computed value is not \
                 trustworthy, keep the cached value",
                bad.join(", ")
            ));
            untrusted.insert(key.clone(), format!("IronCalc has no {}", bad.join(", ")));
            unsupported.extend(bad);
        }
        for n in functions::called_functions(&f.formula) {
            if VOLATILE.contains(&n.as_str()) {
                volatile.insert(n);
            }
        }
        let v = match engine.sheet_index(&f.sheet) {
            Some(idx) => {
                let (v, msg) = engine.value(idx, f.row, f.col)?;
                if let Some(why) = note_engine_error(&key, &v, msg.as_deref(), &mut warnings) {
                    untrusted.entry(key.clone()).or_insert_with(|| why.into());
                }
                v
            }
            None => {
                warnings.push(format!(
                    "{key}: sheet '{}' was not loaded by IronCalc; no value computed",
                    f.sheet
                ));
                untrusted
                    .entry(key.clone())
                    .or_insert_with(|| "IronCalc did not load this sheet".into());
                CalcValue::Empty
            }
        };
        computed.push(v);
    }
    if !volatile.is_empty() {
        warnings.push(format!(
            "the workbook uses volatile functions ({}); their values change on every \
             recalculation and will not match the cached values",
            volatile.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(Run {
        book,
        computed,
        unsupported,
        warnings,
        untrusted,
        untrusted_workbook,
    })
}

/// Warn about a value IronCalc could not really compute. Returns a short
/// reason when the value must not be trusted.
fn note_engine_error(
    key: &str,
    v: &CalcValue,
    msg: Option<&str>,
    warnings: &mut Vec<String>,
) -> Option<&'static str> {
    let CalcValue::Error(code) = v else {
        return None;
    };
    match code.as_str() {
        "#N/IMPL" => {
            warnings.push(format!(
                "{key}: IronCalc does not implement part of this formula ({}); \
                 '#N/IMPL' is not an Excel error, do not write it into the file",
                msg.unwrap_or("not implemented")
            ));
            Some("IronCalc does not implement part of this formula")
        }
        "#CIRC!" => {
            warnings.push(format!(
                "{key}: circular reference; IronCalc returns '#CIRC!', which is not an Excel error"
            ));
            Some("circular reference")
        }
        "#ERROR!" => {
            warnings.push(format!(
                "{key}: IronCalc could not parse this formula or one it depends on ({}); \
                 keep the cached value",
                msg.unwrap_or("parse error")
            ));
            Some("IronCalc cannot parse this formula or one it depends on")
        }
        "#NAME?" if msg.is_some_and(|m| m.contains("Defined name")) => {
            warnings.push(format!(
                "{key}: {}; IronCalc only evaluates defined names that are cell or range \
                 references or LAMBDAs, keep the cached value",
                msg.unwrap_or_default()
            ));
            Some("IronCalc cannot evaluate a defined name this formula uses")
        }
        _ => None,
    }
}

/// Compute the value of every formula cell in the workbook.
pub fn recalc(xlsx: &[u8]) -> Result<CalcResult> {
    let r = run(xlsx)?;
    let values = r
        .book
        .formulas
        .iter()
        .zip(r.computed)
        .map(|(f, v)| (f.key(), v))
        .collect();
    Ok(CalcResult {
        values,
        unsupported_functions: r.unsupported,
        warnings: r.warnings,
        untrusted: r.untrusted,
        untrusted_workbook: r.untrusted_workbook,
    })
}

/// Compare IronCalc's results with the values cached in the file.
pub fn certify(xlsx: &[u8]) -> Result<CertifyReport> {
    let r = run(xlsx)?;
    let mut report = CertifyReport {
        formula_cells: r.book.formulas.len(),
        matched: 0,
        diverged: vec![],
        no_cached_value: vec![],
        unsupported_functions: r.unsupported,
    };
    for (f, computed) in r.book.formulas.iter().zip(r.computed) {
        compare(f, computed, &mut report);
    }
    Ok(report)
}

fn compare(f: &FormulaCell, computed: CalcValue, report: &mut CertifyReport) {
    match &f.cached {
        None => report.no_cached_value.push(f.key()),
        Some(cached) if cached.matches(&computed) => report.matched += 1,
        Some(cached) => report.diverged.push(Divergence {
            cell: f.key(),
            cached: cached.clone(),
            computed,
        }),
    }
}

/// Split `Sheet!A1` / `'My Sheet'!$A$1` into (sheet, row, col).
fn parse_key(key: &str) -> Result<(String, i32, i32)> {
    let bad = |why: &str| {
        Refusal::new(
            RefusalKind::InvalidOp,
            format!("{why}; cells are written as Sheet!A1 or 'Sheet name'!A1"),
        )
        .at(key.to_string())
    };
    let (sheet, cell) = key
        .rsplit_once('!')
        .ok_or_else(|| bad("the cell reference has no sheet name"))?;
    let sheet = match sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Some(inner) => inner.replace("''", "'"),
        None => sheet.to_string(),
    };
    if sheet.is_empty() {
        return Err(bad("the sheet name is empty"));
    }
    let (row, col) =
        cached::parse_a1(cell).ok_or_else(|| bad("the cell part is not a single A1 reference"))?;
    Ok((sheet, row, col))
}

fn locate(engine: &Engine, key: &str) -> Result<(u32, i32, i32)> {
    let (sheet, row, col) = parse_key(key)?;
    let idx = engine.sheet_index(&sheet).ok_or_else(|| {
        Refusal::new(
            RefusalKind::TargetNotFound,
            format!(
                "there is no sheet named '{sheet}'; the sheets are: {}",
                engine
                    .sheet_names()
                    .iter()
                    .map(|s| format!("'{s}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .at(key.to_string())
    })?;
    Ok((idx, row, col))
}

/// What-if: set `inputs`, recalculate, and return the values of `outputs`.
/// Nothing is written; the file is unchanged.
pub fn evaluate(
    xlsx: &[u8],
    inputs: &[(String, CalcValue)],
    outputs: &[String],
) -> Result<BTreeMap<String, CalcValue>> {
    let (_book, mut engine) = open(xlsx)?;
    let out_cells = outputs
        .iter()
        .map(|k| locate(&engine, k).map(|c| (k.clone(), c)))
        .collect::<Result<Vec<_>>>()?;
    for (key, v) in inputs {
        let (s, r, c) = locate(&engine, key)?;
        if let CalcValue::Number(n) = v {
            if !n.is_finite() {
                return Err(Refusal::new(
                    RefusalKind::InvalidOp,
                    "input numbers must be finite (no NaN or infinity)",
                )
                .at(key.clone()));
            }
        }
        engine.set_input(key, s, r, c, v)?;
    }
    if !inputs.is_empty() {
        engine.evaluate()?;
    }
    let mut out = BTreeMap::new();
    for (key, (s, r, c)) in out_cells {
        let (v, _) = engine.value(s, r, c)?;
        out.insert(key, v);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(parse_key("Sheet1!B2").unwrap(), ("Sheet1".into(), 2, 2));
        assert_eq!(
            parse_key("'Bob''s Plan'!$C$10").unwrap(),
            ("Bob's Plan".into(), 10, 3)
        );
        assert_eq!(parse_key("Plan Q1!A1").unwrap(), ("Plan Q1".into(), 1, 1));
        assert_eq!(parse_key("A1").unwrap_err().kind, RefusalKind::InvalidOp);
        assert_eq!(
            parse_key("S!A1:B2").unwrap_err().kind,
            RefusalKind::InvalidOp
        );
    }

    #[test]
    fn not_a_zip_is_refused() {
        let e = recalc(b"hello").unwrap_err();
        assert_eq!(e.kind, RefusalKind::NotAZip);
    }
}
