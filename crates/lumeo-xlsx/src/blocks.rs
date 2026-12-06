//! Block detection (prototype, off unless `LUMEO_BLOCKS=1`).
//!
//! A *block* is a run of records under a header where every field is uniform:
//! each record holds the same kind of value in the same place (text, number,
//! bool, or the same formula once references are written relative to the
//! cell, R1C1 style). Records are rows (`axis: rows`, the usual table) or
//! columns (`axis: cols`, periods as columns); both are found by the same
//! code through a transposing [`View`]. Excel tables are explicit blocks.
//!
//! The detector is deliberately conservative. Whenever the cells look like a
//! block but something does not fit (a blank or odd record inside, mixed
//! formulas, merged cells, subtotals, another run with the same pattern, a
//! range elsewhere that covers more than the block), it reports the area as
//! `ambiguous` with the reason instead of a block. A confident wrong block is
//! the failure this prototype is tested against.
//!
//! What is NOT part of uniformity (documented limits):
//! - cell styles: zebra stripes and highlighted cells are common, so style ids
//!   may differ freely; only "number formatted as a date" is reported. One
//!   exception, used only to decline: a first record whose style differs from
//!   every record below it in each field looks like a second header line;
//! - hidden rows and columns: the model does not load them, a hidden record is
//!   an ordinary record;
//! - text-only areas: a block needs at least one non-text field, otherwise the
//!   header cannot be told from the records.

use crate::addr::{cell_name, col_letters, qcell, quote_sheet, Rect, MAX_COL, MAX_ROW};
use crate::formula::{rewrite, tokenize, Area, Coord, TokKind};
use crate::model::{Cell, FType, SheetData, Val, Workbook};
use crate::refmap::Axis;
use crate::XlsxEngine;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU8, Ordering};

/// Environment variable that turns the block features on (`1`, `true`, `on`).
pub const ENV: &str = "LUMEO_BLOCKS";
static OVERRIDE: AtomicU8 = AtomicU8::new(0);
/// Sheets with more value cells than this are not analysed.
const MAX_CELLS: usize = 400_000;
const MAX_DEPENDENTS: usize = 200;

/// Block features (outline `blocks`, `read blocks`, `add_row`, `add_col`) are
/// on when `LUMEO_BLOCKS` is set, unless [`set_enabled`] overrides it.
pub fn enabled() -> bool {
    match OVERRIDE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => matches!(
            std::env::var(ENV).as_deref(),
            Ok("1") | Ok("true") | Ok("on")
        ),
    }
}

/// Override the environment for this process (`None` = follow `LUMEO_BLOCKS`).
pub fn set_enabled(v: Option<bool>) {
    OVERRIDE.store(
        match v {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        },
        Ordering::Relaxed,
    );
}

/// What one cell holds, for the uniformity test.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Kind {
    Empty,
    Text,
    Number,
    Bool,
    Error,
    /// Formula text with every reference relative to the cell (R1C1 style).
    Formula(String),
}

impl Kind {
    fn word(&self) -> &'static str {
        match self {
            Kind::Empty => "empty",
            Kind::Text => "text",
            Kind::Number => "a number",
            Kind::Bool => "a boolean",
            Kind::Error => "an error",
            Kind::Formula(_) => "a formula",
        }
    }
}

/// A formula with every reference written relative to (row, col), so copies
/// of one formula down a column or across a row compare equal.
pub fn r1c1(f: &str, row: u32, col: u32) -> String {
    let toks = tokenize(f);
    rewrite(f, &toks, |t| {
        let TokKind::Ref {
            sheet,
            area: Some(area),
        } = &t.kind
        else {
            return None;
        };
        let rr = |c: &Coord| {
            if c.abs {
                format!("R{}", c.idx)
            } else {
                format!("R[{}]", c.idx as i64 - row as i64)
            }
        };
        let cc = |c: &Coord| {
            if c.abs {
                format!("C{}", c.idx)
            } else {
                format!("C[{}]", c.idx as i64 - col as i64)
            }
        };
        let body = match area {
            Area::Cell { row: r, col: c } => format!("{}{}", rr(r), cc(c)),
            Area::Range { r1, c1, r2, c2 } => {
                format!("{}{}:{}{}", rr(r1), cc(c1), rr(r2), cc(c2))
            }
            Area::Cols { c1, c2 } => format!("{}:{}", cc(c1), cc(c2)),
            Area::Rows { r1, r2 } => format!("{}:{}", rr(r1), rr(r2)),
        };
        let prefix = sheet
            .as_ref()
            .map(|s| format!("{}!", s.raw))
            .unwrap_or_default();
        Some(format!("{prefix}{body}"))
    })
}

fn blank(c: &Cell) -> bool {
    c.formula.is_none()
        && match &c.value {
            Val::Empty => true,
            Val::Str(s) => s.trim().is_empty(),
            _ => false,
        }
}

fn kind_of(cell: Option<&Cell>, r: u32, c: u32) -> Kind {
    let Some(cell) = cell else { return Kind::Empty };
    if let Some(f) = &cell.formula {
        return Kind::Formula(r1c1(f, r, c));
    }
    match &cell.value {
        Val::Empty => Kind::Empty,
        Val::Str(s) if s.trim().is_empty() => Kind::Empty,
        Val::Str(_) => Kind::Text,
        Val::Num(_) => Kind::Number,
        Val::Bool(_) => Kind::Bool,
        Val::Err(_) => Kind::Error,
    }
}

/// A sheet seen with records along `i` and fields along `j`: (row, col) for
/// `Axis::Row`, (col, row) for `Axis::Col`.
#[derive(Clone, Copy)]
struct View<'a> {
    sd: &'a SheetData,
    axis: Axis,
}

impl<'a> View<'a> {
    fn rc(&self, i: u32, j: u32) -> (u32, u32) {
        match self.axis {
            Axis::Row => (i, j),
            Axis::Col => (j, i),
        }
    }
    fn cell(&self, i: u32, j: u32) -> Option<&'a Cell> {
        let (r, c) = self.rc(i, j);
        self.sd.get(r, c)
    }
    fn kind(&self, i: u32, j: u32) -> Kind {
        let (r, c) = self.rc(i, j);
        kind_of(self.sd.get(r, c), r, c)
    }
    fn name(&self, i: u32, j: u32) -> String {
        let (r, c) = self.rc(i, j);
        cell_name(r, c)
    }
    /// (i1, i2, j1, j2) of a rect.
    fn span(&self, r: &Rect) -> (u32, u32, u32, u32) {
        match self.axis {
            Axis::Row => (r.r1, r.r2, r.c1, r.c2),
            Axis::Col => (r.c1, r.c2, r.r1, r.r2),
        }
    }
    fn rect(&self, i1: u32, i2: u32, j1: u32, j2: u32) -> Rect {
        match self.axis {
            Axis::Row => Rect::new(i1, j1, i2, j2),
            Axis::Col => Rect::new(j1, i1, j2, i2),
        }
    }
}

/// "row" / "column": the word for one record of this axis.
pub fn record_word(axis: Axis) -> &'static str {
    match axis {
        Axis::Row => "row",
        Axis::Col => "column",
    }
}

/// "column" / "row": the word for one field of this axis.
pub fn field_word(axis: Axis) -> &'static str {
    match axis {
        Axis::Row => "column",
        Axis::Col => "row",
    }
}

/// Sheet label of a record index: "7" (rows) or "D" (cols).
pub fn record_label(axis: Axis, i: u32) -> String {
    match axis {
        Axis::Row => i.to_string(),
        Axis::Col => col_letters(i),
    }
}

/// Sheet label of a field index: "D" (rows axis) or "7" (cols axis).
pub fn field_label(axis: Axis, j: u32) -> String {
    match axis {
        Axis::Row => col_letters(j),
        Axis::Col => j.to_string(),
    }
}

fn records_text(axis: Axis, a: u32, b: u32) -> String {
    if a == b {
        format!("{} {}", record_word(axis), record_label(axis, a))
    } else {
        format!(
            "{}s {}:{}",
            record_word(axis),
            record_label(axis, a),
            record_label(axis, b)
        )
    }
}

pub fn axis_name(axis: Axis) -> &'static str {
    match axis {
        Axis::Row => "rows",
        Axis::Col => "cols",
    }
}

/// One field of a block: a column of a rows block, a row of a cols block.
#[derive(Debug, Clone)]
pub struct Field {
    /// Sheet column (rows axis) or sheet row (cols axis).
    pub index: u32,
    /// Header text, when the header has a label for this field.
    pub label: Option<String>,
    /// text | number | date | bool | error | formula | mixed
    pub kind: &'static str,
    /// Formula of the last record (no leading '='), for formula fields.
    pub formula: Option<String>,
    /// The same formula with relative references (R1C1 style).
    pub pattern: Option<String>,
    pub note: Option<&'static str>,
}

impl Field {
    pub fn is_formula(&self) -> bool {
        self.kind == "formula"
    }
    /// Header label, or the sheet label of the field when it has none.
    pub fn key(&self, axis: Axis) -> String {
        self.label
            .clone()
            .unwrap_or_else(|| field_label(axis, self.index))
    }
}

/// Something outside the records that refers to the block.
#[derive(Debug, Clone, PartialEq)]
pub struct Dependent {
    /// formula | name | validation | conditional_format | chart_series
    pub kind: &'static str,
    pub location: String,
    pub range: String,
    /// The range follows the block when a record is added at its end.
    pub grows: bool,
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub sheet: usize,
    pub axis: Axis,
    /// Excel table (ListObject) name, for explicit blocks.
    pub table: Option<String>,
    /// Header row (rows axis) or header column (cols axis).
    pub header: Option<u32>,
    /// First and last record.
    pub first: u32,
    pub last: u32,
    /// First and last field.
    pub lo: u32,
    pub hi: u32,
    /// Totals records right after the last record.
    pub totals: Option<(u32, u32)>,
    pub fields: Vec<Field>,
    pub dependents: Vec<Dependent>,
    pub dependents_more: usize,
    /// Other cell areas that a sheet-wide insert at the end of the block
    /// would cut through (side-by-side layouts). Not empty = add is refused.
    pub beside: Vec<Rect>,
    /// The connected cell area the block was found in (the table's range for
    /// an Excel table).
    pub region: Rect,
}

impl Block {
    fn view_rect(&self, i1: u32, i2: u32) -> Rect {
        match self.axis {
            Axis::Row => Rect::new(i1, self.lo, i2, self.hi),
            Axis::Col => Rect::new(self.lo, i1, self.hi, i2),
        }
    }
    pub fn data_rect(&self) -> Rect {
        self.view_rect(self.first, self.last)
    }
    pub fn header_rect(&self) -> Option<Rect> {
        self.header.map(|h| self.view_rect(h, h))
    }
    pub fn totals_rect(&self) -> Option<Rect> {
        self.totals.map(|(a, b)| self.view_rect(a, b))
    }
    /// Header, records and totals.
    pub fn full_rect(&self) -> Rect {
        let a = self.header.unwrap_or(self.first).min(self.first);
        let b = self.totals.map(|t| t.1).unwrap_or(self.last);
        self.view_rect(a, b)
    }
    pub fn records(&self) -> u32 {
        self.last - self.first + 1
    }
    /// Last record or last totals record.
    pub fn end(&self) -> u32 {
        self.totals.map(|t| t.1).unwrap_or(self.last)
    }
}

/// An area that looks like a block but is not safe to treat as one.
#[derive(Debug, Clone)]
pub struct Ambiguous {
    pub sheet: usize,
    pub axis: Axis,
    /// The candidate records (and its header line when there is one).
    pub rect: Rect,
    pub first: u32,
    pub last: u32,
    pub lo: u32,
    pub hi: u32,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Detection {
    pub blocks: Vec<Block>,
    pub ambiguous: Vec<Ambiguous>,
    /// (sheet, why) for sheets that were not analysed.
    pub skipped: Vec<(usize, String)>,
}

/// Connected areas of value cells (8-neighbourhood), as bounding rects.
pub(crate) fn components(sd: &SheetData) -> Vec<Rect> {
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut id: HashMap<(u32, u32), usize> = HashMap::new();
    let mut parent: Vec<usize> = vec![];
    let mut rects: Vec<Rect> = vec![];
    for (&(r, c), cell) in &sd.cells {
        if blank(cell) {
            continue;
        }
        let me = parent.len();
        parent.push(me);
        rects.push(Rect::cell(r, c));
        id.insert((r, c), me);
        let near = [
            (r.wrapping_sub(1), c.wrapping_sub(1)),
            (r.wrapping_sub(1), c),
            (r.wrapping_sub(1), c + 1),
            (r, c.wrapping_sub(1)),
        ];
        for n in near {
            if let Some(&o) = id.get(&n) {
                let a = find(&mut parent, me);
                let b = find(&mut parent, o);
                if a != b {
                    parent[a] = b;
                    rects[b] = rects[b].union(&rects[a]);
                }
            }
        }
    }
    let mut out: Vec<Rect> = (0..parent.len())
        .filter(|&i| parent[i] == i)
        .map(|i| rects[i])
        .collect();
    out.sort();
    out
}

const AGGREGATES: &[&str] = &[
    "SUM",
    "SUBTOTAL",
    "AGGREGATE",
    "AVERAGE",
    "AVERAGEA",
    "COUNT",
    "COUNTA",
    "MIN",
    "MAX",
    "MEDIAN",
    "PRODUCT",
    "SUMPRODUCT",
    "SUMIF",
    "SUMIFS",
    "COUNTIF",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "STDEV",
    "STDEV.S",
    "STDEV.P",
    "VAR",
    "VAR.S",
    "VAR.P",
];

fn total_word(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    const WORDS: &[&str] = &[
        "total",
        "totals",
        "grand total",
        "subtotal",
        "sub-total",
        "sub total",
        "sum",
        "summe",
        "gesamt",
        "totale",
    ];
    WORDS.contains(&t.as_str())
        || t.starts_with("total ")
        || t.starts_with("grand total")
        || t.starts_with("subtotal")
        || t.ends_with(" total")
        || t.ends_with(" totals")
}

/// Same-sheet reference rects of a formula written on `sheet`.
fn same_sheet_refs(f: &str, sheet: &str) -> (Vec<(Rect, bool)>, bool) {
    let mut refs = vec![];
    let mut agg = false;
    for t in tokenize(f) {
        match &t.kind {
            TokKind::Func(n) => {
                let n = n.to_ascii_uppercase();
                let n = n.trim_start_matches("_XLFN.");
                if AGGREGATES.contains(&n) {
                    agg = true;
                }
            }
            TokKind::Ref {
                sheet: sr,
                area: Some(a),
            } => {
                let here = match sr {
                    None => true,
                    Some(s) => {
                        s.book.is_none() && s.last.is_none() && s.first.eq_ignore_ascii_case(sheet)
                    }
                };
                if here {
                    let whole = matches!(a, Area::Cols { .. } | Area::Rows { .. });
                    refs.push((a.rect(), whole));
                }
            }
            _ => {}
        }
    }
    (refs, agg)
}

enum TotalsCheck {
    Yes,
    Suspicious(String),
    No,
}

/// Is record `t` a totals record of records `p..=q` over fields `lo..=hi`?
fn totals_check(v: View, sheet: &str, t: u32, p: u32, q: u32, lo: u32, hi: u32) -> TotalsCheck {
    let mut agg = 0;
    for j in lo..=hi {
        let Some(cell) = v.cell(t, j) else { continue };
        let Some(f) = &cell.formula else {
            if blank(cell) || matches!(cell.value, Val::Str(_)) {
                continue;
            }
            return TotalsCheck::No;
        };
        let (refs, has_agg) = same_sheet_refs(f, sheet);
        let mut exact = false;
        let mut touches = false;
        for (rect, whole) in refs {
            let (i1, i2, j1, j2) = v.span(&rect);
            if whole || i2 < p || i1 > q {
                continue;
            }
            touches = true;
            if (i1 == p || i1 + 1 == p) && i2 == q {
                if j1 == j2 {
                    // one field over all the records: a total of that field
                    exact = true;
                } else if p == q {
                    // one record, several fields: a per-record formula (a
                    // running sum next to a ledger column), not a total
                    return TotalsCheck::No;
                } else {
                    // a grand total over several fields: fine, not counted
                    touches = exact;
                }
            } else {
                return TotalsCheck::Suspicious(format!(
                    "{} (={f}) uses {}, not exactly the block's {}",
                    v.name(t, j),
                    rect.a1(),
                    records_text(v.axis, p, q)
                ));
            }
        }
        if exact && has_agg {
            agg += 1;
        } else if touches {
            // refers to the records without aggregating them: a record-like line
            return TotalsCheck::No;
        }
    }
    if agg > 0 {
        TotalsCheck::Yes
    } else {
        TotalsCheck::No
    }
}

/// Why record `a` does not continue the pattern of records `p..=q`.
fn mismatch(v: View, a: u32, p: u32, q: u32, lo: u32, hi: u32, sig: &[Kind]) -> String {
    for j in lo..=hi {
        let k = v.kind(a, j);
        let want = &sig[(j - lo) as usize];
        if k == *want {
            continue;
        }
        let have = match (&k, want) {
            (Kind::Formula(_), Kind::Formula(_)) => "a different formula".to_string(),
            (Kind::Empty, _) => "empty".to_string(),
            _ => k.word().to_string(),
        };
        return format!(
            "{} is {have} where {} have {}",
            v.name(a, j),
            records_text(v.axis, p, q),
            want.word()
        );
    }
    format!(
        "{} repeats the pattern of {}",
        records_text(v.axis, a, a),
        records_text(v.axis, p, q)
    )
}

/// One run of data records with identical signatures.
struct Segment {
    p: u32,
    q: u32,
    lo: u32,
    hi: u32,
    sig: Vec<Kind>,
    header: Option<u32>,
    totals: Option<(u32, u32)>,
    reasons: Vec<String>,
    /// Forms a candidate (confident when `reasons` is empty).
    candidate: bool,
    region: Rect,
}

fn analyse(v: View, sheet: &str, region: Rect, segs: &mut Vec<Segment>) {
    let (i1, i2, j1, j2) = v.span(&region);
    if j1 == j2 {
        return;
    }
    let lines: Vec<Vec<Kind>> = (i1..=i2)
        .map(|i| (j1..=j2).map(|j| v.kind(i, j)).collect())
        .collect();
    let line = |i: u32| -> &Vec<Kind> { &lines[(i - i1) as usize] };
    let is_data = |s: &[Kind]| s.iter().any(|k| !matches!(k, Kind::Empty | Kind::Text));
    let rw = record_word(v.axis);
    let fw = field_word(v.axis);
    let mut i = i1;
    while i <= i2 {
        let sig = line(i);
        if !is_data(sig) {
            i += 1;
            continue;
        }
        let p = i;
        let mut q = i;
        while q < i2 && line(q + 1) == sig {
            q += 1;
        }
        i = q + 1;
        let first = sig.iter().position(|k| *k != Kind::Empty).unwrap_or(0) as u32;
        let last = sig.iter().rposition(|k| *k != Kind::Empty).unwrap_or(0) as u32;
        let (lo, hi) = (j1 + first, j1 + last);
        let trimmed: Vec<Kind> = sig[first as usize..=last as usize].to_vec();
        let mut seg = Segment {
            p,
            q,
            lo,
            hi,
            sig: trimmed.clone(),
            header: None,
            totals: None,
            reasons: vec![],
            candidate: false,
            region,
        };
        if lo == hi {
            segs.push(seg);
            continue;
        }
        let n = (hi - lo + 1) as usize;
        let mut reasons: Vec<String> = vec![];
        if let Some(g) = trimmed.iter().position(|k| *k == Kind::Empty) {
            reasons.push(format!(
                "{fw} {} is empty inside {} (two blocks side by side?)",
                field_label(v.axis, lo + g as u32),
                records_text(v.axis, p, q)
            ));
        }
        // header: the line right before the records, text only
        let mut header_ok = false;
        if p == i1 {
            reasons.push(format!(
                "there is no header {rw} before {}",
                records_text(v.axis, p, q)
            ));
        } else {
            let h = p - 1;
            let hs = &line(h)[first as usize..=last as usize];
            if let Some(b) = hs
                .iter()
                .position(|k| !matches!(k, Kind::Text | Kind::Empty))
            {
                reasons.push(if is_data(line(h)) && q > p {
                    format!(
                        "{} right before the block does not fit: {}",
                        records_text(v.axis, h, h),
                        mismatch(v, h, p, q, lo, hi, &trimmed)
                    )
                } else {
                    format!(
                        "{} is not a header: {} holds {}",
                        records_text(v.axis, h, h),
                        v.name(h, lo + b as u32),
                        hs[b].word()
                    )
                });
            } else {
                let labels = hs.iter().filter(|k| **k == Kind::Text).count();
                if labels < 2 || n - labels > n / 3 {
                    reasons.push(format!(
                        "{} has labels for only {labels} of the {n} {fw}s, so it is not a clear header",
                        records_text(v.axis, h, h)
                    ));
                } else {
                    header_ok = true;
                    seg.header = Some(h);
                    // a second line of labels right above: which one names the fields?
                    if h > i1 {
                        let above = &line(h - 1)[first as usize..=last as usize];
                        let texts = above.iter().filter(|k| **k == Kind::Text).count();
                        if texts >= 2 && above.iter().all(|k| matches!(k, Kind::Text | Kind::Empty))
                        {
                            reasons.push(format!(
                                "two header {rw}s ({} and {}) sit before the records; it is unclear which labels name the {fw}s",
                                record_label(v.axis, h - 1),
                                record_label(v.axis, h)
                            ));
                        }
                    }
                }
            }
        }
        // the first record may be a second header line that happens to hold
        // numbers (years, period numbers): consecutive integers across its
        // number fields, or a format that differs from every record below
        if q > p {
            let nums: Vec<f64> = (lo..=hi)
                .filter_map(|j| match v.cell(p, j) {
                    Some(c) if c.formula.is_none() => c.value.as_num(),
                    _ => None,
                })
                .collect();
            let whole = nums.iter().all(|n| n.fract() == 0.0);
            let steps = nums.windows(2).all(|w| w[1] - w[0] == 1.0);
            let years = nums.iter().all(|n| (1900.0..=2100.0).contains(n));
            if whole && steps && (nums.len() >= 3 || (nums.len() == 2 && years)) {
                reasons.push(format!(
                    "{} holds consecutive numbers ({}): it may be a header line of periods, not a record",
                    records_text(v.axis, p, p),
                    nums.iter()
                        .take(4)
                        .map(|n| crate::model::fmt_num(*n))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            } else if q > p + 1 {
                let style = |i: u32, j: u32| v.cell(i, j).map(|c| c.style).unwrap_or(0);
                let odd = (lo..=hi).all(|j| {
                    let below = style(p + 1, j);
                    style(p, j) != below && (p + 2..=q).all(|i| style(i, j) == below)
                });
                if odd {
                    reasons.push(format!(
                        "{} is formatted differently from every {rw} below it, in each {fw}: it may be a second header line",
                        records_text(v.axis, p, p)
                    ));
                }
            }
        }
        // a hard-coded total as the last record cannot be told from data
        for j in lo..=hi {
            if let Some(Val::Str(s)) = v
                .cell(q, j)
                .filter(|c| c.formula.is_none())
                .map(|c| &c.value)
            {
                if total_word(s) && q > p {
                    reasons.push(format!(
                        "{} looks like a total ('{}') but holds values, not formulas over the block",
                        records_text(v.axis, q, q),
                        s.trim()
                    ));
                    break;
                }
            }
        }
        // totals: lines right after the records that aggregate exactly them
        let mut t = q + 1;
        let mut totals: Option<(u32, u32)> = None;
        while t <= i2 {
            match totals_check(v, sheet, t, p, q, lo, hi) {
                TotalsCheck::Yes => {
                    totals = Some((totals.map(|x| x.0).unwrap_or(t), t));
                    t += 1;
                }
                TotalsCheck::Suspicious(why) => {
                    reasons.push(why);
                    break;
                }
                TotalsCheck::No => break,
            }
        }
        seg.totals = totals;
        // what follows without a blank line must be plain text (notes, the
        // header of a block stacked below)
        let after = totals.map(|x| x.1).unwrap_or(q) + 1;
        if after <= i2 && is_data(&line(after)[first as usize..=last as usize]) {
            reasons.push(if totals.is_some() {
                format!(
                    "{} continues right after the totals {rw} (subtotals inside the block?)",
                    records_text(v.axis, after, after)
                )
            } else {
                format!(
                    "{} follows without a blank {rw} but does not fit: {}",
                    records_text(v.axis, after, after),
                    mismatch(v, after, p, q, lo, hi, &trimmed)
                )
            });
        }
        // merged cells and array formulas
        let top = if header_ok { p - 1 } else { p };
        let body = v.rect(top, totals.map(|x| x.1).unwrap_or(q), lo, hi);
        for m in &v.sd.merged {
            if !m.intersects(&body) {
                continue;
            }
            let (m1, m2, _, _) = v.span(m);
            reasons.push(if header_ok && m1 == top && m2 == top {
                format!("the header has merged cells ({})", m.a1())
            } else {
                format!("merged cells {} cross the block", m.a1())
            });
            break;
        }
        let data = v.rect(p, q, lo, hi);
        let array = v.sd.arrays.iter().any(|(_, _, r)| r.intersects(&data))
            || (lo..=hi).any(|j| {
                v.cell(p, j)
                    .is_some_and(|c| matches!(c.ftype, FType::Array(_)))
            });
        if array {
            reasons.push("the block holds array formulas".to_string());
        }
        // one record only counts when a header and a totals line frame it
        seg.candidate = q > p || (reasons.is_empty() && totals.is_some());
        seg.reasons = reasons;
        segs.push(seg);
    }
}

fn any_value(sd: &SheetData, r: &Rect) -> bool {
    sd.cells
        .range((r.r1, 0)..=(r.r2, u32::MAX))
        .any(|(&(_, c), x)| c >= r.c1 && c <= r.c2 && !blank(x))
}

enum Use {
    Ignore,
    Dep(bool, Option<&'static str>),
    Problem(String),
}

/// How a range elsewhere relates to records `p..=q` (totals up to `end`).
#[allow(clippy::too_many_arguments)]
fn classify(v: View, rect: &Rect, whole: bool, p: u32, q: u32, end: u32, lo: u32, hi: u32) -> Use {
    let (i1, i2, j1, j2) = v.span(rect);
    let max = match v.axis {
        Axis::Row => MAX_ROW,
        Axis::Col => MAX_COL,
    };
    if whole || (i1 == 1 && i2 == max) {
        return Use::Ignore;
    }
    if j2 + 2 < lo || j1 > hi + 2 {
        return Use::Ignore;
    }
    if i1 > end || i2 < p {
        return Use::Ignore;
    }
    if i1 > q {
        return Use::Dep(false, Some("reads the totals"));
    }
    if i1 == i2 {
        // one record: a per-record reference, unless the block is one record
        return if p == q {
            Use::Dep(false, Some("one record: does not grow"))
        } else {
            Use::Ignore
        };
    }
    if i2 < q {
        return Use::Ignore;
    }
    if i2 == q {
        return Use::Dep(true, None);
    }
    if i2 <= end {
        return Use::Dep(true, Some("includes the totals"));
    }
    // runs past the block: fine over empty cells, a warning sign over data
    let beyond = v.rect(end + 1, i2, j1, j2);
    if any_value(v.sd, &beyond) {
        Use::Problem(format!(
            "{} runs past the last {} {} into more data",
            rect.a1(),
            record_word(v.axis),
            record_label(v.axis, q)
        ))
    } else {
        Use::Dep(true, Some("has room below the block"))
    }
}

struct Frame {
    p: u32,
    q: u32,
    end: u32,
    lo: u32,
    hi: u32,
}

/// Everything outside the records that refers to them, and reasons to doubt
/// the block (a range that covers more data than the block).
fn dependents(
    e: &XlsxEngine,
    si: usize,
    v: View,
    fr: &Frame,
) -> (Vec<Dependent>, usize, Vec<String>) {
    let wb = &e.wb;
    let sheet = &wb.sheets[si].name;
    let (p, q, end, lo, hi) = (fr.p, fr.q, fr.end, fr.lo, fr.hi);
    let mut deps: Vec<Dependent> = vec![];
    let mut problems: Vec<String> = vec![];
    let mut more = 0usize;
    // growing ranges that start at the first record (or the header) / at the second record
    let (mut from_first, mut from_second) = (0usize, 0usize);
    let mut add = |kind: &'static str, location: String, rect: &Rect, whole: bool| match classify(
        v, rect, whole, p, q, end, lo, hi,
    ) {
        Use::Ignore => {}
        Use::Dep(grows, note) => {
            let start = v.span(rect).0;
            if grows && start <= p {
                from_first += 1;
            } else if grows && start == p + 1 && q > p + 1 {
                from_second += 1;
            }
            let d = Dependent {
                kind,
                location,
                range: rect.a1(),
                grows,
                note,
            };
            if deps.contains(&d) {
                return;
            }
            if deps.len() < MAX_DEPENDENTS {
                deps.push(d);
            } else {
                more += 1;
            }
        }
        Use::Problem(why) => problems.push(format!("{kind} {location}: {why}")),
    };
    let data = v.rect(p, q, lo, hi);
    let full = v.rect(p.saturating_sub(1).max(1), end, lo, hi);
    let totals = if end > q {
        Some(v.rect(q + 1, end, lo, hi))
    } else {
        None
    };
    let graph = e.graph();
    // Records that reach across the block's edge are wider than the block:
    // a formula beside the block that uses the block's cell of its own
    // record, or a block formula that uses a cell of its record outside the
    // block (two halves of one table split by an empty spacer).
    let mut wider: Vec<String> = vec![];
    for id in graph.direct_dependents(si, &full) {
        let n = &graph.nodes[id];
        if n.sheet == si
            && (data.contains(n.row, n.col) || totals.is_some_and(|t| t.contains(n.row, n.col)))
        {
            continue;
        }
        let loc = qcell(&wb.sheets[n.sheet].name, n.row, n.col);
        let (ni, _, nj, _) = v.span(&Rect::cell(n.row, n.col));
        let beside = n.sheet == si && ni >= p && ni <= q && (nj < lo || nj > hi);
        for (ps, rect) in &n.prec.areas {
            if *ps != si {
                continue;
            }
            let (i1, i2, j1, j2) = v.span(rect);
            if beside && wider.is_empty() && i1 == ni && i2 == ni && j1 <= hi && j2 >= lo {
                wider.push(format!(
                    "{} beside the block uses {} of its own {}: the table seems wider than these {}s",
                    cell_name(n.row, n.col),
                    rect.a1(),
                    record_word(v.axis),
                    field_word(v.axis)
                ));
            }
            add("formula", loc.clone(), rect, false);
        }
    }
    for j in lo..=hi {
        let (r, c) = v.rc(p, j);
        let Some(n) = graph.pos.get(&(si, r, c)).map(|&id| &graph.nodes[id]) else {
            continue;
        };
        for (ps, rect) in &n.prec.areas {
            let (i1, i2, j1, j2) = v.span(rect);
            if *ps == si
                && wider.is_empty()
                && i1 == p
                && i2 == p
                && (j2 < lo || j1 > hi)
                && any_value(v.sd, rect)
            {
                wider.push(format!(
                    "{} uses {} of its own {}, outside the block: the table seems wider than these {}s",
                    cell_name(r, c),
                    rect.a1(),
                    record_word(v.axis),
                    field_word(v.axis)
                ));
            }
        }
    }
    let on_sheet = |f: &str, ctx: Option<usize>| -> Vec<(Rect, bool)> {
        let mut out = vec![];
        for t in tokenize(f) {
            if let TokKind::Ref {
                sheet: sr,
                area: Some(a),
            } = &t.kind
            {
                let target = match sr {
                    Some(s) if s.book.is_none() && s.last.is_none() => wb.sheet_index(&s.first),
                    Some(_) => None,
                    None => ctx,
                };
                if target == Some(si) {
                    out.push((a.rect(), matches!(a, Area::Cols { .. } | Area::Rows { .. })));
                }
            }
        }
        out
    };
    for nm in wb.names.iter().filter(|n| !n.name.starts_with("_xlnm")) {
        for (rect, whole) in on_sheet(&nm.formula, nm.local_sheet) {
            add("name", nm.name.clone(), &rect, whole);
        }
    }
    for val in &v.sd.validations {
        for r in &val.sqref {
            add("validation", r.a1(), r, false);
        }
    }
    for cf in &v.sd.cond_fmts {
        for r in &cf.sqref {
            add("conditional_format", r.a1(), r, false);
        }
    }
    for ch in &wb.charts {
        for s in &ch.series {
            for (role, f) in &s.refs {
                for (rect, whole) in on_sheet(f, None) {
                    add(
                        "chart_series",
                        format!("{} series {} {role}", ch.part, s.index),
                        &rect,
                        whole,
                    );
                }
            }
        }
    }
    let _ = sheet;
    problems.extend(wider);
    if from_second > 0 && from_first == 0 {
        problems.push(format!(
            "{from_second} range(s) over the block start at {} {}, not at its first {} {}: that one may be a second header line",
            record_word(v.axis),
            record_label(v.axis, p + 1),
            record_word(v.axis),
            record_label(v.axis, p)
        ));
    }
    (deps, more, problems)
}

fn fields_of(wb: &Workbook, v: View, seg: &Segment) -> Vec<Field> {
    (seg.lo..=seg.hi)
        .map(|j| {
            let k = &seg.sig[(j - seg.lo) as usize];
            let label = seg
                .header
                .and_then(|h| match v.cell(h, j).map(|c| &c.value) {
                    Some(Val::Str(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    _ => None,
                });
            let mut note = None;
            let kind = match k {
                Kind::Empty => "empty",
                Kind::Text => {
                    let numeric = (seg.p..=seg.q).all(|i| match v.cell(i, j).map(|c| &c.value) {
                        Some(Val::Str(s)) => s.trim().replace(',', "").parse::<f64>().is_ok(),
                        _ => false,
                    });
                    if numeric {
                        note = Some("numbers stored as text");
                    }
                    "text"
                }
                Kind::Number => {
                    let dates =
                        (seg.p..=seg.q).all(|i| v.cell(i, j).is_some_and(|c| wb.is_date_cell(c)));
                    if dates {
                        "date"
                    } else {
                        "number"
                    }
                }
                Kind::Bool => "bool",
                Kind::Error => "error",
                Kind::Formula(_) => "formula",
            };
            let (formula, pattern) = match k {
                Kind::Formula(p) => (
                    v.cell(seg.q, j).and_then(|c| c.formula.clone()),
                    Some(p.clone()),
                ),
                _ => (None, None),
            };
            Field {
                index: j,
                label,
                kind,
                formula,
                pattern,
                note,
            }
        })
        .collect()
}

fn table_blocks(e: &XlsxEngine, si: usize, out: &mut Detection) {
    let wb = &e.wb;
    let sd = wb.data(si);
    let v = View {
        sd,
        axis: Axis::Row,
    };
    for t in wb.tables.iter().filter(|t| t.sheet == si) {
        let Some(d) = t.data_rect() else { continue };
        let fields: Vec<Field> = t
            .columns
            .iter()
            .enumerate()
            .map(|(k, col)| {
                let j = t.rect.c1 + k as u32;
                let kinds: BTreeSet<&'static str> = (d.r1..=d.r2)
                    .map(|r| match kind_of(sd.get(r, j), r, j) {
                        Kind::Empty => "empty",
                        Kind::Text => "text",
                        Kind::Number => "number",
                        Kind::Bool => "bool",
                        Kind::Error => "error",
                        Kind::Formula(_) => "formula",
                    })
                    .collect();
                let last = sd.get(d.r2, j).and_then(|c| c.formula.clone());
                let is_formula = col.calc.is_some() || kinds.iter().eq(["formula"].iter());
                Field {
                    index: j,
                    label: Some(col.name.clone()),
                    kind: if is_formula {
                        "formula"
                    } else if kinds.len() == 1 {
                        kinds.into_iter().next().unwrap_or("empty")
                    } else {
                        "mixed"
                    },
                    formula: if is_formula {
                        last.clone().or_else(|| col.calc.clone())
                    } else {
                        None
                    },
                    pattern: if is_formula {
                        last.map(|f| r1c1(&f, d.r2, j))
                    } else {
                        None
                    },
                    note: None,
                }
            })
            .collect();
        let totals = if t.totals_rows > 0 {
            Some((t.rect.r2 + 1 - t.totals_rows, t.rect.r2))
        } else {
            None
        };
        let fr = Frame {
            p: d.r1,
            q: d.r2,
            end: t.rect.r2,
            lo: t.rect.c1,
            hi: t.rect.c2,
        };
        let (deps, more, _) = dependents(e, si, v, &fr);
        out.blocks.push(Block {
            sheet: si,
            axis: Axis::Row,
            table: Some(t.name.clone()),
            header: if t.header_rows > 0 {
                Some(t.rect.r1)
            } else {
                None
            },
            first: d.r1,
            last: d.r2,
            lo: t.rect.c1,
            hi: t.rect.c2,
            totals,
            fields,
            dependents: deps,
            dependents_more: more,
            beside: vec![],
            region: t.rect,
        });
    }
}

/// Areas other than `own` that an insert before record `k` would cut through.
pub(crate) fn cut_by_insert(sd: &SheetData, axis: Axis, own: &Rect, k: u32) -> Vec<Rect> {
    let v = View { sd, axis };
    components(sd)
        .into_iter()
        .filter(|c| {
            let (i1, i2, _, _) = v.span(c);
            c != own && !own.contains_rect(c) && i1 < k && k <= i2
        })
        .collect()
}

fn detect_sheet(e: &XlsxEngine, si: usize, out: &mut Detection) {
    let wb = &e.wb;
    let s = &wb.sheets[si];
    if !s.is_worksheet {
        return;
    }
    let sd: &SheetData = &s.data;
    table_blocks(e, si, out);
    if sd.cells.len() > MAX_CELLS {
        out.skipped.push((
            si,
            format!(
                "{} cells: too large for block detection (limit {MAX_CELLS})",
                sd.cells.len()
            ),
        ));
        return;
    }
    let reserved: Vec<Rect> = wb
        .tables
        .iter()
        .filter(|t| t.sheet == si)
        .map(|t| t.rect)
        .chain(
            wb.pivot_tables
                .iter()
                .filter(|(ps, _)| *ps == si)
                .map(|(_, r)| *r),
        )
        .collect();
    let comps: Vec<Rect> = components(sd)
        .into_iter()
        .filter(|c| !reserved.iter().any(|r| r.intersects(c)))
        .collect();
    let mut blocks: Vec<Block> = vec![];
    let mut doubts: Vec<Ambiguous> = vec![];
    for axis in [Axis::Row, Axis::Col] {
        let v = View { sd, axis };
        let mut segs: Vec<Segment> = vec![];
        for c in &comps {
            analyse(v, &s.name, *c, &mut segs);
        }
        // ranges elsewhere that cover more data than the block
        let mut found: Vec<Option<(Vec<Dependent>, usize)>> = Vec::with_capacity(segs.len());
        for seg in segs.iter_mut() {
            if !(seg.candidate && seg.reasons.is_empty()) {
                found.push(None);
                continue;
            }
            let fr = Frame {
                p: seg.p,
                q: seg.q,
                end: seg.totals.map(|t| t.1).unwrap_or(seg.q),
                lo: seg.lo,
                hi: seg.hi,
            };
            let (deps, more, problems) = dependents(e, si, v, &fr);
            seg.reasons.extend(problems);
            found.push(Some((deps, more)));
        }
        // another run with the same pattern in the same fields that is not a
        // clean block itself: a blank line inside, subtotals, a headerless twin
        loop {
            let clean: Vec<bool> = segs
                .iter()
                .map(|x| x.candidate && x.reasons.is_empty())
                .collect();
            let mut hit: Vec<(usize, String)> = vec![];
            for (a, x) in segs.iter().enumerate() {
                if !clean[a] {
                    continue;
                }
                if let Some((_, y)) = segs
                    .iter()
                    .enumerate()
                    .find(|(b, y)| *b != a && !clean[*b] && y.lo == x.lo && y.sig == x.sig)
                {
                    hit.push((
                        a,
                        format!(
                            "{} have the same pattern but are not part of a clean block (a blank {} inside the block, subtotals, or a second block without a header?)",
                            records_text(axis, y.p, y.q),
                            record_word(axis)
                        ),
                    ));
                }
            }
            if hit.is_empty() {
                break;
            }
            for (a, why) in hit {
                segs[a].reasons.push(why);
            }
        }
        for (seg, deps) in segs.iter().zip(found) {
            if !seg.candidate {
                continue;
            }
            if seg.reasons.is_empty() {
                let (dependents, dependents_more) = deps.unwrap_or_default();
                let own = seg.region;
                blocks.push(Block {
                    sheet: si,
                    axis,
                    table: None,
                    header: seg.header,
                    first: seg.p,
                    last: seg.q,
                    lo: seg.lo,
                    hi: seg.hi,
                    totals: seg.totals,
                    fields: fields_of(wb, v, seg),
                    dependents,
                    dependents_more,
                    beside: cut_by_insert(sd, axis, &own, seg.q + 1),
                    region: own,
                });
            } else {
                let top = seg.header.unwrap_or(seg.p);
                doubts.push(Ambiguous {
                    sheet: si,
                    axis,
                    rect: v.rect(
                        top,
                        seg.totals.map(|t| t.1).unwrap_or(seg.q),
                        seg.lo,
                        seg.hi,
                    ),
                    first: seg.p,
                    last: seg.q,
                    lo: seg.lo,
                    hi: seg.hi,
                    reasons: seg.reasons.clone(),
                });
            }
        }
    }
    // A doubt in one direction is dropped where a clean block of the other
    // direction explains the same cells (a quarter-by-metric grid is a clean
    // cols block even though its rows are not uniform).
    doubts.retain(|d| {
        !blocks
            .iter()
            .any(|b| b.axis != d.axis && b.full_rect().intersects(&d.rect))
    });
    out.blocks.extend(blocks);
    out.ambiguous.extend(doubts);
}

/// Detect blocks on one sheet (`only`) or on every sheet.
pub fn detect(e: &XlsxEngine, only: Option<usize>) -> Detection {
    let mut out = Detection::default();
    for si in 0..e.wb.sheets.len() {
        if only.is_none_or(|o| o == si) {
            detect_sheet(e, si, &mut out);
        }
    }
    out
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn field_text(f: &Field, axis: Axis) -> String {
    let what = match (&f.formula, f.kind) {
        (Some(x), _) => format!("={}", trunc(x, 40)),
        (None, k) => k.to_string(),
    };
    format!("{}:{what}", trunc(&f.key(axis), 24))
}

fn dependents_text(b: &Block) -> Option<String> {
    if b.dependents.is_empty() {
        return None;
    }
    let mut parts: Vec<String> = vec![];
    let names: Vec<&str> = b
        .dependents
        .iter()
        .filter(|d| d.kind == "name")
        .map(|d| d.location.as_str())
        .collect();
    if !names.is_empty() {
        parts.push(format!("name {}", names.join(", ")));
    }
    for (kind, one, many) in [
        ("validation", "validation", "validations"),
        (
            "conditional_format",
            "conditional format",
            "conditional formats",
        ),
        ("chart_series", "chart range", "chart ranges"),
        ("formula", "formula range", "formula ranges"),
    ] {
        let n = b.dependents.iter().filter(|d| d.kind == kind).count();
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    if b.dependents_more > 0 {
        parts.push(format!("{} more", b.dependents_more));
    }
    Some(parts.join("; "))
}

/// Compact per-sheet listing for `outline`: (blocks, ambiguous).
pub fn outline_json(
    det: &Detection,
    si: usize,
    max_blocks: usize,
    max_fields: usize,
) -> (Option<Value>, Option<Value>) {
    let mine: Vec<&Block> = det.blocks.iter().filter(|b| b.sheet == si).collect();
    let blocks = if mine.is_empty() || max_blocks == 0 {
        None
    } else {
        let mut list: Vec<Value> = mine
            .iter()
            .take(max_blocks)
            .map(|b| {
                let mut o = serde_json::Map::new();
                o.insert("data".into(), json!(b.data_rect().a1_range()));
                o.insert("axis".into(), json!(axis_name(b.axis)));
                if let Some(t) = &b.table {
                    o.insert("table".into(), json!(t));
                }
                if max_fields > 0 {
                    let mut f: Vec<String> = b
                        .fields
                        .iter()
                        .take(max_fields)
                        .map(|f| field_text(f, b.axis))
                        .collect();
                    if b.fields.len() > max_fields {
                        f.push(format!("+{} more", b.fields.len() - max_fields));
                    }
                    o.insert(format!("{}s", field_word(b.axis)), json!(f));
                }
                if let Some(t) = b.totals_rect() {
                    o.insert("totals".into(), json!(t.a1_range()));
                }
                if let Some(d) = dependents_text(b) {
                    o.insert("dependents".into(), json!(d));
                }
                if !b.beside.is_empty() {
                    o.insert(
                        "beside".into(),
                        json!(b.beside.iter().map(|r| r.a1()).collect::<Vec<_>>()),
                    );
                }
                Value::Object(o)
            })
            .collect();
        if mine.len() > max_blocks {
            list.push(json!(format!("+{} more", mine.len() - max_blocks)));
        }
        Some(Value::Array(list))
    };
    let doubts: Vec<&Ambiguous> = det.ambiguous.iter().filter(|a| a.sheet == si).collect();
    let ambiguous = if doubts.is_empty() || max_blocks == 0 {
        None
    } else {
        let mut list: Vec<Value> = doubts
            .iter()
            .take(max_blocks)
            .map(|a| {
                json!({
                    "range": a.rect.a1_range(),
                    "axis": axis_name(a.axis),
                    "why": trunc(a.reasons.first().map(|s| s.as_str()).unwrap_or(""), 140),
                })
            })
            .collect();
        if doubts.len() > max_blocks {
            list.push(json!(format!("+{} more", doubts.len() - max_blocks)));
        }
        Some(Value::Array(list))
    };
    (blocks, ambiguous)
}

/// The op that adds a record to a block, with placeholder values.
fn example_op(wb: &Workbook, b: &Block) -> Value {
    let mut values = serde_json::Map::new();
    for f in b
        .fields
        .iter()
        .filter(|f| !f.is_formula() && f.kind != "empty")
    {
        values.insert(f.key(b.axis), Value::Null);
    }
    json!({
        "op": if b.axis == Axis::Row { "add_row" } else { "add_col" },
        "block": format!("{}!{}", quote_sheet(&wb.sheets[b.sheet].name), b.data_rect().a1_range()),
        "values": values,
    })
}

/// Full detail for `read blocks` / `read blocks:<Sheet>`.
pub fn detail_json(det: &Detection, wb: &Workbook, target: &str) -> Value {
    let blocks: Vec<Value> = det
        .blocks
        .iter()
        .map(|b| {
            let mut o = serde_json::Map::new();
            o.insert("sheet".into(), json!(wb.sheets[b.sheet].name));
            o.insert("axis".into(), json!(axis_name(b.axis)));
            if let Some(t) = &b.table {
                o.insert("table".into(), json!(t));
            }
            o.insert("data".into(), json!(b.data_rect().a1_range()));
            o.insert(
                "header".into(),
                json!(b.header_rect().map(|r| r.a1_range())),
            );
            o.insert(
                "totals".into(),
                json!(b.totals_rect().map(|r| r.a1_range())),
            );
            o.insert("records".into(), json!(b.records()));
            let fields: Vec<Value> = b
                .fields
                .iter()
                .map(|f| {
                    let mut m = serde_json::Map::new();
                    m.insert(
                        field_word(b.axis).into(),
                        json!(field_label(b.axis, f.index)),
                    );
                    m.insert("label".into(), json!(f.label));
                    m.insert("kind".into(), json!(f.kind));
                    if let Some(x) = &f.formula {
                        m.insert("formula".into(), json!(format!("={x}")));
                    }
                    if let Some(x) = &f.pattern {
                        m.insert("pattern".into(), json!(format!("={x}")));
                    }
                    if let Some(n) = f.note {
                        m.insert("note".into(), json!(n));
                    }
                    Value::Object(m)
                })
                .collect();
            o.insert(format!("{}s", field_word(b.axis)), json!(fields));
            let deps: Vec<Value> = b
                .dependents
                .iter()
                .map(|d| {
                    let mut m = json!({"kind": d.kind, "at": d.location, "range": d.range, "grows": d.grows});
                    if let Some(n) = d.note {
                        m["note"] = json!(n);
                    }
                    m
                })
                .collect();
            o.insert("dependents".into(), json!(deps));
            if b.dependents_more > 0 {
                o.insert("dependents_more".into(), json!(b.dependents_more));
            }
            if !b.beside.is_empty() {
                o.insert(
                    "beside".into(),
                    json!(b.beside.iter().map(|r| r.a1()).collect::<Vec<_>>()),
                );
                o.insert(
                    "note".into(),
                    json!(format!(
                        "adding a {} here would cut through the areas in `beside`; the add op is refused",
                        record_word(b.axis)
                    )),
                );
            }
            o.insert("add_with".into(), example_op(wb, b));
            Value::Object(o)
        })
        .collect();
    let ambiguous: Vec<Value> = det
        .ambiguous
        .iter()
        .map(|a| {
            json!({
                "sheet": wb.sheets[a.sheet].name,
                "axis": axis_name(a.axis),
                "range": a.rect.a1_range(),
                "candidate": records_text(a.axis, a.first, a.last),
                "reasons": a.reasons,
            })
        })
        .collect();
    let mut out = json!({
        "target": target,
        "blocks": blocks,
        "ambiguous": ambiguous,
        "hint": "add a record with add_row / add_col {block: <data range or a cell in it>, values}; ambiguous areas are not blocks: edit them with insert_rows / insert_cols, set_range and set_formula",
    });
    if !det.skipped.is_empty() {
        out["skipped"] = det
            .skipped
            .iter()
            .map(|(s, why)| json!({"sheet": wb.sheets[*s].name, "why": why}))
            .collect();
    }
    out
}
