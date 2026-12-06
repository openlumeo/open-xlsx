//! Reference transforms for structural edits: row/column insert/delete and
//! sheet rename. Applied to formulas, sqrefs, attribute refs and positions.

use crate::addr::{quote_sheet, Rect, MAX_COL, MAX_ROW};
use crate::formula::{tokenize, Area, Coord, SheetRef, TokKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Row,
    Col,
}

#[derive(Debug, Clone)]
pub struct Shift {
    pub sheet: String,
    pub axis: Axis,
    /// First affected index (1-based): insert before `at`, or delete starting at `at`.
    pub at: u32,
    pub count: u32,
    pub delete: bool,
    /// Table columns removed by a column deletion (structured refs to them break).
    pub dead_cols: Vec<DeadCols>,
    /// insert_rows/insert_cols `grow_adjacent`: references to areas that end on
    /// the index right before the insertion grow to include the new indices
    /// (see [`Shift::adjacent`]). Off by default, as in Excel.
    pub grow: bool,
    /// With `grow`: formulas of the cells in this rect (on `sheet`, positions
    /// before the edit) never grow. `add_row` / `add_col` pass the block's own
    /// records, whose per-record formulas (a running `SUM(B$5:B6)`) must keep
    /// their meaning while ranges over the whole block grow.
    pub no_grow: Option<Rect>,
}

#[derive(Debug, Clone)]
pub struct DeadCols {
    pub table: String,
    pub sheet: String,
    /// All column names in order, and the ones being deleted.
    pub all: Vec<String>,
    pub dead: Vec<String>,
}

impl DeadCols {
    fn hits(&self, spec: &str) -> bool {
        let Some(s) = crate::formula::parse_struct_spec(spec) else {
            return false;
        };
        let idx = |n: &str| self.all.iter().position(|c| c.eq_ignore_ascii_case(n));
        match &s.cols {
            None => false,
            Some((a, b)) => match (idx(a), idx(b)) {
                (Some(i), Some(j)) => (i.min(j)..=i.max(j)).any(|k| {
                    self.dead
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(&self.all[k]))
                }),
                _ => false,
            },
        }
    }
}

impl Shift {
    fn max(&self) -> u32 {
        match self.axis {
            Axis::Row => MAX_ROW,
            Axis::Col => MAX_COL,
        }
    }
    /// Map one index. None = deleted (or pushed off the sheet).
    pub fn map_index(&self, i: u32) -> Option<u32> {
        if self.delete {
            if i < self.at {
                Some(i)
            } else if i < self.at + self.count {
                None
            } else {
                Some(i - self.count)
            }
        } else if i >= self.at {
            let n = i + self.count;
            if n > self.max() {
                None
            } else {
                Some(n)
            }
        } else {
            Some(i)
        }
    }
    /// Map an inclusive span. Inserting strictly inside expands it; deleting
    /// part of it shrinks it; None when fully deleted.
    pub fn map_span(&self, lo: u32, hi: u32) -> Option<(u32, u32)> {
        let max = self.max();
        if self.delete {
            let dend = self.at + self.count - 1;
            if hi < self.at {
                return Some((lo, hi));
            }
            if lo > dend {
                return Some((lo - self.count, hi - self.count));
            }
            // overlap
            let new_lo = if lo < self.at { lo } else { self.at };
            let new_hi_raw = if hi > dend {
                hi - self.count
            } else {
                self.at - 1
            };
            if lo >= self.at && hi <= dend {
                return None;
            }
            Some((new_lo, new_hi_raw.max(new_lo)))
        } else {
            // whole-sheet spans stay whole-sheet
            if lo == 1 && hi == max {
                return Some((lo, hi));
            }
            let nlo = if lo >= self.at { lo + self.count } else { lo };
            let nhi = if hi >= self.at { hi + self.count } else { hi };
            if nlo > max {
                return None;
            }
            Some((nlo, nhi.min(max)))
        }
    }
    /// An insertion lands right after this span, which covers at least two
    /// indices along the shifted axis: Excel leaves such a span unchanged, and
    /// `grow_adjacent` extends it. One-index spans (a single row of a
    /// horizontal range, a single cell) never count, so per-row formulas such
    /// as `=SUM(B6:D6)` keep their meaning.
    pub fn adjacent(&self, lo: u32, hi: u32) -> bool {
        !self.delete && lo < hi && hi.checked_add(1) == Some(self.at)
    }
    /// `map_span` for references that may grow: returns the new span and
    /// whether the span was adjacent to the insertion (grown when `grow`).
    pub fn map_span_ref(&self, lo: u32, hi: u32) -> (Option<(u32, u32)>, bool) {
        let adj = self.adjacent(lo, hi);
        if adj && self.grow {
            return (Some((lo, (hi + self.count).min(self.max()))), true);
        }
        (self.map_span(lo, hi), adj)
    }
    /// `map_rect` for ranges that may grow (validation and conditional-format
    /// sqrefs); see [`Shift::map_span_ref`].
    pub fn map_rect_ref(&self, r: &Rect) -> (Option<Rect>, bool) {
        match self.axis {
            Axis::Row => {
                let (s, adj) = self.map_span_ref(r.r1, r.r2);
                (s.map(|(a, b)| Rect::new(a, r.c1, b, r.c2)), adj)
            }
            Axis::Col => {
                let (s, adj) = self.map_span_ref(r.c1, r.c2);
                (s.map(|(a, b)| Rect::new(r.r1, a, r.r2, b)), adj)
            }
        }
    }
    pub fn map_rect(&self, r: &Rect) -> Option<Rect> {
        match self.axis {
            Axis::Row => {
                let (a, b) = self.map_span(r.r1, r.r2)?;
                Some(Rect::new(a, r.c1, b, r.c2))
            }
            Axis::Col => {
                let (a, b) = self.map_span(r.c1, r.c2)?;
                Some(Rect::new(r.r1, a, r.r2, b))
            }
        }
    }
    pub fn map_cell(&self, row: u32, col: u32) -> Option<(u32, u32)> {
        match self.axis {
            Axis::Row => Some((self.map_index(row)?, col)),
            Axis::Col => Some((row, self.map_index(col)?)),
        }
    }
    /// Like map_cell but a deleted cell moves to the first surviving index
    /// (used for view state such as the active cell and drawing anchors).
    pub fn map_cell_clamped(&self, row: u32, col: u32) -> (u32, u32) {
        if let Some(p) = self.map_cell(row, col) {
            return p;
        }
        let clamp = |i: u32| -> u32 {
            if self.delete {
                self.at.min(self.max()).max(1)
            } else {
                i.min(self.max())
            }
        };
        match self.axis {
            Axis::Row => (clamp(row), col),
            Axis::Col => (row, clamp(col)),
        }
    }
    /// True if a rect is partially (not fully) deleted, or an insert lands strictly inside it.
    pub fn splits(&self, r: &Rect) -> bool {
        let (lo, hi) = match self.axis {
            Axis::Row => (r.r1, r.r2),
            Axis::Col => (r.c1, r.c2),
        };
        if self.delete {
            let dend = self.at + self.count - 1;
            let overlaps = lo <= dend && hi >= self.at;
            let full = lo >= self.at && hi <= dend;
            overlaps && !full
        } else {
            self.at > lo && self.at <= hi
        }
    }
    pub fn rect_deleted(&self, r: &Rect) -> bool {
        self.map_rect(r).is_none()
    }
}

#[derive(Debug, Clone)]
pub enum Xform {
    Shift(Shift),
    Rename { old: String, new: String },
}

pub fn same_sheet(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

#[derive(Debug, Clone, Default)]
pub struct FormulaResult {
    pub text: String,
    pub changed: bool,
    /// The rewrite introduced a #REF! (a reference was deleted).
    pub broke: bool,
    /// An area reference ended right before an insertion (see
    /// [`Shift::adjacent`]): it grew when `grow` is set, else it was left as is.
    pub adjacent: bool,
}

impl Xform {
    pub fn shift(&self) -> Option<&Shift> {
        match self {
            Xform::Shift(s) => Some(s),
            _ => None,
        }
    }
    /// Does a reference with this sheet prefix (evaluated on `ctx`) target the shifted sheet?
    fn targets(&self, sheet: &Option<SheetRef>, ctx: Option<&str>) -> bool {
        let s = match self {
            Xform::Shift(s) => s,
            Xform::Rename { .. } => return false,
        };
        match sheet {
            None => ctx.is_some_and(|c| same_sheet(c, &s.sheet)),
            Some(sr) => sr.book.is_none() && sr.last.is_none() && same_sheet(&sr.first, &s.sheet),
        }
    }

    fn rename_prefix(&self, sr: &SheetRef) -> Option<String> {
        if let Xform::Rename { old, new } = self {
            if sr.book.is_some() {
                return None;
            }
            let f = same_sheet(&sr.first, old);
            let l = sr.last.as_deref().is_some_and(|l| same_sheet(l, old));
            if !f && !l {
                return None;
            }
            let first = if f { new.as_str() } else { sr.first.as_str() };
            let body = match &sr.last {
                Some(last) => {
                    let last = if l { new.as_str() } else { last.as_str() };
                    format!("{first}:{last}")
                }
                None => first.to_string(),
            };
            let needs = crate::addr::sheet_needs_quote(first)
                || sr.last.as_ref().is_some_and(|_| {
                    crate::addr::sheet_needs_quote(if l {
                        new
                    } else {
                        sr.last.as_deref().unwrap()
                    })
                });
            return Some(if sr.quoted || needs {
                format!("'{}'", body.replace('\'', "''"))
            } else {
                body
            });
        }
        None
    }

    /// Map one reference area. `adj` is set when an area ended right before
    /// an insertion; it grows only when `grow` (and the shift's `grow`) is on.
    fn map_area(&self, area: &Area, grow: bool, adj: &mut bool) -> Option<Area> {
        let s = self.shift()?;
        let span = |a: &Coord, b: &Coord, adj: &mut bool| -> Option<(Coord, Coord)> {
            let (x, y) = if grow {
                let (m, hit) = s.map_span_ref(a.idx, b.idx);
                *adj |= hit;
                m?
            } else {
                s.map_span(a.idx, b.idx)?
            };
            Some((Coord { idx: x, abs: a.abs }, Coord { idx: y, abs: b.abs }))
        };
        let one = |a: &Coord| -> Option<Coord> {
            Some(Coord {
                idx: s.map_index(a.idx)?,
                abs: a.abs,
            })
        };
        Some(match (area, s.axis) {
            (Area::Cell { row, col }, Axis::Row) => Area::Cell {
                row: one(row)?,
                col: *col,
            },
            (Area::Cell { row, col }, Axis::Col) => Area::Cell {
                row: *row,
                col: one(col)?,
            },
            (Area::Range { r1, c1, r2, c2 }, Axis::Row) => {
                let (a, b) = span(r1, r2, adj)?;
                Area::Range {
                    r1: a,
                    c1: *c1,
                    r2: b,
                    c2: *c2,
                }
            }
            (Area::Range { r1, c1, r2, c2 }, Axis::Col) => {
                let (a, b) = span(c1, c2, adj)?;
                Area::Range {
                    r1: *r1,
                    c1: a,
                    r2: *r2,
                    c2: b,
                }
            }
            (Area::Rows { r1, r2 }, Axis::Row) => {
                let (a, b) = span(r1, r2, adj)?;
                Area::Rows { r1: a, r2: b }
            }
            (Area::Cols { c1, c2 }, Axis::Col) => {
                let (a, b) = span(c1, c2, adj)?;
                Area::Cols { c1: a, c2: b }
            }
            (a, _) => a.clone(),
        })
    }

    /// Rewrite a formula evaluated on sheet `ctx` (None for workbook-scope
    /// formulas such as chart series). Area references adjacent to an
    /// insertion grow when the shift's `grow` is on.
    pub fn formula(&self, f: &str, ctx: Option<&str>) -> FormulaResult {
        self.formula_with(f, ctx, true)
    }

    /// [`Xform::formula`] for the formula of cell (row, col) on the shifted
    /// sheet: cells inside the shift's `no_grow` rect use the fixed rewrite.
    pub fn formula_of_cell(&self, f: &str, ctx: Option<&str>, row: u32, col: u32) -> FormulaResult {
        let fixed = self
            .shift()
            .and_then(|s| s.no_grow)
            .is_some_and(|r| r.contains(row, col));
        self.formula_with(f, ctx, !fixed)
    }

    /// Like [`Xform::formula`] but area references never grow and adjacency
    /// is not reported (hyperlink targets, built-in names such as print titles).
    pub fn formula_fixed(&self, f: &str, ctx: Option<&str>) -> FormulaResult {
        self.formula_with(f, ctx, false)
    }

    fn formula_with(&self, f: &str, ctx: Option<&str>, may_grow: bool) -> FormulaResult {
        let toks = tokenize(f);
        let mut broke = false;
        let mut adjacent = false;
        let text = crate::formula::rewrite(f, &toks, |t| match &t.kind {
            TokKind::Ref { sheet, area } => {
                if let Xform::Rename { .. } = self {
                    let sr = sheet.as_ref()?;
                    let p = self.rename_prefix(sr)?;
                    let rest = &f[t.start + sr.raw.len()..t.end];
                    return Some(format!("{p}{rest}"));
                }
                if !self.targets(sheet, ctx) {
                    return None;
                }
                let area = area.as_ref()?;
                let prefix = sheet
                    .as_ref()
                    .map(|s| format!("{}!", s.raw))
                    .unwrap_or_default();
                match self.map_area(area, may_grow, &mut adjacent) {
                    Some(na) => {
                        let nt = format!("{prefix}{}", na.text());
                        if nt != f[t.start..t.end] {
                            Some(nt)
                        } else {
                            None
                        }
                    }
                    None => {
                        broke = true;
                        Some(format!("{prefix}#REF!"))
                    }
                }
            }
            TokKind::Struct { table, spec } => {
                let s = self.shift()?;
                let hit = s.dead_cols.iter().any(|d| {
                    let applies = match table {
                        Some(t) => t.eq_ignore_ascii_case(&d.table),
                        None => ctx.is_some_and(|c| same_sheet(c, &d.sheet)),
                    };
                    applies && d.hits(spec)
                });
                if hit {
                    broke = true;
                    Some("#REF!".to_string())
                } else {
                    None
                }
            }
            TokKind::Name {
                sheet: Some(sr), ..
            } => {
                let p = self.rename_prefix(sr)?;
                let rest = &f[t.start + sr.raw.len()..t.end];
                Some(format!("{p}{rest}"))
            }
            _ => None,
        });
        FormulaResult {
            changed: text != f,
            text,
            broke,
            adjacent,
        }
    }

    /// Positions on the shifted sheet.
    pub fn applies_to_sheet(&self, sheet: &str) -> bool {
        match self {
            Xform::Shift(s) => same_sheet(&s.sheet, sheet),
            Xform::Rename { .. } => false,
        }
    }

    pub fn map_rect_on(&self, sheet: &str, r: &Rect) -> Option<Rect> {
        match self {
            Xform::Shift(s) if same_sheet(&s.sheet, sheet) => s.map_rect(r),
            _ => Some(*r),
        }
    }

    /// Rewrite a "Sheet!A1" style qualified address (e.g. stale-cell keys).
    pub fn map_qualified(&self, addr: &str) -> Option<String> {
        let (sheet, cell) = split_qualified(addr)?;
        let (r, c) = crate::addr::parse_cell(&cell)?;
        match self {
            Xform::Rename { old, new } => {
                if same_sheet(&sheet, old) {
                    Some(crate::addr::qcell(new, r, c))
                } else {
                    Some(addr.to_string())
                }
            }
            Xform::Shift(s) => {
                if same_sheet(&sheet, &s.sheet) {
                    let (nr, nc) = s.map_cell(r, c)?;
                    Some(crate::addr::qcell(&sheet, nr, nc))
                } else {
                    Some(addr.to_string())
                }
            }
        }
    }
}

/// "Sheet1!B4" / "'Q3 Model'!B4" -> (sheet, "B4")
pub fn split_qualified(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('\'') {
        let mut i = 0;
        let b = rest.as_bytes();
        while i < b.len() {
            if b[i] == b'\'' {
                if b.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                break;
            }
            i += 1;
        }
        let name = rest[..i].replace("''", "'");
        let after = rest.get(i + 1..)?;
        let cell = after.strip_prefix('!')?;
        return Some((name, cell.to_string()));
    }
    let (a, b) = s.rsplit_once('!')?;
    Some((a.to_string(), b.to_string()))
}

pub fn qualify(sheet: &str, a1: &str) -> String {
    format!("{}!{}", quote_sheet(sheet), a1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(axis: Axis, at: u32, count: u32, delete: bool) -> Xform {
        Xform::Shift(Shift {
            sheet: "S".into(),
            axis,
            at,
            count,
            delete,
            dead_cols: vec![],
            grow: false,
            no_grow: None,
        })
    }

    #[test]
    fn insert_rows() {
        let x = sh(Axis::Row, 3, 2, false);
        assert_eq!(
            x.formula("SUM(B2:B4)+B1+B3", Some("S")).text,
            "SUM(B2:B6)+B1+B5"
        );
        assert_eq!(x.formula("S!B3+'S'!$B$3", Some("T")).text, "S!B5+'S'!$B$5");
        assert_eq!(x.formula("B3", Some("T")).text, "B3");
        assert_eq!(
            x.formula("SUM(3:4)+SUM(C:C)", Some("S")).text,
            "SUM(5:6)+SUM(C:C)"
        );
        assert_eq!(x.formula("SUM(B3:B4)", Some("S")).text, "SUM(B5:B6)");
        assert_eq!(x.formula("\"B3\"&B3", Some("S")).text, "\"B3\"&B5");
    }

    #[test]
    fn delete_rows() {
        let x = sh(Axis::Row, 3, 1, true);
        let r = x.formula("SUM(D2:D4)+D5+D3", Some("S"));
        assert_eq!(r.text, "SUM(D2:D3)+D4+#REF!");
        assert!(r.broke);
        let r = x.formula("S!D3", None);
        assert_eq!(r.text, "S!#REF!");
        let r = x.formula("SUM(D3:D3)", Some("S"));
        assert_eq!(r.text, "SUM(#REF!)");
    }

    #[test]
    fn cols_and_rename() {
        let x = sh(Axis::Col, 3, 1, false);
        assert_eq!(
            x.formula("SUM(B2:E2)+C:C+F1", Some("S")).text,
            "SUM(B2:F2)+D:D+G1"
        );
        let r = Xform::Rename {
            old: "Ops Model".into(),
            new: "Operations".into(),
        };
        assert_eq!(
            r.formula("'Ops Model'!E2+'ops model'!A1", Some("X")).text,
            "'Operations'!E2+'Operations'!A1"
        );
        let r = Xform::Rename {
            old: "Model".into(),
            new: "Q3 Model".into(),
        };
        assert_eq!(
            r.formula("Model!A1+Modelx!A1", None).text,
            "'Q3 Model'!A1+Modelx!A1"
        );
        assert_eq!(
            split_qualified("'Q3 Model'!B4").unwrap(),
            ("Q3 Model".into(), "B4".into())
        );
    }
}
