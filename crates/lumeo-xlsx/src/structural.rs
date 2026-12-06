//! Structural edits (insert/delete rows and columns, rename sheet): rewrite
//! every reference in the workbook while copying all untouched XML verbatim.
//!
//! Covered: cell formulas on every sheet (shared formulas kept shared when
//! still valid, otherwise expanded), array formula ranges, defined names
//! (incl. print areas/titles), data validations (incl. x14 in extLst),
//! conditional formatting (incl. x14), sparklines and other extLst
//! `xm:f` / `xm:sqref`, merged cells, hyperlinks (ref + location), sheet
//! dimension, autoFilter, sortState, views, cols, page breaks, tables (ref,
//! autoFilter, columns, calculated/totals formulas), chart series `<c:f>`,
//! pivot cache sources, pivot table locations, calcChain, comments,
//! threaded comments, legacy comment shapes, drawing anchors and the sheet
//! list in docProps/app.xml.

use crate::addr::{fmt_sqref, parse_sqref, qcell, quote_sheet, Rect};
use crate::formula::translate;
use crate::model::{FType, Workbook};
use crate::refmap::{same_sheet, Axis, Shift, Xform};
use crate::xml::{esc_text, open_of_empty, remove_attr, set_attr, Doc, Splicer, K};
use lumeo_core::rels::relationships;
use lumeo_core::{Cause, ItemChange, Package, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Plan {
    pub parts: Vec<(String, String)>,
    pub changes: Vec<ItemChange>,
    pub broken: Vec<String>,
    pub warnings: Vec<String>,
    /// (sheet index, row, col, text): header cells for new table columns.
    pub header_writes: Vec<(usize, u32, u32, String)>,
    /// References that end right before an insertion (see `Shift::adjacent`),
    /// described for the receipt: grown when `grow_adjacent` is on, else left.
    pub adjacent: Vec<String>,
}

impl Plan {
    fn change(
        &mut self,
        op: usize,
        loc: String,
        what: &str,
        before: Value,
        after: Value,
        cause: Cause,
    ) {
        self.changes.push(ItemChange {
            location: loc,
            what: what.into(),
            before: if before.is_null() { None } else { Some(before) },
            after: if after.is_null() { None } else { Some(after) },
            cause,
            op: Some(op),
        });
    }
}

#[derive(Debug, Clone)]
enum SharedPlan {
    Keep { rect: Option<Rect> },
    Expand { texts: HashMap<(u32, u32), String> },
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Root,
    SheetData,
    Row,
    Cell,
    Merge,
    CondFmt,
    DataVals,
    DataVal,
    Hyper,
    Views,
    Cols,
    Breaks,
    SqrefList,
    Ext,
    Sort,
}

struct Ws<'a, 'p> {
    doc: &'a Doc<'a>,
    xf: &'a Xform,
    name: String,
    disp: String,
    target: bool,
    shared: HashMap<String, SharedPlan>,
    plan: &'p mut Plan,
    op: usize,
    row_counter: u32,
    col_counter: u32,
    cur_row: (u32, u32),
    cur_cell: ((u32, u32), (u32, u32)),
    sqref_emptied: bool,
    breaks_axis: Option<Axis>,
    dv_loc: String,
    dv_old_loc: String,
    anchor_delta: (i64, i64),
}

impl<'a, 'p> Ws<'a, 'p> {
    fn shift(&self) -> Option<&Shift> {
        if self.target {
            self.xf.shift()
        } else {
            None
        }
    }

    fn body(&mut self, i: usize, mode: Mode) -> (String, usize, usize) {
        let doc = self.doc;
        let e = &doc.evs[i];
        if e.kind != K::Start {
            return (String::new(), 0, 0);
        }
        let mut s = String::new();
        let mut j = i + 1;
        let mut cur = e.end;
        let (mut kept, mut dropped) = (0, 0);
        while j < e.close {
            let ev = &doc.evs[j];
            if ev.is_open() {
                let (a, b) = doc.span(j);
                s.push_str(&doc.src[cur..a]);
                match self.elem(j, mode) {
                    Some(t) => {
                        s.push_str(&t);
                        kept += 1;
                    }
                    None => dropped += 1,
                }
                cur = b;
                j = ev.close + 1;
            } else {
                j += 1;
            }
        }
        s.push_str(&doc.src[cur..doc.evs[e.close].start]);
        (s, kept, dropped)
    }

    fn wrap(&self, i: usize, tag: &str, body: String) -> String {
        let doc = self.doc;
        let e = &doc.evs[i];
        if e.kind == K::Empty {
            if body.is_empty() {
                tag.to_string()
            } else {
                format!("{}{}</{}>", open_of_empty(tag), body, doc.name(i))
            }
        } else {
            format!("{tag}{body}{}", doc.raw(e.close))
        }
    }

    fn raw_elem(&self, i: usize) -> String {
        let (a, b) = self.doc.span(i);
        self.doc.src[a..b].to_string()
    }

    /// Offset from the old anchor to the old position of the new anchor.
    fn compute_anchor(&self, old_sqref: &str) -> (i64, i64) {
        let Some(sh) = self.shift() else {
            return (0, 0);
        };
        let old = parse_sqref(old_sqref);
        let Some(first) = old.first() else {
            return (0, 0);
        };
        let Some(newr) = old.iter().find_map(|r| sh.map_rect(r)) else {
            return (0, 0);
        };
        let inv = |i: u32| -> u32 {
            if i < sh.at {
                i
            } else if sh.delete {
                i + sh.count
            } else if i >= sh.at + sh.count {
                i - sh.count
            } else {
                sh.at
            }
        };
        let (pr, pc) = match sh.axis {
            Axis::Row => (inv(newr.r1), newr.c1),
            Axis::Col => (newr.r1, inv(newr.c1)),
        };
        (pr as i64 - first.r1 as i64, pc as i64 - first.c1 as i64)
    }

    fn map_sqref(&self, s: &str) -> String {
        match self.shift() {
            None => s.to_string(),
            Some(sh) => {
                let v: Vec<Rect> = parse_sqref(s)
                    .iter()
                    .filter_map(|r| sh.map_rect(r))
                    .collect();
                fmt_sqref(&v)
            }
        }
    }

    /// `map_sqref` for validation / conditional-format ranges, which grow
    /// with `grow_adjacent`. Returns the new sqref and whether any of its
    /// areas ended right before the insertion.
    fn map_sqref_ref(&self, s: &str) -> (String, bool) {
        match self.shift() {
            None => (s.to_string(), false),
            Some(sh) => {
                let mut adj = false;
                let v: Vec<Rect> = parse_sqref(s)
                    .iter()
                    .filter_map(|r| {
                        let (m, hit) = sh.map_rect_ref(r);
                        adj |= hit;
                        m
                    })
                    .collect();
                (fmt_sqref(&v), adj)
            }
        }
    }

    /// Rewrite the text of a formula-bearing element.
    /// `loc` names the item after the edit (for the receipt); `old_loc` before
    /// it (for refusals, which describe the current document).
    fn formula_elem(&mut self, i: usize, loc: &str, old_loc: &str, what: &str) -> String {
        let doc = self.doc;
        if doc.evs[i].kind != K::Start {
            return self.raw_elem(i);
        }
        let text = doc.text(i);
        // CF / DV formulas are relative to the top-left of their range: when
        // that anchor moves differently from the refs, re-anchor first.
        let (dr, dc) = self.anchor_delta;
        let pre = if (dr, dc) != (0, 0) {
            translate(&text, dr, dc)
        } else {
            text.clone()
        };
        let mut r = if what == "formula" && self.target {
            let (row, col) = self.cur_cell.0;
            self.xf.formula_of_cell(&pre, Some(&self.name), row, col)
        } else {
            self.xf.formula(&pre, Some(&self.name))
        };
        r.changed = r.text != text;
        if r.broke {
            self.plan.broken.push(old_loc.to_string());
        }
        if r.adjacent {
            let kind = match what {
                "cf_ref" => "conditional-format formula",
                "validation_ref" => "validation formula",
                _ => "formula",
            };
            self.plan
                .adjacent
                .push(format!("{kind} {old_loc} (={text})"));
        }
        if !r.changed {
            return self.raw_elem(i);
        }
        let cause = if r.broke {
            Cause::SideEffect
        } else {
            Cause::Repaired
        };
        self.plan.change(
            self.op,
            loc.to_string(),
            what,
            json!(text),
            json!(r.text),
            cause,
        );
        format!(
            "{}{}{}",
            doc.raw(i),
            esc_text(&r.text),
            doc.raw(doc.evs[i].close)
        )
    }

    fn elem(&mut self, i: usize, mode: Mode) -> Option<String> {
        let doc = self.doc;
        let local = doc.local(i);
        let tag = doc.raw(i).to_string();
        match (mode, local) {
            (Mode::Root, "dimension") => {
                let Some(sh) = self.shift() else {
                    return Some(self.raw_elem(i));
                };
                let r = doc.attr(i, "ref").and_then(|v| Rect::parse(&v));
                match r {
                    Some(r) => {
                        let n = sh.map_rect(&r).unwrap_or(Rect::cell(1, 1));
                        Some(set_attr(&tag, "ref", &n.a1()))
                    }
                    None => Some(tag),
                }
            }
            (Mode::Root, "sheetViews") | (Mode::Views, "sheetView") if self.target => {
                let (b, _, _) = self.body(i, Mode::Views);
                Some(self.wrap(i, &tag, b))
            }
            (Mode::Views, "pane") => {
                let sh = self.shift()?.clone();
                let mut t = tag;
                if let Some((r, c)) = doc
                    .attr(i, "topLeftCell")
                    .and_then(|v| crate::addr::parse_cell(&v))
                {
                    let (nr, nc) = sh.map_cell_clamped(r, c);
                    t = set_attr(&t, "topLeftCell", &crate::addr::cell_name(nr, nc));
                }
                Some(self.wrap(i, &t, String::new()))
            }
            (Mode::Views, "selection") => {
                let sh = self.shift()?.clone();
                let mut t = tag;
                let mut active = None;
                if let Some((r, c)) = doc
                    .attr(i, "activeCell")
                    .and_then(|v| crate::addr::parse_cell(&v))
                {
                    let (nr, nc) = sh.map_cell_clamped(r, c);
                    active = Some(crate::addr::cell_name(nr, nc));
                    t = set_attr(&t, "activeCell", active.as_deref().unwrap());
                }
                if let Some(sq) = doc.attr(i, "sqref") {
                    let m = self.map_sqref(&sq);
                    let m = if m.is_empty() {
                        active.unwrap_or_else(|| "A1".into())
                    } else {
                        m
                    };
                    t = set_attr(&t, "sqref", &m);
                }
                Some(
                    t + &self.body(i, Mode::Views).0
                        + if doc.evs[i].kind == K::Start {
                            doc.raw(doc.evs[i].close)
                        } else {
                            ""
                        },
                )
            }
            (Mode::Root, "cols") => {
                match self.shift() {
                    Some(sh) if sh.axis == Axis::Col => {}
                    _ => return Some(self.raw_elem(i)),
                }
                let (b, kept, _) = self.body(i, Mode::Cols);
                if kept == 0 {
                    return None;
                }
                Some(self.wrap(i, &tag, b))
            }
            (Mode::Cols, "col") => {
                let sh = self.shift()?.clone();
                let lo: u32 = doc.attr(i, "min")?.parse().ok()?;
                let hi: u32 = doc.attr(i, "max")?.parse().ok()?;
                let (a, b) = sh.map_span(lo, hi)?;
                let mut t = set_attr(&tag, "min", &a.to_string());
                t = set_attr(&t, "max", &b.to_string());
                Some(self.wrap(i, &t, self.doc.inner_raw(i).to_string()))
            }
            (Mode::Root, "sheetData") => {
                let (b, _, _) = self.body(i, Mode::SheetData);
                Some(self.wrap(i, &tag, b))
            }
            (Mode::SheetData, "row") => {
                let r = doc
                    .attr(i, "r")
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(self.row_counter + 1);
                self.row_counter = r;
                self.col_counter = 0;
                let mut nr = r;
                let mut t = tag;
                if let Some(sh) = self.shift() {
                    if sh.axis == Axis::Row {
                        nr = sh.map_index(r)?;
                    } else {
                        t = remove_attr(&t, "spans");
                    }
                }
                if nr != r || doc.attr(i, "r").is_none() {
                    t = set_attr(&t, "r", &nr.to_string());
                }
                self.cur_row = (r, nr);
                let (b, _, _) = self.body(i, Mode::Row);
                Some(self.wrap(i, &t, b))
            }
            (Mode::Row, "c") => {
                let (r, c) = doc
                    .attr(i, "r")
                    .and_then(|v| crate::addr::parse_cell(&v))
                    .unwrap_or((self.cur_row.0, self.col_counter + 1));
                self.col_counter = c;
                let (nr, nc) = match self.shift() {
                    Some(sh) => sh.map_cell(r, c)?,
                    None => (r, c),
                };
                let mut t = tag;
                if (nr, nc) != (r, c) || doc.attr(i, "r").is_none() {
                    t = set_attr(&t, "r", &crate::addr::cell_name(nr, nc));
                }
                self.cur_cell = ((r, c), (nr, nc));
                let (b, _, _) = self.body(i, Mode::Cell);
                Some(self.wrap(i, &t, b))
            }
            (Mode::Cell, "f") => {
                let ((r, c), (nr, nc)) = self.cur_cell;
                let loc = qcell(&self.disp, nr, nc);
                let ft = doc.attr(i, "t").unwrap_or_default();
                if ft == "shared" {
                    let si = doc.attr(i, "si").unwrap_or_default();
                    match self.shared.get(&si).cloned() {
                        Some(SharedPlan::Expand { texts }) => {
                            let text = texts.get(&(r, c)).cloned().unwrap_or_else(|| doc.text(i));
                            let mut ft = if doc.evs[i].kind == K::Empty {
                                open_of_empty(&tag)
                            } else {
                                tag
                            };
                            for a in ["t", "ref", "si"] {
                                ft = remove_attr(&ft, a);
                            }
                            return Some(format!("{ft}{}</{}>", esc_text(&text), doc.name(i)));
                        }
                        Some(SharedPlan::Keep { rect }) => {
                            if doc.evs[i].kind == K::Empty || doc.text(i).is_empty() {
                                return Some(self.raw_elem(i));
                            }
                            let text = doc.text(i);
                            let res = if self.target {
                                self.xf.formula_of_cell(&text, Some(&self.name), r, c)
                            } else {
                                self.xf.formula(&text, Some(&self.name))
                            };
                            let mut t = tag;
                            if let Some(rc) = rect {
                                t = set_attr(&t, "ref", &rc.a1());
                            }
                            return Some(format!(
                                "{t}{}{}",
                                esc_text(&res.text),
                                doc.raw(doc.evs[i].close)
                            ));
                        }
                        None => return Some(self.raw_elem(i)),
                    }
                }
                let mut t = tag;
                if ft == "array" {
                    if let (Some(sh), Some(rr)) = (
                        self.shift(),
                        doc.attr(i, "ref").and_then(|v| Rect::parse(&v)),
                    ) {
                        if let Some(n) = sh.map_rect(&rr) {
                            t = set_attr(&t, "ref", &n.a1());
                        }
                    }
                }
                if doc.evs[i].kind != K::Start {
                    return Some(t);
                }
                let old_loc = qcell(&self.disp, r, c);
                let inner = self.formula_elem(i, &loc, &old_loc, "formula");
                // formula_elem returns the full element; swap in the new start tag
                let old_tag = doc.raw(i);
                Some(format!("{t}{}", &inner[old_tag.len()..]))
            }
            (Mode::Root, "mergeCells") if self.target => {
                let (b, kept, _) = self.body(i, Mode::Merge);
                if kept == 0 {
                    return None;
                }
                let t = set_attr(&tag, "count", &kept.to_string());
                let t = if doc.attr(i, "count").is_some() {
                    t
                } else {
                    tag
                };
                Some(self.wrap(i, &t, b))
            }
            (Mode::Merge, "mergeCell") => {
                let sh = self.shift()?.clone();
                let r = doc.attr(i, "ref").and_then(|v| Rect::parse(&v))?;
                let loc = format!("{}!{}", quote_sheet(&self.disp), r.a1());
                match sh.map_rect(&r) {
                    Some(n) if !n.is_cell() => {
                        if n != r {
                            self.plan.change(
                                self.op,
                                format!("{}!{}", quote_sheet(&self.disp), n.a1()),
                                "merged_range",
                                json!(r.a1()),
                                json!(n.a1()),
                                Cause::Shifted,
                            );
                        }
                        Some(set_attr(&tag, "ref", &n.a1()))
                    }
                    _ => {
                        // fully deleted, or reduced to one cell: the merge is removed
                        self.plan.change(
                            self.op,
                            loc,
                            "merged_range",
                            json!(r.a1()),
                            Value::Null,
                            Cause::SideEffect,
                        );
                        None
                    }
                }
            }
            (Mode::Root, "conditionalFormatting") => {
                let mut t = tag;
                let sq = doc.attr(i, "sqref").unwrap_or_default();
                let mut loc = format!("{}!{}", quote_sheet(&self.disp), sq);
                self.dv_old_loc = loc.clone();
                if self.shift().is_some() {
                    let (m, adj) = self.map_sqref_ref(&sq);
                    if adj {
                        self.plan.adjacent.push(format!("conditional format {loc}"));
                    }
                    if m.is_empty() {
                        self.plan.change(
                            self.op,
                            loc,
                            "cf_ref",
                            json!(sq),
                            Value::Null,
                            Cause::SideEffect,
                        );
                        return None;
                    }
                    if m != sq {
                        loc = format!("{}!{}", quote_sheet(&self.disp), m);
                        self.plan.change(
                            self.op,
                            loc.clone(),
                            "cf_ref",
                            json!(sq),
                            json!(m),
                            Cause::Repaired,
                        );
                        t = set_attr(&t, "sqref", &m);
                    }
                }
                self.dv_loc = loc;
                self.anchor_delta = self.compute_anchor(&sq);
                let (b, _, _) = self.body(i, Mode::CondFmt);
                self.anchor_delta = (0, 0);
                Some(self.wrap(i, &t, b))
            }
            (Mode::CondFmt, "cfRule") => {
                let (b, _, _) = self.body(i, Mode::CondFmt);
                Some(self.wrap(i, &tag, b))
            }
            (Mode::CondFmt, "formula") => {
                let loc = format!("{} (conditional format)", self.dv_loc);
                let old = format!("{} (conditional format)", self.dv_old_loc);
                Some(self.formula_elem(i, &loc, &old, "cf_ref"))
            }
            (Mode::Root, "dataValidations") => {
                let (b, kept, _) = self.body(i, Mode::DataVals);
                if kept == 0 {
                    return None;
                }
                let t = if doc.attr(i, "count").is_some() {
                    set_attr(&tag, "count", &kept.to_string())
                } else {
                    tag
                };
                Some(self.wrap(i, &t, b))
            }
            (Mode::DataVals, "dataValidation") => {
                let mut t = tag;
                let sq = doc.attr(i, "sqref").unwrap_or_default();
                let mut loc = format!("{}!{}", quote_sheet(&self.disp), sq);
                self.dv_old_loc = loc.clone();
                if self.shift().is_some() {
                    let (m, adj) = self.map_sqref_ref(&sq);
                    if adj {
                        self.plan.adjacent.push(format!("data validation {loc}"));
                    }
                    if m.is_empty() {
                        self.plan.change(
                            self.op,
                            loc,
                            "validation_ref",
                            json!(sq),
                            Value::Null,
                            Cause::SideEffect,
                        );
                        return None;
                    }
                    if m != sq {
                        loc = format!("{}!{}", quote_sheet(&self.disp), m);
                        self.plan.change(
                            self.op,
                            loc.clone(),
                            "validation_ref",
                            json!(sq),
                            json!(m),
                            Cause::Repaired,
                        );
                        t = set_attr(&t, "sqref", &m);
                    }
                }
                self.dv_loc = loc;
                self.anchor_delta = self.compute_anchor(&sq);
                let (b, _, _) = self.body(i, Mode::DataVal);
                self.anchor_delta = (0, 0);
                Some(self.wrap(i, &t, b))
            }
            (Mode::DataVal, "formula1") | (Mode::DataVal, "formula2") => {
                let loc = format!("{} (data validation)", self.dv_loc);
                let old = format!("{} (data validation)", self.dv_old_loc);
                Some(self.formula_elem(i, &loc, &old, "validation_ref"))
            }
            (Mode::Root, "hyperlinks") => {
                let (b, kept, _) = self.body(i, Mode::Hyper);
                if kept == 0 {
                    return None;
                }
                Some(self.wrap(i, &tag, b))
            }
            (Mode::Hyper, "hyperlink") => {
                let mut t = tag;
                let rf = doc.attr(i, "ref").unwrap_or_default();
                let mut loc = format!("{}!{}", quote_sheet(&self.disp), rf);
                if let Some(sh) = self.shift() {
                    if let Some(r) = Rect::parse(&rf) {
                        match sh.map_rect(&r) {
                            Some(n) => {
                                if n != r {
                                    t = set_attr(&t, "ref", &n.a1());
                                    loc = format!("{}!{}", quote_sheet(&self.disp), n.a1());
                                }
                            }
                            None => {
                                self.plan.change(
                                    self.op,
                                    loc,
                                    "hyperlink",
                                    json!(rf),
                                    Value::Null,
                                    Cause::SideEffect,
                                );
                                return None;
                            }
                        }
                    }
                }
                if let Some(l) = doc.attr(i, "location") {
                    let r = self.xf.formula_fixed(&l, Some(&self.name));
                    if r.broke {
                        self.plan
                            .broken
                            .push(format!("{}!{rf} (hyperlink)", quote_sheet(&self.disp)));
                    }
                    if r.changed {
                        self.plan.change(
                            self.op,
                            loc,
                            "hyperlink",
                            json!(l),
                            json!(r.text),
                            Cause::Repaired,
                        );
                        t = set_attr(&t, "location", &r.text);
                    }
                }
                Some(self.wrap(i, &t, self.doc.inner_raw(i).to_string()))
            }
            (Mode::Root, "autoFilter") => {
                let Some(sh) = self.shift() else {
                    return Some(self.raw_elem(i));
                };
                let r = doc.attr(i, "ref").and_then(|v| Rect::parse(&v));
                match r {
                    Some(r) => {
                        let n = sh.map_rect(&r)?;
                        let t = set_attr(&tag, "ref", &n.a1());
                        let (b, _, _) = self.body(i, Mode::Sort);
                        Some(self.wrap(i, &t, b))
                    }
                    None => Some(self.raw_elem(i)),
                }
            }
            (Mode::Root, "sortState")
            | (Mode::Sort, "sortState")
            | (Mode::Sort, "sortCondition") => {
                let Some(sh) = self.shift() else {
                    return Some(self.raw_elem(i));
                };
                let mut t = tag;
                if let Some(r) = doc.attr(i, "ref").and_then(|v| Rect::parse(&v)) {
                    let n = sh.map_rect(&r)?;
                    t = set_attr(&t, "ref", &n.a1());
                }
                let (b, _, _) = self.body(i, Mode::Sort);
                Some(self.wrap(i, &t, b))
            }
            (Mode::Root, "protectedRanges")
            | (Mode::Root, "ignoredErrors")
            | (Mode::Root, "cellWatches")
                if self.target =>
            {
                let (b, kept, _) = self.body(i, Mode::SqrefList);
                if kept == 0 {
                    return None;
                }
                Some(self.wrap(i, &tag, b))
            }
            (Mode::SqrefList, _) => {
                let Some(sh) = self.shift().cloned() else {
                    return Some(self.raw_elem(i));
                };
                let mut t = tag;
                if let Some(sq) = doc.attr(i, "sqref") {
                    let m = self.map_sqref(&sq);
                    if m.is_empty() {
                        return None;
                    }
                    t = set_attr(&t, "sqref", &m);
                }
                if let Some((r, c)) = doc.attr(i, "r").and_then(|v| crate::addr::parse_cell(&v)) {
                    let (nr, nc) = sh.map_cell(r, c)?;
                    t = set_attr(&t, "r", &crate::addr::cell_name(nr, nc));
                }
                Some(self.wrap(i, &t, self.doc.inner_raw(i).to_string()))
            }
            (Mode::Root, "rowBreaks") | (Mode::Root, "colBreaks") => {
                let axis = if local == "rowBreaks" {
                    Axis::Row
                } else {
                    Axis::Col
                };
                match self.shift() {
                    Some(sh) if sh.axis == axis => {}
                    _ => return Some(self.raw_elem(i)),
                }
                self.breaks_axis = Some(axis);
                let (b, kept, _) = self.body(i, Mode::Breaks);
                if kept == 0 {
                    return None;
                }
                let mut t = tag;
                for a in ["count", "manualBreakCount"] {
                    if doc.attr(i, a).is_some() {
                        t = set_attr(&t, a, &kept.to_string());
                    }
                }
                Some(self.wrap(i, &t, b))
            }
            (Mode::Breaks, "brk") => {
                let sh = self.shift()?.clone();
                let id: u32 = doc.attr(i, "id")?.parse().ok()?;
                let n = sh.map_index(id)?;
                Some(self.wrap(
                    i,
                    &set_attr(&tag, "id", &n.to_string()),
                    self.doc.inner_raw(i).to_string(),
                ))
            }
            (Mode::Root, "extLst") => {
                let (b, _, _) = self.body(i, Mode::Ext);
                Some(self.wrap(i, &tag, b))
            }
            (Mode::Ext, "sqref") => {
                let text = doc.text(i);
                if self.shift().is_none() {
                    return Some(self.raw_elem(i));
                }
                let (m, adj) = self.map_sqref_ref(&text);
                if adj {
                    self.plan
                        .adjacent
                        .push(format!("x14 range {}!{text}", quote_sheet(&self.disp)));
                }
                if m.is_empty() {
                    self.sqref_emptied = true;
                    return Some(self.raw_elem(i));
                }
                if m != text {
                    self.plan.change(
                        self.op,
                        format!("{}!{}", quote_sheet(&self.disp), m),
                        "validation_ref",
                        json!(text),
                        json!(m),
                        Cause::Repaired,
                    );
                }
                self.dv_loc = format!("{}!{}", quote_sheet(&self.disp), m);
                Some(format!(
                    "{}{}{}",
                    tag,
                    esc_text(&m),
                    doc.raw(doc.evs[i].close)
                ))
            }
            (Mode::Ext, "f") => {
                let loc = format!("{} (extLst)", quote_sheet(&self.disp));
                Some(self.formula_elem(i, &loc, &loc.clone(), "validation_ref"))
            }
            (Mode::Ext, _) => {
                if doc.evs[i].kind != K::Start {
                    return Some(tag);
                }
                let saved = self.sqref_emptied;
                self.sqref_emptied = false;
                let (nb, nc) = (self.plan.broken.len(), self.plan.changes.len());
                let saved_anchor = self.anchor_delta;
                if matches!(local, "conditionalFormatting" | "dataValidation") {
                    if let Some(sq) = doc.child(i, "sqref") {
                        self.anchor_delta = self.compute_anchor(&doc.text(sq));
                    }
                }
                let (b, kept, dropped) = self.body(i, Mode::Ext);
                self.anchor_delta = saved_anchor;
                let emptied = self.sqref_emptied;
                self.sqref_emptied = saved;
                if emptied {
                    // the whole element goes away: references inside it do not break
                    self.plan.broken.truncate(nb);
                    self.plan.changes.truncate(nc);
                    self.plan.change(
                        self.op,
                        format!("{} (extLst {})", quote_sheet(&self.disp), local),
                        "validation_ref",
                        Value::Null,
                        Value::Null,
                        Cause::SideEffect,
                    );
                    return None;
                }
                let mut t = tag;
                if dropped > 0 && doc.attr(i, "count").is_some() {
                    t = set_attr(&t, "count", &kept.to_string());
                }
                if dropped > 0 && kept == 0 && local != "ext" {
                    return None;
                }
                Some(self.wrap(i, &t, b))
            }
            _ => Some(self.raw_elem(i)),
        }
    }
}

fn plan_shared(
    wb: &Workbook,
    si: usize,
    xf: &Xform,
    plan: &mut Plan,
    op: usize,
    disp: &str,
) -> HashMap<String, SharedPlan> {
    let s = &wb.sheets[si];
    let target = xf.applies_to_sheet(&s.name);
    let sh = if target { xf.shift() } else { None };
    struct G {
        master: Option<(u32, u32)>,
        mtext: String,
        rect: Option<Rect>,
        members: Vec<(u32, u32, String)>,
    }
    let mut groups: HashMap<String, G> = HashMap::new();
    for (&(r, c), cell) in &s.data.cells {
        if let FType::Shared { si, master, rect } = &cell.ftype {
            let g = groups.entry(si.clone()).or_insert(G {
                master: None,
                mtext: String::new(),
                rect: None,
                members: vec![],
            });
            if *master {
                g.master = Some((r, c));
                g.mtext = cell.formula.clone().unwrap_or_default();
                g.rect = *rect;
            }
            g.members
                .push((r, c, cell.formula.clone().unwrap_or_default()));
        }
    }
    let mut out = HashMap::new();
    for (si_id, g) in groups {
        let mut texts = HashMap::new();
        let mut keep = g.master.is_some();
        let new_pos = |r: u32, c: u32| -> Option<(u32, u32)> {
            match sh {
                Some(sh) => sh.map_cell(r, c),
                None => Some((r, c)),
            }
        };
        let master_new = g.master.and_then(|(r, c)| new_pos(r, c));
        if master_new.is_none() {
            keep = false;
        }
        let of_cell = |text: &str, r: u32, c: u32| {
            if target {
                xf.formula_of_cell(text, Some(&s.name), r, c)
            } else {
                xf.formula(text, Some(&s.name))
            }
        };
        let new_master_text = match g.master {
            Some((mr, mc)) => of_cell(&g.mtext, mr, mc).text,
            None => xf.formula(&g.mtext, Some(&s.name)).text,
        };
        for (r, c, text) in &g.members {
            let res = of_cell(text, *r, *c);
            let Some((nr, nc)) = new_pos(*r, *c) else {
                continue;
            };
            if res.broke {
                plan.broken.push(qcell(disp, *r, *c));
            }
            if res.adjacent {
                plan.adjacent
                    .push(format!("formula {} (={text})", qcell(disp, *r, *c)));
            }
            if res.changed {
                plan.change(
                    op,
                    qcell(disp, nr, nc),
                    "formula",
                    json!(text),
                    json!(res.text),
                    if res.broke {
                        Cause::SideEffect
                    } else {
                        Cause::Repaired
                    },
                );
            }
            if let Some((mr, mc)) = master_new {
                if keep
                    && translate(
                        &new_master_text,
                        nr as i64 - mr as i64,
                        nc as i64 - mc as i64,
                    ) != res.text
                {
                    keep = false;
                }
            }
            texts.insert((*r, *c), res.text);
        }
        let rect = match (sh, g.rect) {
            (Some(sh), Some(rc)) => {
                let m = sh.map_rect(&rc);
                if m.is_none() {
                    keep = false;
                }
                m
            }
            (_, r) => r,
        };
        if keep {
            out.insert(si_id, SharedPlan::Keep { rect });
        } else {
            out.insert(si_id, SharedPlan::Expand { texts });
        }
    }
    out
}

/// Display name of a sheet after the transform.
fn disp_name(xf: &Xform, name: &str) -> String {
    match xf {
        Xform::Rename { old, new } if same_sheet(old, name) => new.clone(),
        _ => name.to_string(),
    }
}

pub fn plan(pkg: &Package, wb: &Workbook, xf: &Xform, op: usize) -> Result<Plan> {
    let mut plan = Plan::default();
    // 1. worksheets
    for (si, s) in wb.sheets.iter().enumerate() {
        if !s.is_worksheet {
            continue;
        }
        let xml = pkg.part_str(&s.part)?;
        let doc = Doc::parse(&xml, &s.part)?;
        let disp = disp_name(xf, &s.name);
        let shared = plan_shared(wb, si, xf, &mut plan, op, &disp);
        let root = match doc.root() {
            Some(r) => r,
            None => continue,
        };
        let mut ws = Ws {
            doc: &doc,
            xf,
            name: s.name.clone(),
            disp,
            target: xf.applies_to_sheet(&s.name),
            shared,
            plan: &mut plan,
            op,
            row_counter: 0,
            col_counter: 0,
            cur_row: (0, 0),
            cur_cell: ((0, 0), (0, 0)),
            sqref_emptied: false,
            breaks_axis: None,
            dv_loc: String::new(),
            dv_old_loc: String::new(),
            anchor_delta: (0, 0),
        };
        let (body, _, _) = ws.body(root, Mode::Root);
        let new_root = ws.wrap(root, doc.raw(root), body);
        let (a, b) = doc.span(root);
        let new = format!("{}{}{}", &xml[..a], new_root, &xml[b..]);
        if new != xml {
            plan.parts.push((s.part.clone(), new));
        }
    }
    // 2. workbook.xml
    workbook_part(pkg, wb, xf, op, &mut plan)?;
    // 3. tables
    for t in &wb.tables {
        table_part(pkg, wb, t, xf, op, &mut plan)?;
    }
    // 4. charts
    for ch in &wb.charts {
        chart_part(pkg, &ch.part, xf, op, &mut plan)?;
    }
    // 5. pivot caches and pivot table locations
    for p in &wb.pivots {
        let xml = pkg.part_str(&p.part)?;
        let doc = Doc::parse(&xml, &p.part)?;
        let mut sp = Splicer::new(&xml);
        if let Some(w) = doc.find_first("worksheetSource") {
            let mut t = doc.raw(w).to_string();
            if let Some(sheet) = doc.attr(w, "sheet") {
                match xf {
                    Xform::Rename { old, new } if same_sheet(old, &sheet) => {
                        t = set_attr(&t, "sheet", new);
                    }
                    Xform::Shift(sh) if same_sheet(&sh.sheet, &sheet) => {
                        if let Some(r) = doc.attr(w, "ref").and_then(|v| Rect::parse(&v)) {
                            match sh.map_rect(&r) {
                                Some(n) => t = set_attr(&t, "ref", &n.a1()),
                                None => plan.broken.push(format!("pivot cache {}", p.part)),
                            }
                        }
                    }
                    _ => {}
                }
            }
            if t != doc.raw(w) {
                plan.change(
                    op,
                    format!("pivot:{}", p.part),
                    "range_ref",
                    json!(doc.raw(w)),
                    json!(t),
                    Cause::Repaired,
                );
                sp.replace(doc.evs[w].start, doc.evs[w].end, &t);
            }
        }
        if sp.changed {
            plan.parts.push((p.part.clone(), sp.finish()));
        }
    }
    if let Xform::Shift(sh) = xf {
        if let Some(ti) = wb.sheet_index(&sh.sheet) {
            target_sheet_parts(pkg, wb, ti, sh, op, &mut plan)?;
        }
    }
    // 6. calcChain
    if let Some(cc) = &wb.calc_chain {
        if let Xform::Shift(sh) = xf {
            if let Some(ti) = wb.sheet_index(&sh.sheet) {
                let id = wb.sheets[ti].sheet_id;
                if let Some(new) = rewrite_calc_chain(pkg, cc, |sid, r, c| {
                    if sid == id {
                        sh.map_cell(r, c)
                    } else {
                        Some((r, c))
                    }
                })? {
                    plan.parts.push((cc.clone(), new));
                }
            }
        }
    }
    // 7. app.xml titles on rename
    if let Xform::Rename { old, new } = xf {
        app_titles(pkg, old, new, &mut plan)?;
    }
    Ok(plan)
}

fn workbook_part(
    pkg: &Package,
    wb: &Workbook,
    xf: &Xform,
    op: usize,
    plan: &mut Plan,
) -> Result<()> {
    let xml = pkg.part_str(&wb.part)?;
    let doc = Doc::parse(&xml, &wb.part)?;
    let mut sp = Splicer::new(&xml);
    if let Xform::Rename { old, new } = xf {
        for i in doc.find_all("sheet") {
            if doc.attr(i, "name").is_some_and(|n| same_sheet(&n, old)) {
                sp.replace(
                    doc.evs[i].start,
                    doc.evs[i].end,
                    &set_attr(doc.raw(i), "name", new),
                );
            }
        }
    }
    for i in doc.find_all("definedName") {
        if doc.evs[i].kind != K::Start {
            continue;
        }
        let name = doc.attr(i, "name").unwrap_or_default();
        let ctx = doc
            .attr(i, "localSheetId")
            .and_then(|v| v.parse::<usize>().ok())
            .and_then(|k| wb.sheets.get(k))
            .map(|s| s.name.clone());
        let text = doc.text(i);
        // built-in names (print area / titles, filter database) keep Excel's
        // semantics even with grow_adjacent: growing print titles is never wanted
        let r = if name.starts_with("_xlnm.") {
            xf.formula_fixed(&text, ctx.as_deref())
        } else {
            xf.formula(&text, ctx.as_deref())
        };
        let loc = format!("name:{name}");
        if r.broke {
            plan.broken.push(loc.clone());
        }
        if r.adjacent {
            plan.adjacent.push(format!("name {name} ({text})"));
        }
        if r.changed {
            plan.change(
                op,
                loc,
                "defined_name",
                json!(text),
                json!(r.text),
                if r.broke {
                    Cause::SideEffect
                } else {
                    Cause::Repaired
                },
            );
            let (a, b) = doc.inner_range(i);
            sp.replace(a, b, &esc_text(&r.text));
        }
    }
    if sp.changed {
        plan.parts.push((wb.part.clone(), sp.finish()));
    }
    Ok(())
}

fn table_part(
    pkg: &Package,
    wb: &Workbook,
    t: &crate::model::TableInfo,
    xf: &Xform,
    op: usize,
    plan: &mut Plan,
) -> Result<()> {
    let xml = pkg.part_str(&t.part)?;
    let doc = Doc::parse(&xml, &t.part)?;
    let sheet_name = wb.sheets[t.sheet].name.clone();
    let sh = match xf {
        Xform::Shift(s) if same_sheet(&s.sheet, &sheet_name) => Some(s),
        _ => None,
    };
    let mut sp = Splicer::new(&xml);
    let loc = format!("table:{}", t.name);
    let root = doc.root().unwrap_or(0);
    let new_rect = sh.and_then(|s| s.map_rect(&t.rect)).unwrap_or(t.rect);
    if new_rect != t.rect {
        plan.change(
            op,
            loc.clone(),
            "table_ref",
            json!(t.rect.a1()),
            json!(new_rect.a1()),
            Cause::Repaired,
        );
    }
    for i in 0..doc.evs.len() {
        if !doc.evs[i].is_open() {
            continue;
        }
        let local = doc.local(i);
        match local {
            "table" | "autoFilter" | "sortState" | "sortCondition" if sh.is_some() => {
                if let Some(r) = doc.attr(i, "ref").and_then(|v| Rect::parse(&v)) {
                    if let Some(n) = sh.unwrap().map_rect(&r) {
                        if n != r {
                            sp.replace(
                                doc.evs[i].start,
                                doc.evs[i].end,
                                &set_attr(doc.raw(i), "ref", &n.a1()),
                            );
                        }
                    }
                }
            }
            "tableColumns" => {
                let s = match sh {
                    Some(s) if s.axis == Axis::Col => s,
                    _ => continue,
                };
                let kids: Vec<usize> = doc
                    .children(i)
                    .into_iter()
                    .filter(|&c| doc.local(c) == "tableColumn")
                    .collect();
                let mut max_id: u32 = kids
                    .iter()
                    .filter_map(|&c| doc.attr(c, "id").and_then(|v| v.parse().ok()))
                    .max()
                    .unwrap_or(0);
                let mut names: Vec<String> = t.columns.iter().map(|c| c.name.clone()).collect();
                let (tag_s, tag_e) = (doc.evs[i].start, doc.evs[i].end);
                let mut body = String::new();
                let mut cur = tag_e;
                let mut kept = 0usize;
                let insert_k = if !s.delete && s.at > t.rect.c1 && s.at <= t.rect.c2 {
                    Some((s.at - t.rect.c1) as usize)
                } else {
                    None
                };
                let prefix = doc.prefix(i).to_string();
                for (k, &c) in kids.iter().enumerate() {
                    let (a, b) = doc.span(c);
                    body.push_str(&xml[cur..a]);
                    if insert_k == Some(k) {
                        for n in 0..s.count {
                            max_id += 1;
                            let mut idx = 1;
                            let nm = loop {
                                let cand = format!("Column{idx}");
                                if !names.iter().any(|x| x.eq_ignore_ascii_case(&cand)) {
                                    break cand;
                                }
                                idx += 1;
                            };
                            names.push(nm.clone());
                            body.push_str(&format!(
                                "<{prefix}tableColumn id=\"{max_id}\" name=\"{}\"/>",
                                crate::xml::esc_attr(&nm)
                            ));
                            kept += 1;
                            if t.header_rows > 0 {
                                plan.header_writes
                                    .push((t.sheet, t.rect.r1, s.at + n, nm.clone()));
                            }
                            plan.change(
                                op,
                                loc.clone(),
                                "table_column",
                                Value::Null,
                                json!(nm),
                                Cause::SideEffect,
                            );
                        }
                    }
                    let col = t.rect.c1 + k as u32;
                    if s.delete && s.map_index(col).is_none() {
                        plan.change(
                            op,
                            loc.clone(),
                            "table_column",
                            json!(doc.attr(c, "name")),
                            Value::Null,
                            Cause::SideEffect,
                        );
                    } else {
                        body.push_str(&table_col_text(&doc, c, xf, &sheet_name, op, plan, &loc));
                        kept += 1;
                    }
                    cur = b;
                }
                let close = doc.evs[doc.evs[i].close].start;
                body.push_str(&xml[cur..close]);
                let tag = if doc.attr(i, "count").is_some() {
                    set_attr(doc.raw(i), "count", &kept.to_string())
                } else {
                    doc.raw(i).to_string()
                };
                sp.replace(tag_s, close, &format!("{tag}{body}"));
            }
            "calculatedColumnFormula" | "totalsRowFormula" => {
                // handled inside tableColumns when columns change; otherwise here
                if matches!(sh, Some(s) if s.axis == Axis::Col) {
                    continue;
                }
                if sp.cursor() > doc.evs[i].start {
                    continue;
                }
                let text = doc.text(i);
                let r = xf.formula(&text, Some(&sheet_name));
                if r.broke {
                    plan.broken.push(format!("{loc} ({local})"));
                }
                if r.changed {
                    plan.change(
                        op,
                        loc.clone(),
                        "formula",
                        json!(text),
                        json!(r.text),
                        Cause::Repaired,
                    );
                    let (a, b) = doc.inner_range(i);
                    sp.replace(a, b, &esc_text(&r.text));
                }
            }
            _ => {}
        }
    }
    let _ = root;
    if sp.changed {
        plan.parts.push((t.part.clone(), sp.finish()));
    }
    Ok(())
}

fn table_col_text(
    doc: &Doc,
    c: usize,
    xf: &Xform,
    sheet: &str,
    op: usize,
    plan: &mut Plan,
    loc: &str,
) -> String {
    let (a, b) = doc.span(c);
    let mut sp = Splicer::new(&doc.src[..b]);
    let base = a;
    let e = &doc.evs[c];
    for j in c..=e.close {
        if !doc.evs[j].is_open() {
            continue;
        }
        let l = doc.local(j);
        if l == "calculatedColumnFormula" || l == "totalsRowFormula" {
            let text = doc.text(j);
            let r = xf.formula(&text, Some(sheet));
            if r.broke {
                plan.broken.push(format!("{loc} ({l})"));
            }
            if r.changed {
                plan.change(
                    op,
                    loc.to_string(),
                    "formula",
                    json!(text),
                    json!(r.text),
                    Cause::Repaired,
                );
                let (x, y) = doc.inner_range(j);
                sp.replace(x, y, &esc_text(&r.text));
            }
        }
    }
    let s = sp.finish();
    s[base..].to_string()
}

fn chart_part(pkg: &Package, part: &str, xf: &Xform, op: usize, plan: &mut Plan) -> Result<()> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let mut sp = Splicer::new(&xml);
    let sers = doc.find_all("ser");
    for i in doc.find_all("f") {
        if doc.evs[i].kind != K::Start {
            continue;
        }
        let pos = doc.evs[i].start;
        let mut loc = format!("chart:{part}");
        if let Some((n, &s)) = sers.iter().enumerate().find(|(_, &s)| {
            let (a, b) = doc.span(s);
            pos > a && pos < b
        }) {
            let role = doc
                .children(s)
                .into_iter()
                .find(|&ch| {
                    let (a, b) = doc.span(ch);
                    pos >= a && pos < b
                })
                .map(|ch| doc.local(ch).to_string())
                .unwrap_or_default();
            loc = format!("chart:{part}/series:{n}/{role}");
        }
        let text = doc.text(i);
        let r = xf.formula(&text, None);
        if r.broke {
            plan.broken.push(loc.clone());
        }
        if r.adjacent {
            plan.adjacent.push(format!("{loc} ({text})"));
        }
        if r.changed {
            plan.change(
                op,
                loc,
                "chart_ref",
                json!(text),
                json!(r.text),
                if r.broke {
                    Cause::SideEffect
                } else {
                    Cause::Repaired
                },
            );
            let (a, b) = doc.inner_range(i);
            sp.replace(a, b, &esc_text(&r.text));
        }
    }
    if sp.changed {
        plan.parts.push((part.to_string(), sp.finish()));
    }
    Ok(())
}

/// Rewrite calcChain cell entries. Returns None when nothing changed.
pub fn rewrite_calc_chain(
    pkg: &Package,
    part: &str,
    map: impl Fn(u32, u32, u32) -> Option<(u32, u32)>,
) -> Result<Option<String>> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let mut sp = Splicer::new(&xml);
    let mut eff_i: u32 = 0;
    let mut last_emitted: Option<u32> = None;
    for c in doc.find_all("c") {
        let explicit = doc.attr(c, "i").and_then(|v| v.parse::<u32>().ok());
        if let Some(i) = explicit {
            eff_i = i;
        }
        let Some((r, col)) = doc.attr(c, "r").and_then(|v| crate::addr::parse_cell(&v)) else {
            continue;
        };
        let (a, b) = doc.span(c);
        match map(eff_i, r, col) {
            None => sp.replace(a, b, ""),
            Some((nr, nc)) => {
                let mut t = doc.raw(c).to_string();
                if (nr, nc) != (r, col) {
                    t = set_attr(&t, "r", &crate::addr::cell_name(nr, nc));
                }
                if explicit.is_none() && last_emitted != Some(eff_i) {
                    t = set_attr(&t, "i", &eff_i.to_string());
                }
                if t != doc.raw(c) {
                    sp.replace(doc.evs[c].start, doc.evs[c].end, &t);
                }
                last_emitted = Some(eff_i);
            }
        }
    }
    Ok(if sp.changed { Some(sp.finish()) } else { None })
}

fn target_sheet_parts(
    pkg: &Package,
    wb: &Workbook,
    ti: usize,
    sh: &Shift,
    op: usize,
    plan: &mut Plan,
) -> Result<()> {
    let s = &wb.sheets[ti];
    for rel in &s.rels {
        let Some(t) = rel.target_part.as_ref().filter(|t| pkg.has_part(t)) else {
            continue;
        };
        match rel.short_type() {
            "comments" | "threadedComment" | "threadedComments" => {
                let xml = pkg.part_str(t)?;
                let doc = Doc::parse(&xml, t)?;
                let mut sp = Splicer::new(&xml);
                for tag in ["comment", "threadedComment"] {
                    for i in doc.find_all(tag) {
                        let Some(r) = doc.attr(i, "ref").and_then(|v| Rect::parse(&v)) else {
                            continue;
                        };
                        let (a, b) = doc.span(i);
                        match sh.map_rect(&r) {
                            Some(n) if n != r => sp.replace(
                                doc.evs[i].start,
                                doc.evs[i].end,
                                &set_attr(doc.raw(i), "ref", &n.a1()),
                            ),
                            Some(_) => {}
                            None => {
                                plan.change(
                                    op,
                                    format!("{}!{}", quote_sheet(&s.name), r.a1()),
                                    "comment",
                                    json!("comment"),
                                    Value::Null,
                                    Cause::SideEffect,
                                );
                                sp.replace(a, b, "");
                            }
                        }
                    }
                }
                if sp.changed {
                    plan.parts.push((t.clone(), sp.finish()));
                }
            }
            "vmlDrawing" => {
                let xml = pkg.part_str(t)?;
                let Ok(doc) = Doc::parse(&xml, t) else {
                    plan.warnings.push(format!(
                        "could not parse {t}; legacy comment boxes were not moved"
                    ));
                    continue;
                };
                let mut sp = Splicer::new(&xml);
                for shape in doc.find_all("shape") {
                    let (sa, sb) = doc.span(shape);
                    let e = &doc.evs[shape];
                    let mut row_i = None;
                    let mut col_i = None;
                    for j in shape..=e.close {
                        if doc.evs[j].is_open() {
                            match doc.local(j) {
                                "Row" => row_i = Some(j),
                                "Column" => col_i = Some(j),
                                _ => {}
                            }
                        }
                    }
                    let (Some(ri), Some(ci)) = (row_i, col_i) else {
                        continue;
                    };
                    let (Ok(r0), Ok(c0)) = (
                        doc.text(ri).trim().parse::<u32>(),
                        doc.text(ci).trim().parse::<u32>(),
                    ) else {
                        continue;
                    };
                    match sh.map_cell(r0 + 1, c0 + 1) {
                        None => sp.replace(sa, sb, ""),
                        Some((nr, nc)) => {
                            let mut edits = vec![(ri, nr - 1, r0), (ci, nc - 1, c0)];
                            edits.sort_by_key(|x| doc.evs[x.0].start);
                            for (j, v, old) in edits {
                                if v != old {
                                    let (x, y) = doc.inner_range(j);
                                    sp.replace(x, y, &v.to_string());
                                }
                            }
                        }
                    }
                }
                if sp.changed {
                    plan.parts.push((t.clone(), sp.finish()));
                }
            }
            "drawing" => {
                let xml = pkg.part_str(t)?;
                let doc = Doc::parse(&xml, t)?;
                let mut sp = Splicer::new(&xml);
                let mut targets: Vec<(usize, u32)> = vec![];
                for i in (0..doc.evs.len())
                    .filter(|&i| doc.evs[i].is_open() && matches!(doc.local(i), "from" | "to"))
                {
                    let (rk, ck) = (doc.child(i, "row"), doc.child(i, "col"));
                    let (Some(rk), Some(ck)) = (rk, ck) else {
                        continue;
                    };
                    let (Ok(r0), Ok(c0)) = (
                        doc.text(rk).trim().parse::<u32>(),
                        doc.text(ck).trim().parse::<u32>(),
                    ) else {
                        continue;
                    };
                    let (nr, nc) = sh.map_cell_clamped(r0 + 1, c0 + 1);
                    if nr - 1 != r0 {
                        targets.push((rk, nr - 1));
                    }
                    if nc - 1 != c0 {
                        targets.push((ck, nc - 1));
                    }
                }
                targets.sort_by_key(|x| doc.evs[x.0].start);
                for (j, v) in targets {
                    let (x, y) = doc.inner_range(j);
                    sp.replace(x, y, &v.to_string());
                }
                if sp.changed {
                    plan.parts.push((t.clone(), sp.finish()));
                }
            }
            "pivotTable" => {
                let xml = pkg.part_str(t)?;
                let doc = Doc::parse(&xml, t)?;
                let mut sp = Splicer::new(&xml);
                if let Some(l) = doc.find_first("location") {
                    if let Some(r) = doc.attr(l, "ref").and_then(|v| Rect::parse(&v)) {
                        if let Some(n) = sh.map_rect(&r) {
                            if n != r {
                                sp.replace(
                                    doc.evs[l].start,
                                    doc.evs[l].end,
                                    &set_attr(doc.raw(l), "ref", &n.a1()),
                                );
                            }
                        }
                    }
                }
                if sp.changed {
                    plan.parts.push((t.clone(), sp.finish()));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn app_titles(pkg: &Package, old: &str, new: &str, plan: &mut Plan) -> Result<()> {
    let root = relationships(pkg, "")?;
    let Some(app) = root
        .iter()
        .find(|r| r.short_type() == "extended-properties")
        .and_then(|r| r.target_part.clone())
        .filter(|p| pkg.has_part(p))
    else {
        return Ok(());
    };
    let xml = pkg.part_str(&app)?;
    let Ok(doc) = Doc::parse(&xml, &app) else {
        return Ok(());
    };
    let mut sp = Splicer::new(&xml);
    for i in doc.find_all("lpstr") {
        if doc.evs[i].kind != K::Start {
            continue;
        }
        let text = doc.text(i);
        let new_text = if same_sheet(&text, old) {
            Some(new.to_string())
        } else if let Some((sheet, rest)) = crate::refmap::split_qualified(&text) {
            if same_sheet(&sheet, old) {
                Some(format!("{}!{}", quote_sheet(new), rest))
            } else {
                None
            }
        } else {
            None
        };
        if let Some(n) = new_text {
            let (a, b) = doc.inner_range(i);
            sp.replace(a, b, &esc_text(&n));
        }
    }
    if sp.changed {
        plan.parts.push((app, sp.finish()));
    }
    Ok(())
}
