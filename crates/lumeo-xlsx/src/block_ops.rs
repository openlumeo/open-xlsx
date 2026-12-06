//! `add_row` / `add_col`: add one record to a detected block (see blocks.rs).
//!
//! The op inserts a sheet row/column at the chosen place in the block with
//! `grow_adjacent`, writes the given values, copies the block's formula
//! pattern into the formula fields and inherits the neighbour's formats. The
//! receipt lists everything that was inferred (formulas filled, formats
//! copied) and everything that grew (each rewritten range).

use crate::addr::{cell_name, closest, col_letters, letters_col, qcell, qualified, quote_sheet};
use crate::blocks::{self, axis_name, field_label, field_word, record_label, record_word, Block};
use crate::cells::{NewVal, Patch};
use crate::formula::{rewrite, tokenize, translate, Area, Coord, TokKind};
use crate::ops::{invalid, to_newval, with};
use crate::refmap::Axis;
use crate::target::resolve_str;
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn rc(axis: Axis, i: u32, j: u32) -> (u32, u32) {
    match axis {
        Axis::Row => (i, j),
        Axis::Col => (j, i),
    }
}

fn op_name(axis: Axis) -> &'static str {
    match axis {
        Axis::Row => "add_row",
        Axis::Col => "add_col",
    }
}

fn block_ref(sheet: &str, b: &Block) -> String {
    format!("{}!{}", quote_sheet(sheet), b.data_rect().a1_range())
}

/// In a totals formula of a one-record block, stretch every reference to
/// record `p` so that it also covers `p + 1`.
fn stretch_single(f: &str, axis: Axis, p: u32) -> String {
    let toks = tokenize(f);
    rewrite(f, &toks, |t| {
        let TokKind::Ref {
            sheet: None,
            area: Some(area),
        } = &t.kind
        else {
            return None;
        };
        let next = |c: &Coord| Coord {
            idx: c.idx + 1,
            abs: c.abs,
        };
        let grown = match (area, axis) {
            (Area::Cell { row, col }, Axis::Row) if row.idx == p => Area::Range {
                r1: *row,
                c1: *col,
                r2: next(row),
                c2: *col,
            },
            (Area::Cell { row, col }, Axis::Col) if col.idx == p => Area::Range {
                r1: *row,
                c1: *col,
                r2: *row,
                c2: next(col),
            },
            (Area::Range { r1, c1, r2, c2 }, Axis::Row) if r1.idx == p && r2.idx == p => {
                Area::Range {
                    r1: *r1,
                    c1: *c1,
                    r2: next(r2),
                    c2: *c2,
                }
            }
            (Area::Range { r1, c1, r2, c2 }, Axis::Col) if c1.idx == p && c2.idx == p => {
                Area::Range {
                    r1: *r1,
                    c1: *c1,
                    r2: *r2,
                    c2: next(c2),
                }
            }
            _ => return None,
        };
        Some(grown.text())
    })
}

impl XlsxEngine {
    /// Find the block `op.block` names, for records along `axis`.
    fn locate_block(&self, op: &Value, axis: Axis) -> Result<Block> {
        let name = op_name(axis);
        let rw = record_word(axis);
        let raw = op["block"].as_str().ok_or_else(|| {
            invalid(
                "\"block\" must be the block's data range or a cell inside it, e.g. \"Sheet1!A5:D9\" (outline lists the blocks)",
            )
            .at("block")
        })?;
        let retarget = |t: &str| -> Option<FixOption> {
            Some(FixOption::ops(
                format!("Use {t}"),
                vec![with(op, "block", json!(t))],
            ))
        };
        let table = raw
            .trim()
            .strip_prefix("table:")
            .or_else(|| self.wb.table(raw.trim()).map(|_| raw.trim()));
        let (si, rect, whole) = match table.and_then(|t| self.wb.table(t)) {
            Some(t) => (t.sheet, t.rect, false),
            None => {
                let res = resolve_str(&self.wb, raw, &retarget)?;
                (res.sheet, res.rect, res.whole_sheet)
            }
        };
        let sheet = self.wb.sheets[si].name.clone();
        let det = blocks::detect(self, Some(si));
        let hits: Vec<&Block> = det
            .blocks
            .iter()
            .filter(|b| b.axis == axis && (whole || b.full_rect().contains_rect(&rect)))
            .collect();
        if hits.len() == 1 {
            return Ok(hits[0].clone());
        }
        let use_block = |b: &Block| -> FixOption {
            FixOption::ops(
                format!("Use the block {}", b.data_rect().a1_range()),
                vec![with(op, "block", json!(block_ref(&sheet, b)))],
            )
        };
        if hits.len() > 1 {
            let mut r = Refusal::new(
                RefusalKind::AmbiguousTarget,
                format!(
                    "{raw} covers {} blocks that grow by {rw}: {}. Name one by its data range",
                    hits.len(),
                    hits.iter()
                        .map(|b| b.data_rect().a1_range())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
            .at(raw);
            r.options = hits.iter().map(|b| use_block(b)).collect();
            return Err(r);
        }
        // the same cells form a block of the other direction
        if let Some(b) = det
            .blocks
            .iter()
            .find(|b| b.axis != axis && (whole || b.full_rect().contains_rect(&rect)))
        {
            let other = op_name(b.axis);
            let mut o = op.clone();
            o["op"] = json!(other);
            o["block"] = json!(block_ref(&sheet, b));
            return Err(invalid(format!(
                "the block at {raw} grows by {} (axis {}), not by {rw}; use {other}",
                record_word(b.axis),
                axis_name(b.axis)
            ))
            .at(raw)
            .with_option(FixOption::ops(format!("Use {other}"), vec![o])));
        }
        let read = FixOption::call(
            format!("Read the block report of '{sheet}'"),
            json!({"tool": "read", "target": format!("blocks:{sheet}")}),
        );
        // an area that looks like a block but is not a clear one
        let mut doubts: Vec<&blocks::Ambiguous> = det
            .ambiguous
            .iter()
            .filter(|a| whole || a.rect.intersects(&rect))
            .collect();
        doubts.sort_by_key(|a| a.axis != axis);
        if let Some(a) = doubts.first() {
            let mut r = Refusal::new(
                RefusalKind::AmbiguousTarget,
                format!(
                    "{} looks like a block but is not a clear one: {}. {name} only works on a clear block; edit these cells with insert_{}s, set_range and set_formula instead",
                    qualified(&sheet, &a.rect),
                    a.reasons.join("; "),
                    if axis == Axis::Row { "row" } else { "col" }
                ),
            )
            .at(raw);
            // a ready-to-run plain edit, when the values line up with the candidate
            let width = (a.hi - a.lo + 1) as usize;
            let flat = flatten(&op["values"]);
            if let (true, Some(vals)) = (a.axis == axis, flat.filter(|v| v.len() == width)) {
                let at = a.last + 1;
                let (r1, c1) = rc(axis, at, a.lo);
                let (r2, c2) = rc(axis, at, a.hi);
                let grid: Vec<Value> = match axis {
                    Axis::Row => vec![Value::Array(vals)],
                    Axis::Col => vals.into_iter().map(|v| json!([v])).collect(),
                };
                let before = match axis {
                    Axis::Row => json!(at),
                    Axis::Col => json!(col_letters(at)),
                };
                r.options.push(FixOption::ops(
                    format!(
                        "Insert a plain {rw} after {} and write the values as given (check totals and formulas yourself)",
                        record_label(axis, a.last)
                    ),
                    vec![
                        json!({"op": if axis == Axis::Row { "insert_rows" } else { "insert_cols" }, "sheet": sheet, "before": before, "grow_adjacent": true}),
                        json!({"op": "set_range", "target": format!("{}!{}:{}", quote_sheet(&sheet), cell_name(r1, c1), cell_name(r2, c2)), "values": grid}),
                    ],
                ));
            }
            r.options.push(read);
            return Err(r);
        }
        let same: Vec<&Block> = det.blocks.iter().filter(|b| b.axis == axis).collect();
        let mut r = Refusal::new(
            RefusalKind::TargetNotFound,
            if same.is_empty() {
                format!("there is no block that grows by {rw} at {raw}, or anywhere on '{sheet}'")
            } else {
                format!(
                    "there is no block at {raw}. Blocks on '{sheet}' that grow by {rw}: {}",
                    same.iter()
                        .map(|b| b.data_rect().a1_range())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            },
        )
        .at(raw);
        r.options = same.iter().take(5).map(|b| use_block(b)).collect();
        r.options.push(read);
        Err(r)
    }

    pub(crate) fn op_add_record(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        axis: Axis,
    ) -> Result<()> {
        let name = op_name(axis);
        let rw = record_word(axis);
        let fw = field_word(axis);
        let b = self.locate_block(op, axis)?;
        let si = b.sheet;
        let sheet = self.wb.sheets[si].name.clone();
        let here = block_ref(&sheet, &b);
        let (p, q) = (b.first, b.last);
        let override_formulas = match &op["override_formulas"] {
            Value::Null => false,
            Value::Bool(x) => *x,
            _ => {
                return Err(
                    invalid("\"override_formulas\" must be true or false").at("override_formulas")
                )
            }
        };

        // ---- values, one slot per field (None = not given)
        let keys: Vec<String> = b.fields.iter().map(|f| f.key(axis)).collect();
        let inputs: Vec<usize> = (0..b.fields.len())
            .filter(|&i| !b.fields[i].is_formula() && b.fields[i].kind != "empty")
            .collect();
        let describe = || -> String {
            let need: Vec<&str> = inputs.iter().map(|&i| keys[i].as_str()).collect();
            let auto: Vec<&str> = (0..keys.len())
                .filter(|&i| b.fields[i].is_formula())
                .map(|i| keys[i].as_str())
                .collect();
            format!(
                "{fw}s that need a value, in order: {}{}",
                need.join(", "),
                if auto.is_empty() {
                    String::new()
                } else {
                    format!("; filled from the block's formula: {}", auto.join(", "))
                }
            )
        };
        let mut given: Vec<Option<Value>> = vec![None; b.fields.len()];
        match &op["values"] {
            Value::Object(m) => {
                for (k, val) in m {
                    let want = k.trim().to_lowercase();
                    let by_label: Vec<usize> = (0..keys.len())
                        .filter(|&i| keys[i].to_lowercase() == want)
                        .collect();
                    if by_label.len() > 1 {
                        return Err(Refusal::new(
                            RefusalKind::AmbiguousTarget,
                            format!(
                                "the label '{k}' names {} {fw}s of the block {here} ({}); use these {fw} labels as keys instead, or give the values as an array",
                                by_label.len(),
                                by_label
                                    .iter()
                                    .map(|&i| field_label(axis, b.fields[i].index))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        )
                        .at(format!("values.{k}")));
                    }
                    let hit = by_label.first().copied().or_else(|| {
                        (0..keys.len())
                            .find(|&i| field_label(axis, b.fields[i].index).to_lowercase() == want)
                    });
                    let Some(i) = hit else {
                        let mut r = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                                "the block {here} has no {fw} '{k}'. Its {fw}s: {}",
                                keys.join(", ")
                            ),
                        )
                        .at(format!("values.{k}"));
                        for c in closest(k, keys.iter().map(|s| s.as_str()), 2) {
                            let mut nv: Map<String, Value> = m.clone();
                            let old = nv.remove(k).unwrap_or(Value::Null);
                            nv.insert(c.clone(), old);
                            r.options.push(FixOption::ops(
                                format!("Use '{c}'"),
                                vec![with(op, "values", Value::Object(nv))],
                            ));
                        }
                        return Err(r);
                    };
                    if given[i].is_some() {
                        return Err(
                            invalid(format!("values names the {fw} '{}' twice", keys[i]))
                                .at(format!("values.{k}")),
                        );
                    }
                    given[i] = Some(val.clone());
                }
                let missing: Vec<&str> = inputs
                    .iter()
                    .filter(|&&i| given[i].is_none())
                    .map(|&i| keys[i].as_str())
                    .collect();
                if !missing.is_empty() {
                    return Err(invalid(format!(
                        "values has nothing for the {fw}(s) {}. Give each one a value (null leaves the cell empty). {}",
                        missing.join(", "),
                        describe()
                    ))
                    .at("values"));
                }
            }
            v @ Value::Array(_) => {
                let vals = flatten(v).unwrap_or_default();
                if vals.len() == b.fields.len() {
                    for (i, val) in vals.into_iter().enumerate() {
                        // null on a formula field = fill it from the pattern
                        if !(val.is_null() && b.fields[i].is_formula()) {
                            given[i] = Some(val);
                        }
                    }
                } else if vals.len() == inputs.len() {
                    for (&i, val) in inputs.iter().zip(vals) {
                        given[i] = Some(val);
                    }
                } else {
                    return Err(invalid(format!(
                        "values has {} item(s), but the block {here} has {} {fw}s of which {} need a value. {}. Give {} values, or {} with null for the formula {fw}s, or an object {{{fw} label: value}}",
                        vals.len(),
                        b.fields.len(),
                        inputs.len(),
                        describe(),
                        inputs.len(),
                        b.fields.len()
                    ))
                    .at("values"));
                }
            }
            _ => {
                return Err(invalid(format!(
                    "\"values\" must be an object {{{fw} label: value}} or an array. {}",
                    describe()
                ))
                .at("values"))
            }
        }
        // values for formula fields need override_formulas
        let overridden: Vec<usize> = (0..b.fields.len())
            .filter(|&i| b.fields[i].is_formula() && given[i].is_some())
            .collect();
        if !overridden.is_empty() && !override_formulas {
            let list: Vec<String> = overridden
                .iter()
                .map(|&i| {
                    format!(
                        "'{}' (={})",
                        keys[i],
                        b.fields[i].formula.clone().unwrap_or_default()
                    )
                })
                .collect();
            let mut dropped = given.clone();
            for &i in &overridden {
                dropped[i] = None;
            }
            let as_object = |g: &[Option<Value>]| -> Value {
                let mut m = Map::new();
                for (i, v) in g.iter().enumerate() {
                    if let Some(v) = v {
                        m.insert(keys[i].clone(), v.clone());
                    }
                }
                Value::Object(m)
            };
            return Err(invalid(format!(
                "{} {} filled from the block's formula; a value there would break the pattern. Leave {} out, or pass \"override_formulas\": true to write the value anyway",
                list.join(", "),
                if list.len() == 1 { "is" } else { "are" },
                if list.len() == 1 { "it" } else { "them" }
            ))
            .at("values")
            .with_option(FixOption::ops(
                "Let the block's formula fill it",
                vec![with(op, "values", as_object(&dropped))],
            ))
            .with_option(FixOption::ops(
                "Write the given value instead of the formula",
                vec![with(op, "override_formulas", json!(true))],
            )));
        }
        let mut vals: Vec<Option<NewVal>> = Vec::with_capacity(given.len());
        let mut notes: Vec<String> = vec![];
        for (i, g) in given.iter().enumerate() {
            let f = &b.fields[i];
            let Some(v) = g else {
                vals.push(None);
                continue;
            };
            if let (Value::String(s), "number" | "date") = (v, f.kind) {
                let parsed = s.trim().replace(',', "").parse::<f64>().ok();
                let mut r = invalid(format!(
                    "the {fw} '{}' holds {}s, but the value \"{s}\" is text; give a JSON number{}",
                    keys[i],
                    f.kind,
                    if f.kind == "date" {
                        " (the date's Excel serial number)"
                    } else {
                        ""
                    }
                ))
                .at(format!("values.{}", keys[i]));
                if let Some(n) = parsed.filter(|_| f.kind == "number") {
                    let mut fixed = given.clone();
                    fixed[i] = Some(crate::model::num_json(n));
                    let mut m = Map::new();
                    for (k, v) in fixed.iter().enumerate() {
                        if let Some(v) = v {
                            m.insert(keys[k].clone(), v.clone());
                        }
                    }
                    r.options.push(FixOption::ops(
                        format!("Write the number {}", crate::model::fmt_num(n)),
                        vec![with(op, "values", Value::Object(m))],
                    ));
                }
                return Err(r);
            }
            let nv = to_newval(v).map_err(|e| invalid(e).at(format!("values.{}", keys[i])))?;
            match (&nv, f.kind) {
                (NewVal::Empty, _) if !f.is_formula() => {
                    notes.push(format!("'{}' was left empty as requested", keys[i]))
                }
                (NewVal::Num(_) | NewVal::Bool(_), "text") => notes.push(format!(
                    "'{}' holds text in the other {rw}s; the value was written as given",
                    keys[i]
                )),
                _ => {}
            }
            if f.is_formula() {
                notes.push(format!(
                    "'{}' is a formula {fw} (={}); the given value replaced the formula in the new {rw} (override_formulas)",
                    keys[i],
                    f.formula.clone().unwrap_or_default()
                ));
            }
            vals.push(Some(nv));
        }

        // ---- where the record goes
        let end = q + 1;
        let k = match &op["position"] {
            Value::Null => Some(end),
            Value::String(s) if s.trim().eq_ignore_ascii_case("end") => Some(end),
            Value::Number(n) => n.as_u64().map(|v| v as u32),
            Value::String(s) => match axis {
                Axis::Row => s.trim().parse().ok(),
                Axis::Col => letters_col(s.trim()).or_else(|| s.trim().parse().ok()),
            },
            _ => None,
        };
        let at_end = FixOption::ops(
            format!("Add the {rw} at the end of the block"),
            vec![with(op, "position", json!("end"))],
        );
        let span = format!(
            "{}..{}",
            record_label(axis, (p + 1).min(end)),
            record_label(axis, end)
        );
        let Some(k) = k.filter(|&k| k > p && k <= end) else {
            let mut r = if k == Some(p) {
                invalid(format!(
                    "position {} is the first {rw} of the block; ranges that start there do not grow upwards, so the new {rw} would fall outside them. Use a position in {span} or \"end\"",
                    record_label(axis, p)
                ))
            } else {
                invalid(format!(
                    "\"position\" must be \"end\" or the sheet {rw} the new {rw} takes inside the block {here} ({span})"
                ))
            }
            .at("position");
            if k == Some(p) && p < q {
                let pos = match axis {
                    Axis::Row => json!(p + 1),
                    Axis::Col => json!(col_letters(p + 1)),
                };
                r.options.push(FixOption::ops(
                    format!("Insert it as the second {rw}"),
                    vec![with(op, "position", pos)],
                ));
            }
            r.options.push(at_end);
            return Err(r);
        };

        // ---- Excel tables grow through append_table_row
        if let Some(t) = &b.table {
            if axis != Axis::Row || k != end {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "table {t} only takes new rows at its end; insert columns with insert_cols"
                    ),
                )
                .at(here)
                .with_option(at_end));
            }
            let mut m = Map::new();
            for (i, v) in given.iter().enumerate() {
                if let Some(v) = v {
                    m.insert(keys[i].clone(), v.clone());
                }
            }
            let append = json!({"op": "append_table_row", "table": t, "values": m});
            return self.op_append(&append, idx, receipt);
        }

        // ---- a sheet-wide insert must not cut through neighbours
        let sd = self.wb.sheets[si].data.clone();
        let cut = blocks::cut_by_insert(&sd, axis, &b.region, k);
        if !cut.is_empty() {
            let mut r = Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "adding a {rw} to {here} inserts sheet {rw} {} across the whole sheet, which would cut through {} next to the block. Nothing was changed; these cells have to be moved first or edited by hand",
                    record_label(axis, k),
                    cut.iter().map(|c| c.a1()).collect::<Vec<_>>().join(", ")
                ),
            )
            .at(here);
            if k != end && blocks::cut_by_insert(&sd, axis, &b.region, end).is_empty() {
                r.options.push(at_end);
            }
            return Err(r);
        }

        // ---- one record: single-record ranges cannot be told from
        // per-record references, so nothing would grow
        if p == q && k == end {
            let (ins, set_range) = self.plain_insert(&sheet, axis, &b, k, &vals);
            let mut ops = vec![ins, set_range];
            for f in b.fields.iter().filter(|f| f.is_formula()) {
                let (sr, sc) = rc(axis, q, f.index);
                if let Some(src) = sd.get(sr, sc).and_then(|c| c.formula.clone()) {
                    let (dr, dc) = rc(axis, 1, 0);
                    let (r, c) = rc(axis, k, f.index);
                    ops.push(json!({"op": "set_formula", "target": qcell(&sheet, r, c), "formula": format!("={}", translate(&src, dr as i64, dc as i64))}));
                }
            }
            if let Some((t1, t2)) = b.totals {
                for t in t1..=t2 {
                    for j in b.lo..=b.hi {
                        let (r, c) = rc(axis, t, j);
                        let Some(f) = sd.get(r, c).and_then(|c| c.formula.clone()) else {
                            continue;
                        };
                        let grown = stretch_single(&f, axis, p);
                        if grown != f {
                            let (nr, nc) = rc(axis, t + 1, j);
                            ops.push(json!({"op": "set_formula", "target": qcell(&sheet, nr, nc), "formula": format!("={grown}")}));
                        }
                    }
                }
            }
            let others: Vec<String> = b
                .dependents
                .iter()
                .filter(|d| d.kind != "formula" && !d.grows)
                .map(|d| format!("{} {} ({})", d.kind, d.location, d.range))
                .collect();
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "the block {here} has a single {rw}, and a range over one {rw} cannot be told from a per-{rw} reference, so {name} cannot grow totals and other ranges safely. The option below inserts the {rw}, fills it and rewrites the totals{}",
                    if others.is_empty() {
                        String::new()
                    } else {
                        format!("; check these ranges yourself afterwards: {}", others.join(", "))
                    }
                ),
            )
            .at(here)
            .with_option(FixOption::ops(
                format!("Insert the {rw}, fill it and extend the totals with plain ops"),
                ops,
            )));
        }

        // ---- insert, growing the ranges that end on the last record
        let old = b.data_rect();
        let new_data = match axis {
            Axis::Row => crate::addr::Rect::new(p, b.lo, q + 1, b.hi),
            Axis::Col => crate::addr::Rect::new(b.lo, p, b.hi, q + 1),
        };
        let filled_at = receipt.items.len();
        let before = match axis {
            Axis::Row => json!(k),
            Axis::Col => json!(col_letters(k)),
        };
        let ins = json!({
            "op": if axis == Axis::Row { "insert_rows" } else { "insert_cols" },
            "sheet": sheet,
            "before": before,
            "count": 1,
            "grow_adjacent": true,
        });
        self.op_structural_with(&ins, idx, receipt, axis, false, Some(old))?;

        // ---- the new record: given values, and the block's formula pattern
        let sd = self.wb.sheets[si].data.clone();
        let mut patches: BTreeMap<(u32, u32), Patch> = BTreeMap::new();
        let mut new_formulas: Vec<(usize, u32, u32)> = vec![];
        let mut filled: Vec<String> = vec![];
        let mut written = 0usize;
        let (dr, dc) = rc(axis, 1, 0);
        for (i, f) in b.fields.iter().enumerate() {
            let (r, c) = rc(axis, k, f.index);
            let loc = qcell(&sheet, r, c);
            if let Some(nv) = &vals[i] {
                if *nv == NewVal::Empty {
                    continue;
                }
                receipt.items.push(ItemChange {
                    location: loc,
                    what: "value".into(),
                    before: None,
                    after: Some(match nv {
                        NewVal::Num(n) => crate::model::num_json(*n),
                        NewVal::Str(s) => json!(s),
                        NewVal::Bool(x) => json!(x),
                        _ => Value::Null,
                    }),
                    cause: Cause::Requested,
                    op: Some(idx),
                });
                patches.insert(
                    (r, c),
                    Patch::Write {
                        val: nv.clone(),
                        style: None,
                    },
                );
                written += 1;
                continue;
            }
            if !f.is_formula() {
                continue;
            }
            let (sr, sc) = rc(axis, k - 1, f.index);
            let Some(src) = sd.get(sr, sc).and_then(|x| x.formula.clone()) else {
                continue;
            };
            let nf = translate(&src, dr as i64, dc as i64);
            receipt.items.push(ItemChange {
                location: loc.clone(),
                what: "formula".into(),
                before: None,
                after: Some(json!(format!("={nf}"))),
                cause: Cause::SideEffect,
                op: Some(idx),
            });
            patches.insert(
                (r, c),
                Patch::Write {
                    val: NewVal::Formula(nf),
                    style: None,
                },
            );
            new_formulas.push((si, r, c));
            self.stale.insert(loc);
            filled.push(cell_name(r, c));
        }
        let mut by = BTreeMap::new();
        by.insert(si, patches);
        self.patch_cells(by)?;
        let (r1, c1) = rc(axis, k, b.lo);
        let (r2, c2) = rc(axis, k, b.hi);
        let new_rect = crate::addr::Rect::new(r1, c1, r2, c2);
        self.invalidate(&[(si, new_rect)], &new_formulas, receipt, idx)?;

        // headline first: what the op understood and did
        let mut after = json!({
            "data": new_data.a1_range(),
            "axis": axis_name(axis),
            "added": new_rect.a1_range(),
            "values_written": written,
            "formulas_filled": filled,
            "format_from": format!("{rw} {}", record_label(axis, k - 1)),
        });
        if let Some(t) = b.totals_rect() {
            after["totals_before"] = json!(t.a1_range());
        }
        receipt.items.insert(
            filled_at,
            ItemChange {
                location: here,
                what: "block_grown".into(),
                before: Some(json!(old.a1_range())),
                after: Some(after),
                cause: Cause::Requested,
                op: Some(idx),
            },
        );
        for n in notes {
            receipt.warnings.push(format!("{name}: {n}"));
        }
        Ok(())
    }

    /// `insert_rows|insert_cols` + `set_range` that add one plain record.
    fn plain_insert(
        &self,
        sheet: &str,
        axis: Axis,
        b: &Block,
        k: u32,
        vals: &[Option<NewVal>],
    ) -> (Value, Value) {
        let before = match axis {
            Axis::Row => json!(k),
            Axis::Col => json!(col_letters(k)),
        };
        let ins = json!({
            "op": if axis == Axis::Row { "insert_rows" } else { "insert_cols" },
            "sheet": sheet,
            "before": before,
        });
        let cells: Vec<Value> = vals
            .iter()
            .map(|v| match v {
                Some(NewVal::Num(n)) => crate::model::num_json(*n),
                Some(NewVal::Str(s)) => json!(s),
                Some(NewVal::Bool(x)) => json!(x),
                _ => Value::Null,
            })
            .collect();
        let (r1, c1) = rc(axis, k, b.lo);
        let (r2, c2) = rc(axis, k, b.hi);
        let grid: Vec<Value> = match axis {
            Axis::Row => vec![Value::Array(cells)],
            Axis::Col => cells.into_iter().map(|v| json!([v])).collect(),
        };
        let set = json!({
            "op": "set_range",
            "target": format!("{}!{}:{}", quote_sheet(sheet), cell_name(r1, c1), cell_name(r2, c2)),
            "values": grid,
        });
        (ins, set)
    }
}

/// A flat list from `[a, b]`, `[[a, b]]` (one row) or `[[a], [b]]` (one column).
fn flatten(v: &Value) -> Option<Vec<Value>> {
    let a = v.as_array()?;
    if a.len() == 1 {
        if let Some(inner) = a[0].as_array() {
            return Some(inner.clone());
        }
    }
    if !a.is_empty() && a.iter().all(|x| x.as_array().is_some_and(|y| y.len() == 1)) {
        return Some(a.iter().map(|x| x[0].clone()).collect());
    }
    Some(a.clone())
}
