//! Workbook checks: formula errors, stale ranges, accounting heuristics, calc flag.

use crate::addr::{cell_name, closest, qcell, qualified, Rect};
use crate::formula::{known_function, tokenize, Area, TokKind, FUNCTIONS};
use crate::model::{SheetData, Val, Workbook};
use crate::XlsxEngine;
use lumeo_core::{Check, FixOption, Result};
use serde_json::json;
use std::collections::BTreeSet;

const FAIL_ERRORS: &[&str] = &["#REF!", "#NAME?"];
const WARN_ERRORS: &[&str] = &[
    "#DIV/0!", "#VALUE!", "#N/A", "#NULL!", "#NUM!", "#SPILL!", "#CALC!",
];

pub fn verify(e: &XlsxEngine) -> Result<Vec<Check>> {
    let wb = &e.wb;
    Ok(vec![
        formula_errors(wb, e.baseline_errors.get()),
        stale_ranges(wb),
        hardcoded_totals(wb),
        sum_gaps(wb),
        trial_balance(wb),
        calc_flag(e),
    ])
}

/// One error found in a cell's cached value or formula.
struct ErrorCell {
    sheet: usize,
    row: u32,
    col: u32,
    loc: String,
    code: String,
    formula: Option<String>,
}

/// Error cells of a workbook before any edit. An error in the edited workbook
/// counts as pre-existing when the same sheet had the same error code either at
/// the same cell or in a formula with the same text (so it survives a rename).
/// An error moved by a row/column shift and rewritten does not match and still
/// fails: the check stays conservative.
#[derive(Debug, Default)]
pub struct ErrorBaseline {
    at: BTreeSet<(usize, u32, u32, String)>,
    formulas: BTreeSet<(usize, String, String)>,
}

impl ErrorBaseline {
    pub fn of(wb: &Workbook) -> ErrorBaseline {
        let mut b = ErrorBaseline::default();
        for e in error_cells(wb, &mut vec![]) {
            if let Some(f) = &e.formula {
                b.formulas.insert((e.sheet, f.clone(), e.code.clone()));
            }
            b.at.insert((e.sheet, e.row, e.col, e.code));
        }
        b
    }

    /// The same baseline after sheets moved: `f` maps an old sheet index to
    /// its new one (None = the sheet was deleted).
    pub(crate) fn remap_sheets(&self, f: impl Fn(usize) -> Option<usize>) -> ErrorBaseline {
        ErrorBaseline {
            at: self
                .at
                .iter()
                .filter_map(|(s, r, c, e)| Some((f(*s)?, *r, *c, e.clone())))
                .collect(),
            formulas: self
                .formulas
                .iter()
                .filter_map(|(s, t, e)| Some((f(*s)?, t.clone(), e.clone())))
                .collect(),
        }
    }

    fn contains(&self, e: &ErrorCell) -> bool {
        self.at.contains(&(e.sheet, e.row, e.col, e.code.clone()))
            || e.formula.as_ref().is_some_and(|f| {
                self.formulas
                    .contains(&(e.sheet, f.clone(), e.code.clone()))
            })
    }
}

fn formula_errors(wb: &Workbook, baseline: Option<&ErrorBaseline>) -> Check {
    let mut fails = vec![];
    let mut warns = vec![];
    let mut preexisting = 0usize;
    let mut options = vec![];
    for e in error_cells(wb, &mut options) {
        let entry = format!("{}: {}", e.loc, e.code);
        if FAIL_ERRORS.contains(&e.code.as_str()) {
            if baseline.is_some_and(|b| b.contains(&e)) {
                preexisting += 1;
                warns.push(format!("{entry} (already in the file before this edit)"));
            } else {
                fails.push(entry);
            }
        } else if WARN_ERRORS.contains(&e.code.as_str()) || e.code.starts_with('#') {
            warns.push(entry);
        }
    }
    let name = "xlsx.formula_errors";
    let mut c = if !fails.is_empty() {
        let mut locs = fails.clone();
        locs.extend(warns.clone());
        Check::fail(
            name,
            format!(
                "{} cell(s) with #REF!/#NAME? and {} with other errors",
                fails.len(),
                warns.len()
            ),
            locs,
        )
    } else if !warns.is_empty() {
        let detail = if preexisting > 0 {
            format!(
                "{} cell(s) show error values; {} #REF!/#NAME? cell(s) were already in the file before this edit",
                warns.len(),
                preexisting
            )
        } else {
            format!("{} cell(s) show error values", warns.len())
        };
        Check::warn(name, detail, warns)
    } else {
        Check::pass(name, "no formula errors in cached values or formulas")
    };
    c.options = options;
    c
}

/// Error codes a formula's text implies whatever its inputs are, in order of
/// appearance: error literals (`#REF!`, `#VALUE!`, ...), references that lost
/// their target (`Sheet1!#REF!`) and calls of functions Excel does not have
/// (`#NAME?`). Text inside string literals does not count.
pub(crate) fn formula_error_codes(wb: &Workbook, f: &str) -> Vec<String> {
    let mut codes: Vec<String> = vec![];
    let toks = tokenize(f);
    // LET / LAMBDA bind their own callable names
    let binds = toks.iter().any(|t| {
        matches!(&t.kind, TokKind::Func(n) if {
            let up = n.to_ascii_uppercase();
            matches!(up.trim_start_matches("_XLFN.").trim_start_matches("_XLPM."), "LET" | "LAMBDA")
        })
    });
    for t in toks {
        let code = match &t.kind {
            TokKind::Error(code) => code.to_ascii_uppercase(),
            TokKind::Ref { area: None, .. } => "#REF!".to_string(),
            TokKind::Func(n) if !binds && !known_function(n) && wb.name(n, None).is_none() => {
                "#NAME?".to_string()
            }
            _ => continue,
        };
        if code.starts_with('#') && !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

fn error_cells(wb: &Workbook, options: &mut Vec<FixOption>) -> Vec<ErrorCell> {
    let mut out = vec![];
    for (si, s) in wb.sheets.iter().enumerate() {
        for (&(r, c), cell) in &s.data.cells {
            let loc = qcell(&s.name, r, c);
            let mut codes: Vec<String> = vec![];
            if let Val::Err(code) = &cell.value {
                codes.push(code.to_ascii_uppercase());
            }
            if let Some(f) = &cell.formula {
                for t in tokenize(f) {
                    match &t.kind {
                        TokKind::Error(code) => codes.push(code.clone()),
                        TokKind::Ref { area: None, .. } => codes.push("#REF!".into()),
                        TokKind::Func(n) if !known_function(n) && wb.name(n, None).is_none() => {
                            codes.push("#NAME?".into());
                            let cands =
                                closest(&n.to_ascii_uppercase(), FUNCTIONS.iter().copied(), 1);
                            if let Some(best) = cands.first() {
                                let nf = format!("={}{}{}", &f[..t.start], best, &f[t.end..]);
                                options.push(FixOption::ops(
                                    format!("{loc}: replace unknown function {n} with {best}"),
                                    vec![
                                        json!({"op": "set_formula", "target": loc, "formula": nf}),
                                    ],
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            codes.sort();
            codes.dedup();
            for code in codes {
                if code.starts_with('#') {
                    out.push(ErrorCell {
                        sheet: si,
                        row: r,
                        col: c,
                        loc: loc.clone(),
                        code,
                        formula: cell.formula.clone(),
                    });
                }
            }
        }
    }
    out
}

/// A range that stops exactly one row/column before more contiguous data of the same kind.
fn one_short(sd: &SheetData, r: &Rect) -> Option<String> {
    let numeric = |v: &Val| matches!(v, Val::Num(_));
    let kind_same = |a: &Val, b: &Val| {
        (numeric(a) && numeric(b)) || (matches!(a, Val::Str(_)) && matches!(b, Val::Str(_)))
    };
    let summary_formula = |x: Option<&crate::model::Cell>| -> bool {
        x.and_then(|c| c.formula.as_deref()).is_some_and(summary)
    };
    // the next row is a total line: labelled so, or holding summary formulas
    let is_total_row = |row: u32| -> bool {
        (1..=3).any(|c| matches!(sd.val(row, c), Val::Str(s) if s.to_lowercase().contains("total")))
            || sd
                .cells
                .range((row, 0)..=(row, u32::MAX))
                .any(|(_, x)| summary_formula(Some(x)))
    };
    // the next column is a total column: summary formulas below/above, or a total header
    let is_total_col = |col: u32, row: u32| -> bool {
        sd.cells
            .iter()
            .any(|(&(rr, cc), x)| cc == col && rr != row && (summary_formula(Some(x)) || matches!(&x.value, Val::Str(s) if { let l = s.trim().to_lowercase(); l.contains("total") || l == "fy" || l == "ytd" })))
    };
    if r.cols() == 1 && r.rows() >= 2 {
        let c = r.c1;
        let filled = (r.r1..=r.r2).all(|row| !sd.is_blank(row, c));
        let next = r.r2 + 1;
        if filled && !sd.is_blank(next, c) && sd.is_blank(next + 1, c) {
            let last = sd.val(r.r2, c);
            let nv = sd.val(next, c);
            let next_is_formula = sd.get(next, c).is_some_and(|x| x.formula.is_some());
            let range_formula = sd.get(r.r2, c).is_some_and(|x| x.formula.is_some());
            if kind_same(last, nv) && next_is_formula == range_formula && !is_total_row(next) {
                return Some(cell_name(next, c));
            }
        }
    }
    if r.rows() == 1 && r.cols() >= 2 {
        let row = r.r1;
        let filled = (r.c1..=r.c2).all(|c| !sd.is_blank(row, c));
        let next = r.c2 + 1;
        if filled && !sd.is_blank(row, next) && sd.is_blank(row, next + 1) {
            let last = sd.val(row, r.c2);
            let nv = sd.val(row, next);
            let next_is_formula = sd.get(row, next).is_some_and(|x| x.formula.is_some());
            let range_formula = sd.get(row, r.c2).is_some_and(|x| x.formula.is_some());
            let label = matches!(nv, Val::Str(s) if { let l = s.trim().to_lowercase(); l.contains("total") || l == "fy" || l == "ytd" });
            if kind_same(last, nv)
                && next_is_formula == range_formula
                && !label
                && !is_total_col(next, row)
            {
                return Some(cell_name(row, next));
            }
        }
    }
    None
}

fn stale_ranges(wb: &Workbook) -> Check {
    let mut fails = vec![];
    let mut warns = vec![];
    // formulas with sheet refs: check sheet existence, #REF!
    let check_formula = |label: String,
                         f: &str,
                         ctx: Option<usize>,
                         fails: &mut Vec<String>,
                         warns: &mut Vec<String>| {
        for t in tokenize(f) {
            match &t.kind {
                TokKind::Ref { area: None, .. } | TokKind::Error(_)
                    if f[t.start..t.end].to_uppercase().contains("#REF!") =>
                {
                    fails.push(format!("{label}: {f} contains #REF!"));
                }
                TokKind::Ref {
                    sheet: Some(sr),
                    area,
                } if sr.book.is_none() => {
                    let Some(si) = wb.sheet_index(&sr.first) else {
                        fails.push(format!(
                            "{label}: {f} points at missing sheet '{}'",
                            sr.first
                        ));
                        continue;
                    };
                    if let Some(a) = area {
                        if !matches!(a, Area::Cols { .. } | Area::Rows { .. }) {
                            if let Some(next) = one_short(wb.data(si), &a.rect()) {
                                warns.push(format!(
                                    "{label}: {} stops one short of data in {next}",
                                    f[t.start..t.end].trim()
                                ));
                            }
                        }
                    }
                }
                TokKind::Ref {
                    sheet: None,
                    area: Some(a),
                } => {
                    if let Some(si) = ctx {
                        if !matches!(a, Area::Cols { .. } | Area::Rows { .. })
                            && !a.rect().is_cell()
                        {
                            if let Some(next) = one_short(wb.data(si), &a.rect()) {
                                warns.push(format!(
                                    "{label}: {} stops one short of data in {next}",
                                    a.text()
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    };
    for ch in &wb.charts {
        for se in &ch.series {
            for (role, f) in &se.refs {
                let label = format!(
                    "chart {} series {} {role}",
                    ch.title.clone().unwrap_or(ch.part.clone()),
                    se.index
                );
                check_formula(label, f, None, &mut fails, &mut warns);
            }
        }
    }
    for d in &wb.names {
        if d.name.starts_with("_xlnm._FilterDatabase") {
            continue;
        }
        check_formula(
            format!("name {}", d.name),
            &d.formula,
            d.local_sheet,
            &mut fails,
            &mut warns,
        );
    }
    for (si, s) in wb.sheets.iter().enumerate() {
        for v in &s.data.validations {
            let label = format!(
                "validation on {}",
                qualified(&s.name, v.sqref.first().unwrap_or(&Rect::cell(1, 1)))
            );
            if v.sqref.is_empty() {
                fails.push(format!("{label}: empty range"));
            }
            for f in v.formula1.iter().chain(v.formula2.iter()) {
                check_formula(label.clone(), f, Some(si), &mut fails, &mut warns);
            }
            for q in &v.sqref {
                if let Some(next) = one_short(&s.data, q) {
                    // validations on input columns: only flag when the cell below is an input of the same kind
                    warns.push(format!(
                        "{label}: {} stops one short of data in {next}",
                        q.a1()
                    ));
                }
            }
        }
        for cf in &s.data.cond_fmts {
            let label = format!(
                "conditional format on {}",
                qualified(&s.name, cf.sqref.first().unwrap_or(&Rect::cell(1, 1)))
            );
            for f in &cf.formulas {
                check_formula(label.clone(), f, Some(si), &mut fails, &mut warns);
            }
            for q in &cf.sqref {
                if let Some(next) = one_short(&s.data, q) {
                    warns.push(format!(
                        "{label}: {} stops one short of data in {next}",
                        q.a1()
                    ));
                }
            }
        }
    }
    for t in &wb.tables {
        let sd = wb.data(t.sheet);
        if let Some(d) = t.data_rect() {
            let next = t.rect.r2 + 1;
            if t.totals_rows == 0
                && (d.c1..=d.c2).all(|c| !sd.is_blank(next, c))
                && (d.c1..=d.c2).all(|c| sd.is_blank(next + 1, c))
            {
                warns.push(format!(
                    "table {} ({}) stops one row above data in row {next}",
                    t.name,
                    t.rect.a1()
                ));
            }
        }
    }
    fails.sort();
    fails.dedup();
    warns.sort();
    warns.dedup();
    let name = "xlsx.stale_ranges";
    if !fails.is_empty() {
        let mut locs = fails.clone();
        locs.extend(warns);
        Check::fail(
            name,
            format!("{} range(s) point at deleted sheets or #REF!", fails.len()),
            locs,
        )
    } else if !warns.is_empty() {
        Check::warn(
            name,
            format!(
                "{} range(s) look one row/column short of their data",
                warns.len()
            ),
            warns,
        )
    } else {
        Check::pass(
            name,
            "chart, name, validation, conditional-format and table ranges look intact",
        )
    }
}

fn is_total_text(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l == "total"
        || l.starts_with("total ")
        || l.ends_with(" total")
        || l.starts_with("subtotal")
        || l.contains("grand total")
        || l.starts_with("totals")
}

fn aggregate(f: &str) -> bool {
    tokenize(f).iter().any(|t| matches!(&t.kind, TokKind::Func(n) if matches!(n.to_ascii_uppercase().as_str(), "SUM" | "SUBTOTAL" | "AGGREGATE" | "SUMIF" | "SUMIFS")))
}

/// Formulas that summarize a line (totals, averages, counts).
fn summary(f: &str) -> bool {
    tokenize(f).iter().any(|t| {
        matches!(&t.kind, TokKind::Func(n) if matches!(n.to_ascii_uppercase().as_str(),
            "SUM" | "SUBTOTAL" | "AGGREGATE" | "SUMIF" | "SUMIFS" | "AVERAGE" | "AVERAGEIF" | "AVERAGEIFS" | "COUNT" | "COUNTA" | "MIN" | "MAX"))
    })
}

fn hardcoded_totals(wb: &Workbook) -> Check {
    let mut hits = vec![];
    for (si, s) in wb.sheets.iter().enumerate() {
        let sd = &s.data;
        let pivot_rects: Vec<Rect> = wb
            .pivot_tables
            .iter()
            .filter(|(p, _)| *p == si)
            .map(|(_, r)| *r)
            .collect();
        let Some(used) = sd.used() else { continue };
        for r in used.r1..=used.r2 {
            let row_cells: Vec<(u32, &crate::model::Cell)> = sd
                .cells
                .range((r, 0)..=(r, u32::MAX))
                .map(|(&(_, c), x)| (c, x))
                .collect();
            let labelled = row_cells.iter().any(|(_, x)| {
                x.formula.is_none() && matches!(&x.value, Val::Str(t) if is_total_text(t))
            });
            let agg_formulas = row_cells
                .iter()
                .filter(|(_, x)| x.formula.as_deref().is_some_and(aggregate))
                .count();
            for (c, x) in &row_cells {
                if x.formula.is_some()
                    || !matches!(x.value, Val::Num(_))
                    || pivot_rects.iter().any(|p| p.contains(r, *c))
                {
                    continue;
                }
                // a constant in a total line
                let left_f = sd
                    .get(r, c.saturating_sub(1))
                    .is_some_and(|y| y.formula.as_deref().is_some_and(aggregate));
                let right_f = sd
                    .get(r, c + 1)
                    .is_some_and(|y| y.formula.as_deref().is_some_and(aggregate));
                if (labelled && agg_formulas > 0)
                    || (left_f && right_f)
                    || (labelled
                        && row_cells.iter().all(|(_, y)| y.formula.is_none())
                        && is_sum_of_above(sd, r, *c))
                {
                    hits.push(format!(
                        "{}: {} is a typed number in a total line",
                        qcell(&s.name, r, *c),
                        x.value.display()
                    ));
                }
            }
        }
        // total columns: a column whose other numeric cells are aggregate formulas
        for c in used.c1..=used.c2 {
            let cells: Vec<(u32, &crate::model::Cell)> = (used.r1..=used.r2)
                .filter_map(|r| sd.get(r, c).map(|x| (r, x)))
                .collect();
            let aggs = cells
                .iter()
                .filter(|(_, x)| x.formula.as_deref().is_some_and(aggregate))
                .count();
            let consts: Vec<u32> = cells
                .iter()
                .filter(|(_, x)| x.formula.is_none() && matches!(x.value, Val::Num(_)))
                .map(|(r, _)| *r)
                .collect();
            if aggs >= 2 && consts.len() == 1 {
                let r = consts[0];
                let loc = qcell(&s.name, r, c);
                if !hits.iter().any(|h| h.starts_with(&format!("{loc}:")))
                    && !pivot_rects.iter().any(|p| p.contains(r, c))
                {
                    hits.push(format!(
                        "{loc}: {} is a typed number in a column of totals",
                        sd.val(r, c).display()
                    ));
                }
            }
        }
    }
    let name = "acct.hardcoded_totals";
    if hits.is_empty() {
        Check::pass(name, "no typed numbers found in total lines")
    } else {
        Check::warn(
            name,
            format!(
                "{} total(s) look hardcoded instead of calculated",
                hits.len()
            ),
            hits,
        )
    }
}

fn is_sum_of_above(sd: &SheetData, r: u32, c: u32) -> bool {
    let Some(v) = sd.val(r, c).as_num() else {
        return false;
    };
    let mut sum = 0.0;
    let mut n = 0;
    let mut rr = r;
    while rr > 1 {
        rr -= 1;
        match sd.val(rr, c) {
            Val::Num(x) => {
                sum += x;
                n += 1;
            }
            _ => break,
        }
    }
    n >= 2 && (sum - v).abs() < 0.005
}

fn sum_gaps(wb: &Workbook) -> Check {
    let mut hits = vec![];
    for (si, s) in wb.sheets.iter().enumerate() {
        let sd = &s.data;
        for (&(r, c), cell) in &sd.cells {
            let Some(f) = &cell.formula else { continue };
            let toks = tokenize(f);
            for (k, t) in toks.iter().enumerate() {
                let TokKind::Func(n) = &t.kind else { continue };
                if !n.eq_ignore_ascii_case("SUM") {
                    continue;
                }
                // first argument token after '('
                let arg = toks[k + 1..].iter().find(|x| {
                    !matches!(x.kind, TokKind::Op | TokKind::Space)
                        || matches!(x.kind, TokKind::Ref { .. })
                });
                let Some(arg) = arg else { continue };
                let TokKind::Ref {
                    sheet,
                    area: Some(area),
                } = &arg.kind
                else {
                    continue;
                };
                let tsi = match sheet {
                    None => si,
                    Some(sr) => match wb.sheet_index(&sr.first) {
                        Some(x) => x,
                        None => continue,
                    },
                };
                let rect = area.rect();
                let tsd = wb.data(tsi);
                let mut gaps = vec![];
                let numeric_const = |rr: u32, cc: u32| -> bool {
                    tsd.get(rr, cc).is_some_and(|x| {
                        matches!(x.value, Val::Num(_)) && x.formula.as_deref().is_none_or_not_agg()
                    })
                };
                if rect.cols() == 1 && rect.rows() >= 2 {
                    let cc = rect.c1;
                    for rr in [rect.r1.saturating_sub(1), rect.r2 + 1] {
                        if rr == 0 || (tsi == si && rr == r && cc == c) {
                            continue;
                        }
                        if numeric_const(rr, cc) && !row_is_total(tsd, rr) {
                            gaps.push(cell_name(rr, cc));
                        }
                    }
                } else if rect.rows() == 1 && rect.cols() >= 2 {
                    let rr = rect.r1;
                    for cc in [rect.c1.saturating_sub(1), rect.c2 + 1] {
                        if cc == 0 || (tsi == si && rr == r && cc == c) {
                            continue;
                        }
                        if numeric_const(rr, cc) {
                            gaps.push(cell_name(rr, cc));
                        }
                    }
                }
                for g in gaps {
                    hits.push(format!("{}: ={f} skips adjacent {g}", qcell(&s.name, r, c)));
                }
            }
        }
    }
    let name = "acct.sum_gaps";
    if hits.is_empty() {
        Check::pass(name, "no SUM ranges skip an adjacent number")
    } else {
        Check::warn(
            name,
            format!("{} SUM(s) skip an adjacent number", hits.len()),
            hits,
        )
    }
}

trait NotAgg {
    fn is_none_or_not_agg(&self) -> bool;
}
impl NotAgg for Option<&str> {
    fn is_none_or_not_agg(&self) -> bool {
        match self {
            None => true,
            Some(f) => !aggregate(f),
        }
    }
}

fn row_is_total(sd: &SheetData, r: u32) -> bool {
    sd.cells
        .range((r, 0)..=(r, u32::MAX))
        .any(|(_, x)| matches!(&x.value, Val::Str(s) if is_total_text(s)))
}

fn trial_balance(wb: &Workbook) -> Check {
    let name = "acct.trial_balance";
    let mut found = false;
    let mut bad = vec![];
    let mut ok = vec![];
    for s in &wb.sheets {
        let sd = &s.data;
        let Some(used) = sd.used() else { continue };
        for hr in used.r1..=used.r2.min(used.r1 + 20) {
            let find = |word: &str| -> Option<u32> {
                (used.c1..=used.c2).find(|&c| matches!(sd.val(hr, c), Val::Str(t) if t.trim().to_lowercase().starts_with(word)))
            };
            let (Some(dc), Some(cc)) = (find("debit"), find("credit")) else {
                continue;
            };
            found = true;
            let mut d = 0.0;
            let mut cr = 0.0;
            for r in hr + 1..=used.r2 {
                if row_is_total(sd, r) {
                    continue;
                }
                d += sd.val(r, dc).as_num().unwrap_or(0.0);
                cr += sd.val(r, cc).as_num().unwrap_or(0.0);
            }
            let loc = format!(
                "{} (debits {d:.2}, credits {cr:.2})",
                qualified(&s.name, &Rect::new(hr, dc.min(cc), used.r2, dc.max(cc)))
            );
            if (d - cr).abs() > 0.005 {
                bad.push(loc);
            } else {
                ok.push(loc);
            }
            break;
        }
    }
    if !found {
        Check::skipped(name, "no sheet has Debit and Credit columns")
    } else if bad.is_empty() {
        Check::pass(
            name,
            format!("debits equal credits on {} sheet(s)", ok.len()),
        )
    } else {
        Check::fail(name, "debits and credits do not balance", bad)
    }
}

fn calc_flag(e: &XlsxEngine) -> Check {
    let name = "xlsx.calc_flag";
    let needs = e.caches_cleared || !e.stale.is_empty();
    let set =
        e.wb.calc_pr
            .as_ref()
            .and_then(|c| c.get("fullCalcOnLoad"))
            .is_some_and(|v| v == "1" || v == "true");
    if !needs {
        return Check::pass(name, "no cached values were cleared");
    }
    if set {
        Check::pass(
            name,
            format!(
                "{} formula cell(s) need recalculation and fullCalcOnLoad is set",
                e.stale.len()
            ),
        )
    } else {
        Check::fail(name, "cached values were cleared but calcPr fullCalcOnLoad is not set; Excel may show stale numbers", vec!["workbook calcPr".into()])
    }
}
