//! Chart series edits (`chart_repoint`) and chart cache upkeep.
//!
//! A chart series stores, next to each `<c:f>` reference, a cache of the
//! values it last plotted (`c:numCache` / `c:strCache`). Excel rebuilds those
//! caches when it opens a file, but graders, previewers and non-Excel readers
//! show the cache as is. So whenever an edit changes a series reference or the
//! cells behind it, the cache is rewritten from the current cell values
//! (point count, `pt idx`/`v`, the original `formatCode`). When a cell has no
//! value yet (a formula whose cached value was cleared), the cache is removed
//! instead and remembered; it is written again once the value is filled
//! (IronCalc refill), otherwise Excel rebuilds it on open. A series that had
//! no cache never gets one: the file's own choice is kept.

use crate::addr::{closest, quote_sheet, quote_sheet_always, Rect, MAX_COL, MAX_ROW};
use crate::model::{fmt_num, Val, Workbook};
use crate::ops::{invalid, with};
use crate::refmap::split_qualified;
use crate::xml::{esc_text, Doc, K};
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// A cache removed because its cells had no value yet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Dropped {
    pub num: bool,
    pub format_code: Option<String>,
}

const VALUE_ROLES: &[&str] = &["val", "yVal", "bubbleSize"];
const CAT_ROLES: &[&str] = &["cat", "xVal"];
const ROLES: &[&str] = &["tx", "cat", "val", "xVal", "yVal", "bubbleSize"];
/// Caches are rebuilt only for ranges up to this many cells.
const MAX_CACHE_CELLS: u64 = 100_000;

/// Op field that lets chart_repoint leave values and categories of
/// different lengths.
pub(crate) const ALLOW_MISMATCH: &str = "allow_length_mismatch";

/// `rect` as an absolute, sheet-qualified chart reference.
fn abs_ref(sheet: &str, rect: &Rect, quote_always: bool) -> String {
    let q = if quote_always {
        quote_sheet_always(sheet)
    } else {
        quote_sheet(sheet)
    };
    let abs = |r: u32, c: u32| format!("${}${r}", crate::addr::col_letters(c));
    if rect.is_cell() {
        format!("{q}!{}", abs(rect.r1, rect.c1))
    } else {
        format!("{q}!{}:{}", abs(rect.r1, rect.c1), abs(rect.r2, rect.c2))
    }
}

/// `other` resized to `n` cells so it lines up with `given`, the range the op
/// set. When the series' previous range for `given`'s role is known
/// (`given_old`), `other` moves by the same number of cells `given` moved, so
/// labels stay beside their values; otherwise it keeps its first cell.
fn aligned(given: &Rect, given_old: Option<&Rect>, other: &Rect) -> Option<Rect> {
    let n = given.cells();
    let n = u32::try_from(n).ok().filter(|n| *n > 0)?;
    let horizontal = |r: &Rect| r.rows() == 1 && r.cols() > 1;
    let across = if other.is_cell() {
        horizontal(given)
    } else {
        horizontal(other)
    };
    let start_of = |r: &Rect, across: bool| if across { r.c1 } else { r.r1 };
    let delta: i64 = match given_old {
        Some(old) if old.is_cell() || horizontal(old) == horizontal(given) => {
            let a = horizontal(given);
            start_of(given, a) as i64 - start_of(old, a) as i64
        }
        _ => 0,
    };
    let base = start_of(other, across) as i64;
    let max = if across { MAX_COL } else { MAX_ROW } as i64;
    let mut start = base + delta;
    if start < 1 || start + n as i64 - 1 > max {
        start = base;
    }
    if start + n as i64 - 1 > max {
        return None;
    }
    let (start, end) = (start as u32, start as u32 + n - 1);
    Some(if across {
        Rect::new(other.r1, start, other.r1, end)
    } else {
        Rect::new(start, other.c1, end, other.c1)
    })
}

pub(crate) enum Points {
    Known(Vec<Val>),
    /// Cells that hold a formula without a calculated value.
    Unknown(Vec<String>),
    /// Not one bounded range on an existing worksheet (#REF!, unions, names...).
    Unresolvable,
}

/// (sheet index, rect) of a plain chart reference like `'Model'!$B$2:$E$2`.
pub(crate) fn ref_rect(wb: &Workbook, f: &str) -> Option<(usize, Rect)> {
    let f = f.trim();
    let f = f.strip_prefix('=').unwrap_or(f);
    if f.starts_with('(') || f.contains(',') {
        return None;
    }
    let (sheet, a1) = split_qualified(f)?;
    if sheet.contains('[') {
        return None;
    }
    let si = wb.sheet_index(&sheet)?;
    if !wb.sheets[si].is_worksheet {
        return None;
    }
    let rect = Rect::parse(&a1)?;
    Some((si, rect))
}

pub(crate) fn resolve_points(wb: &Workbook, f: &str) -> Points {
    let Some((si, rect)) = ref_rect(wb, f) else {
        return Points::Unresolvable;
    };
    if rect.cells() > MAX_CACHE_CELLS {
        return Points::Unresolvable;
    }
    let sd = wb.data(si);
    let mut vals = Vec::with_capacity(rect.cells() as usize);
    let mut unknown = vec![];
    for r in rect.r1..=rect.r2 {
        for c in rect.c1..=rect.c2 {
            match sd.get(r, c) {
                None => vals.push(Val::Empty),
                Some(cell) if cell.formula.is_some() && !cell.cached => {
                    unknown.push(crate::addr::qcell(&wb.sheets[si].name, r, c));
                    vals.push(Val::Empty);
                }
                Some(cell) => vals.push(cell.value.clone()),
            }
        }
    }
    if unknown.is_empty() {
        Points::Known(vals)
    } else {
        Points::Unknown(unknown)
    }
}

fn val_json(v: &Val) -> Value {
    match v {
        Val::Empty => Value::Null,
        other => other.to_json(),
    }
}

/// `<c:numCache>` / `<c:strCache>` text for `vals`.
fn build_cache(p: &str, num: bool, format_code: Option<&str>, vals: &[Val], tail: &str) -> String {
    let mut s = String::new();
    if num {
        s.push_str(&format!("<{p}numCache>"));
        s.push_str(&format!(
            "<{p}formatCode>{}</{p}formatCode>",
            esc_text(format_code.unwrap_or("General"))
        ));
    } else {
        s.push_str(&format!("<{p}strCache>"));
    }
    s.push_str(&format!("<{p}ptCount val=\"{}\"/>", vals.len()));
    for (i, v) in vals.iter().enumerate() {
        let text = match (num, v) {
            (true, Val::Num(n)) => fmt_num(*n),
            (true, _) => continue,
            (false, Val::Empty) => continue,
            (false, other) => other.display(),
        };
        s.push_str(&format!(
            "<{p}pt idx=\"{i}\"><{p}v>{}</{p}v></{p}pt>",
            esc_text(&text)
        ));
    }
    s.push_str(tail);
    s.push_str(&format!(
        "</{p}{}>",
        if num { "numCache" } else { "strCache" }
    ));
    s
}

/// Cached points of an existing cache element, by index (null where absent).
fn cache_json(doc: &Doc, cache: usize) -> Value {
    let num = doc.local(cache) == "numCache";
    let count = doc
        .child(cache, "ptCount")
        .and_then(|c| doc.attr(c, "val"))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_CACHE_CELLS as usize);
    let mut out = vec![Value::Null; count];
    for pt in doc.children(cache) {
        if doc.local(pt) != "pt" {
            continue;
        }
        let Some(i) = doc.attr(pt, "idx").and_then(|v| v.parse::<usize>().ok()) else {
            continue;
        };
        let text = doc.child(pt, "v").map(|v| doc.text(v)).unwrap_or_default();
        let v = match text.trim().parse::<f64>() {
            Ok(n) if num => crate::model::num_json(n),
            _ => json!(text),
        };
        if i < out.len() {
            out[i] = v;
        } else if i < MAX_CACHE_CELLS as usize {
            out.resize(i, Value::Null);
            out.push(v);
        }
    }
    Value::Array(out)
}

/// (part, series index) from a receipt location "chart:<part>/series:<n>/<role>".
pub(crate) fn series_key(loc: &str) -> Option<(String, usize)> {
    let rest = loc.strip_prefix("chart:")?;
    let (part, tail) = rest.rsplit_once("/series:")?;
    let n = tail.split('/').next()?.parse().ok()?;
    Some((part.to_string(), n))
}

pub(crate) fn is_chartex(xml: &str) -> bool {
    xml.contains("drawingml/2014/chartex")
}

/// Display name of a series: the cell its `tx` points at, its cache, or a literal.
fn series_name(wb: &Workbook, doc: &Doc, ser: usize) -> Option<String> {
    let tx = doc.child(ser, "tx")?;
    if let Some(sr) = doc.child(tx, "strRef") {
        if let Some(f) = doc.child(sr, "f") {
            if let Points::Known(v) = resolve_points(wb, &doc.text(f)) {
                let s: Vec<String> = v
                    .iter()
                    .filter(|x| **x != Val::Empty)
                    .map(|x| x.display())
                    .collect();
                if !s.is_empty() {
                    return Some(s.join(" "));
                }
            }
        }
        if let Some(c) = doc.child(sr, "strCache") {
            if let Some(pt) = doc.child(c, "pt") {
                return doc.child(pt, "v").map(|v| doc.text(v));
            }
        }
        return None;
    }
    doc.child(tx, "v").map(|v| doc.text(v))
}

/// Details of every series of one chart part, for read() and refusal options.
pub(crate) fn series_details(wb: &Workbook, part: &str, xml: &str) -> Vec<Value> {
    let Ok(doc) = Doc::parse(xml, part) else {
        return vec![];
    };
    let mut out = vec![];
    for (n, s) in doc.find_all("ser").into_iter().enumerate() {
        let mut o = serde_json::Map::new();
        o.insert("index".into(), json!(n));
        if let Some(name) = series_name(wb, &doc, s) {
            o.insert("name".into(), json!(name));
        }
        for role in doc.children(s) {
            let r = doc.local(role);
            if !ROLES.contains(&r) {
                continue;
            }
            let key = match r {
                "tx" => "name",
                x if CAT_ROLES.contains(&x) => "categories",
                _ => "values",
            };
            let key = if key == "name" { "name_ref" } else { key };
            for rf in doc.children(role) {
                if let Some(f) = doc.child(rf, "f") {
                    o.insert(key.into(), json!(doc.text(f)));
                    if let Some(c) = doc
                        .children(rf)
                        .into_iter()
                        .find(|&c| matches!(doc.local(c), "numCache" | "strCache"))
                    {
                        o.insert(format!("{key}_cache"), cache_json(&doc, c));
                    }
                }
            }
        }
        out.push(Value::Object(o));
    }
    out
}

impl XlsxEngine {
    /// Rewrite (or drop) chart caches for series whose reference changed
    /// (`chart_force`), series still waiting for values (`chart_dropped`), and
    /// series whose referenced cells are in `seeds` / `cells`.
    pub(crate) fn sync_chart_caches(
        &mut self,
        seeds: &[(usize, Rect)],
        cells: &[(usize, u32, u32)],
        receipt: &mut Receipt,
        op: Option<usize>,
    ) -> Result<()> {
        let mut targets: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        for (p, s) in std::mem::take(&mut self.chart_force) {
            targets.entry(p).or_default().insert(s);
        }
        for (p, s, _) in self.chart_dropped.keys() {
            targets.entry(p.clone()).or_default().insert(*s);
        }
        if !seeds.is_empty() || !cells.is_empty() {
            let mut by_sheet: BTreeMap<usize, Vec<(u32, u32)>> = BTreeMap::new();
            for (s, r, c) in cells {
                by_sheet.entry(*s).or_default().push((*r, *c));
            }
            for ch in &self.wb.charts {
                for se in &ch.series {
                    let hit = se.refs.iter().any(|(_, f)| {
                        ref_rect(&self.wb, f).is_some_and(|(si, rect)| {
                            seeds.iter().any(|(s, r)| *s == si && r.intersects(&rect))
                                || by_sheet
                                    .get(&si)
                                    .is_some_and(|v| v.iter().any(|(r, c)| rect.contains(*r, *c)))
                        })
                    });
                    if hit {
                        targets.entry(ch.part.clone()).or_default().insert(se.index);
                    }
                }
            }
        }
        let mut parts = vec![];
        for (part, sers) in targets {
            if let Some(new) = self.sync_part(&part, &sers, receipt, op)? {
                parts.push((part, new));
            }
        }
        self.commit_parts(parts)
    }

    fn sync_part(
        &mut self,
        part: &str,
        sers: &BTreeSet<usize>,
        receipt: &mut Receipt,
        op: Option<usize>,
    ) -> Result<Option<String>> {
        if !self.pkg.has_part(part) {
            self.chart_dropped.retain(|k, _| k.0 != part);
            return Ok(None);
        }
        let xml = self.pkg.part_str(part)?;
        if is_chartex(&xml) {
            return Ok(None);
        }
        let doc = Doc::parse(&xml, part)?;
        let all = doc.find_all("ser");
        let mut edits: Vec<(usize, usize, String)> = vec![];
        for &n in sers {
            let Some(&s) = all.get(n) else { continue };
            for role_el in doc.children(s) {
                let role = doc.local(role_el);
                if !ROLES.contains(&role) {
                    continue;
                }
                let Some(rf) = doc
                    .children(role_el)
                    .into_iter()
                    .find(|&c| matches!(doc.local(c), "numRef" | "strRef"))
                else {
                    continue;
                };
                let Some(fi) = doc.child(rf, "f") else {
                    continue;
                };
                let f = doc.text(fi);
                let cache = doc
                    .children(rf)
                    .into_iter()
                    .find(|&c| matches!(doc.local(c), "numCache" | "strCache"));
                let key = (part.to_string(), n, role.to_string());
                let dropped = self.chart_dropped.get(&key).cloned();
                if cache.is_none() && dropped.is_none() {
                    continue;
                }
                let loc = format!("chart:{part}/series:{n}/{role}");
                let before = cache.map(|c| cache_json(&doc, c));
                let old_num = cache
                    .map(|c| doc.local(c) == "numCache")
                    .or(dropped.as_ref().map(|d| d.num))
                    .unwrap_or(true);
                let fmt = cache
                    .and_then(|c| doc.child(c, "formatCode"))
                    .map(|i| doc.text(i))
                    .or(dropped.and_then(|d| d.format_code));
                let item = |after: Option<Value>, receipt: &mut Receipt| {
                    receipt.items.push(ItemChange {
                        location: loc.clone(),
                        what: "chart_cache".into(),
                        before: before.clone(),
                        after,
                        cause: Cause::Recalculated,
                        op,
                    });
                };
                match resolve_points(&self.wb, &f) {
                    Points::Known(vals) => {
                        let is_num_ref = doc.local(rf) == "numRef";
                        let want_num = if VALUE_ROLES.contains(&role) {
                            is_num_ref
                        } else if role == "tx" {
                            false
                        } else {
                            is_num_ref && vals.iter().all(|v| matches!(v, Val::Num(_) | Val::Empty))
                        };
                        let p = doc.prefix(rf);
                        let tail = cache
                            .and_then(|c| doc.child(c, "extLst"))
                            .map(|e| {
                                let (a, b) = doc.span(e);
                                xml[a..b].to_string()
                            })
                            .unwrap_or_default();
                        let new_cache = build_cache(p, want_num, fmt.as_deref(), &vals, &tail);
                        // categories made of text belong in a strRef/strCache
                        let convert = is_num_ref && !want_num && doc.evs[rf].kind == K::Start;
                        let changed = match cache {
                            Some(c) => {
                                let (a, b) = doc.span(c);
                                // same points in the same kind of cache: keep the bytes
                                let expected: Vec<Value> = vals
                                    .iter()
                                    .map(|v| match (want_num, v) {
                                        (true, Val::Num(n)) => crate::model::num_json(*n),
                                        (false, Val::Empty) | (true, _) => Value::Null,
                                        (false, other) => json!(other.display()),
                                    })
                                    .collect();
                                let same = (doc.local(c) == "numCache") == want_num
                                    && cache_json(&doc, c) == Value::Array(expected);
                                if !same || convert {
                                    edits.push((a, b, new_cache));
                                    true
                                } else {
                                    false
                                }
                            }
                            None => {
                                let (_, b) = doc.span(fi);
                                edits.push((b, b, new_cache));
                                true
                            }
                        };
                        if convert {
                            let e = &doc.evs[rf];
                            let raw = doc.raw(rf);
                            let name = doc.name(rf);
                            edits.push((
                                e.start,
                                e.end,
                                format!("<{p}strRef{}", &raw[1 + name.len()..]),
                            ));
                            let ce = &doc.evs[e.close];
                            edits.push((ce.start, ce.end, format!("</{p}strRef>")));
                        }
                        self.chart_dropped.remove(&key);
                        if changed {
                            item(
                                Some(Value::Array(vals.iter().map(val_json).collect())),
                                receipt,
                            );
                        }
                    }
                    Points::Unknown(cells) => {
                        if let Some(c) = cache {
                            let (a, b) = doc.span(c);
                            edits.push((a, b, String::new()));
                            item(None, receipt);
                            receipt.warnings.push(format!(
                                "{loc}: {} {} no calculated value yet, so the chart cache was removed; it is written again when the values are recalculated, otherwise Excel rebuilds it on open",
                                cells.iter().take(5).cloned().collect::<Vec<_>>().join(", "),
                                if cells.len() == 1 { "has" } else { "have" }
                            ));
                        }
                        self.chart_dropped.insert(
                            key,
                            Dropped {
                                num: old_num,
                                format_code: fmt,
                            },
                        );
                    }
                    Points::Unresolvable => {
                        if let Some(c) = cache {
                            let (a, b) = doc.span(c);
                            edits.push((a, b, String::new()));
                            item(None, receipt);
                            receipt.warnings.push(format!(
                                "{loc}: the reference {f} is not one range Lumeo can read, so its chart cache was removed; Excel rebuilds it on open"
                            ));
                        }
                        self.chart_dropped.remove(&key);
                    }
                }
            }
        }
        if edits.is_empty() {
            return Ok(None);
        }
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = crate::xml::Splicer::new(&xml);
        for (a, b, t) in edits {
            sp.replace(a, b, &t);
        }
        let new = sp.finish();
        Ok(if new == xml { None } else { Some(new) })
    }

    fn chart_param(&self, op: &Value) -> Result<usize> {
        let charts = &self.wb.charts;
        let label = |i: usize| -> String {
            let c = &charts[i];
            let mut s = c.part.clone();
            if let Some(t) = &c.title {
                s.push_str(&format!(" \"{t}\""));
            }
            if let Some(si) = c.sheet {
                s.push_str(&format!(" on '{}'", self.wb.sheets[si].name));
            }
            s
        };
        let options = |cands: Vec<usize>| -> Vec<FixOption> {
            cands
                .into_iter()
                .take(10)
                .map(|i| {
                    FixOption::ops(
                        format!("Use chart {}", label(i)),
                        vec![with(op, "chart", json!(charts[i].part))],
                    )
                })
                .collect()
        };
        if charts.is_empty() {
            return Err(
                Refusal::new(RefusalKind::TargetNotFound, "this workbook has no charts")
                    .at("chart"),
            );
        }
        let all: Vec<usize> = (0..charts.len()).collect();
        match &op["chart"] {
            Value::String(s) => {
                let key = s.trim().trim_start_matches("chart:").trim_start_matches('/');
                if let Some(i) = charts
                    .iter()
                    .position(|c| c.part.eq_ignore_ascii_case(key))
                {
                    return Ok(i);
                }
                let by_title: Vec<usize> = all
                    .iter()
                    .copied()
                    .filter(|&i| {
                        charts[i]
                            .title
                            .as_deref()
                            .is_some_and(|t| t.trim().eq_ignore_ascii_case(s.trim()))
                    })
                    .collect();
                match by_title.len() {
                    1 => Ok(by_title[0]),
                    0 => {
                        let mut rf = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                                "no chart part or chart title '{s}'. Charts: {}",
                                all.iter().map(|&i| label(i)).collect::<Vec<_>>().join("; ")
                            ),
                        )
                        .at("chart");
                        let names: Vec<&str> = charts.iter().map(|c| c.part.as_str()).collect();
                        let near = closest(key, names, 3);
                        let order: Vec<usize> = near
                            .iter()
                            .filter_map(|n| charts.iter().position(|c| &c.part == n))
                            .collect();
                        rf.options = options(order);
                        Err(rf)
                    }
                    _ => {
                        let mut rf = Refusal::new(
                            RefusalKind::AmbiguousTarget,
                            format!("{} charts are titled '{s}'; name the chart part", by_title.len()),
                        )
                        .at("chart");
                        rf.options = options(by_title);
                        Err(rf)
                    }
                }
            }
            Value::Object(o) => {
                for k in o.keys() {
                    if !matches!(k.as_str(), "sheet" | "title" | "index") {
                        let mut fixed = o.clone();
                        fixed.remove(k);
                        return Err(invalid(format!(
                            "\"chart\" takes a part name like \"xl/charts/chart1.xml\" or {{\"sheet\", \"title\"?, \"index\"?}}; '{k}' is not one of those fields"
                        ))
                        .at("chart")
                        .with_option(FixOption::ops(
                            format!("Drop '{k}'"),
                            vec![with(op, "chart", Value::Object(fixed))],
                        )));
                    }
                }
                let sheet = o.get("sheet").and_then(|v| v.as_str()).ok_or_else(|| {
                    invalid("\"chart\": {\"sheet\": \"<sheet name>\", \"title\"?, \"index\"?} needs a sheet name").at("chart")
                })?;
                let Some(si) = self.wb.sheet_index(sheet) else {
                    let mut rf = Refusal::new(
                        RefusalKind::TargetNotFound,
                        format!(
                            "there is no sheet named '{sheet}'. Sheets: {}",
                            self.wb.sheet_names().join(", ")
                        ),
                    )
                    .at("chart");
                    for c in closest(sheet, self.wb.sheet_names(), 3) {
                        let mut fixed = o.clone();
                        fixed.insert("sheet".into(), json!(c));
                        rf.options.push(FixOption::ops(
                            format!("Use sheet '{c}'"),
                            vec![with(op, "chart", Value::Object(fixed))],
                        ));
                    }
                    return Err(rf);
                };
                let mut on: Vec<usize> = all
                    .iter()
                    .copied()
                    .filter(|&i| charts[i].sheet == Some(si))
                    .collect();
                if on.is_empty() {
                    let mut rf = Refusal::new(
                        RefusalKind::TargetNotFound,
                        format!("'{}' has no charts", self.wb.sheets[si].name),
                    )
                    .at("chart");
                    rf.options = options(all);
                    return Err(rf);
                }
                if let Some(t) = o.get("title") {
                    let t = t
                        .as_str()
                        .ok_or_else(|| invalid("\"chart\".\"title\" must be a string").at("chart"))?;
                    let hit: Vec<usize> = on
                        .iter()
                        .copied()
                        .filter(|&i| {
                            charts[i]
                                .title
                                .as_deref()
                                .is_some_and(|x| x.trim().eq_ignore_ascii_case(t.trim()))
                        })
                        .collect();
                    if hit.is_empty() {
                        let mut rf = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                                "no chart titled '{t}' on '{}'. Charts there: {}",
                                self.wb.sheets[si].name,
                                on.iter().map(|&i| label(i)).collect::<Vec<_>>().join("; ")
                            ),
                        )
                        .at("chart");
                        rf.options = options(on);
                        return Err(rf);
                    }
                    on = hit;
                }
                match o.get("index") {
                    Some(v) => {
                        let k = v.as_u64().ok_or_else(|| {
                            invalid("\"chart\".\"index\" must be a 0-based integer").at("chart")
                        })? as usize;
                        on.get(k).copied().ok_or_else(|| {
                            let mut rf = Refusal::new(
                                RefusalKind::TargetNotFound,
                                format!("there are {} matching chart(s); index {k} is out of range (0-based)", on.len()),
                            )
                            .at("chart");
                            rf.options = options(on.clone());
                            rf
                        })
                    }
                    None if on.len() == 1 => Ok(on[0]),
                    None => {
                        let mut rf = Refusal::new(
                            RefusalKind::AmbiguousTarget,
                            format!(
                                "'{}' has {} charts; pick one: {}",
                                self.wb.sheets[si].name,
                                on.len(),
                                on.iter().map(|&i| label(i)).collect::<Vec<_>>().join("; ")
                            ),
                        )
                        .at("chart");
                        rf.options = options(on);
                        Err(rf)
                    }
                }
            }
            _ => Err(invalid(
                "\"chart\" must be a chart part like \"xl/charts/chart1.xml\", a chart title, or {\"sheet\": \"Model\", \"title\"?, \"index\"?}",
            )
            .at("chart")),
        }
    }

    /// Validate a reference for a series role; returns the formula to write.
    fn series_ref(
        &self,
        op: &Value,
        key: &str,
        chart_sheet: Option<usize>,
        quote_always: bool,
    ) -> Result<Option<(String, usize, Rect)>> {
        let raw = match &op[key] {
            Value::Null => return Ok(None),
            Value::String(s) => s.trim(),
            _ => {
                return Err(invalid(format!(
                    "\"{key}\" must be a reference string like \"Sheet1!$B$2:$E$2\""
                ))
                .at(key))
            }
        };
        let raw = raw.strip_prefix('=').unwrap_or(raw);
        let loc = format!("{key}: {raw}");
        let Some((sheet, a1)) = split_qualified(raw) else {
            let mut rf = invalid(format!(
                "\"{key}\" must name its sheet, e.g. \"Model!{raw}\"; chart references are always sheet-qualified"
            ))
            .at(loc);
            if let Some(si) = chart_sheet {
                let fixed = format!("{}!{raw}", quote_sheet(&self.wb.sheets[si].name));
                rf.options.push(FixOption::ops(
                    format!("Use {fixed}"),
                    vec![with(op, key, json!(fixed))],
                ));
            }
            return Err(rf);
        };
        let Some(si) = self.wb.sheet_index(&sheet) else {
            let mut rf = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no sheet named '{sheet}'. Sheets: {}",
                    self.wb.sheet_names().join(", ")
                ),
            )
            .at(loc);
            for c in closest(&sheet, self.wb.sheet_names(), 3) {
                let fixed = format!("{}!{a1}", quote_sheet(&c));
                rf.options.push(FixOption::ops(
                    format!("Use {fixed}"),
                    vec![with(op, key, json!(fixed))],
                ));
            }
            return Err(rf);
        };
        if !self.wb.sheets[si].is_worksheet {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!("'{sheet}' is a chart sheet; series data must come from a worksheet"),
            )
            .at(loc));
        }
        let Some(rect) = (if a1.contains(',') || a1.contains(' ') {
            None
        } else {
            Rect::parse(&a1)
        }) else {
            return Err(invalid(format!(
                "'{a1}' is not one range; use a single block like $B$2:$E$2 (unions and names are not supported)"
            ))
            .at(loc));
        };
        let sname = self.wb.sheets[si].name.clone();
        let q = if quote_always {
            quote_sheet_always(&sname)
        } else {
            quote_sheet(&sname)
        };
        let abs = |r: u32, c: u32| format!("${}${r}", crate::addr::col_letters(c));
        let fmt = |r: &Rect| -> String {
            if r.is_cell() {
                format!("{q}!{}", abs(r.r1, r.c1))
            } else {
                format!("{q}!{}:{}", abs(r.r1, r.c1), abs(r.r2, r.c2))
            }
        };
        if rect.r2 == MAX_ROW || rect.c2 == MAX_COL {
            let mut rf = invalid(format!(
                "'{a1}' is a whole row or column; chart series need a bounded range"
            ))
            .at(loc);
            if let Some(u) = self.wb.data(si).used() {
                let clip = Rect::new(
                    rect.r1.max(u.r1),
                    rect.c1.max(u.c1),
                    rect.r2.min(u.r2),
                    rect.c2.min(u.c2),
                );
                if clip.r1 <= clip.r2 && clip.c1 <= clip.c2 {
                    let fixed = fmt(&clip);
                    rf.options.push(FixOption::ops(
                        format!("Use the used part {fixed}"),
                        vec![with(op, key, json!(fixed))],
                    ));
                }
            }
            return Err(rf);
        }
        match key {
            "name" if !rect.is_cell() => {
                let fixed = fmt(&Rect::cell(rect.r1, rect.c1));
                return Err(
                    invalid(format!("\"name\" must be one cell; '{a1}' is a range"))
                        .at(loc)
                        .with_option(FixOption::ops(
                            format!("Use {fixed}"),
                            vec![with(op, key, json!(fixed))],
                        )),
                );
            }
            "values" | "categories" if rect.rows() > 1 && rect.cols() > 1 => {
                let row = fmt(&Rect::new(rect.r1, rect.c1, rect.r1, rect.c2));
                let col = fmt(&Rect::new(rect.r1, rect.c1, rect.r2, rect.c1));
                return Err(invalid(format!(
                    "\"{key}\" must be one row or one column; '{a1}' is {}x{} (multi-level categories are not supported)",
                    rect.rows(),
                    rect.cols()
                ))
                .at(loc)
                .with_option(FixOption::ops(
                    format!("Use the first row {row}"),
                    vec![with(op, key, json!(row))],
                ))
                .with_option(FixOption::ops(
                    format!("Use the first column {col}"),
                    vec![with(op, key, json!(col))],
                )));
            }
            _ => {}
        }
        Ok(Some((fmt(&rect), si, rect)))
    }

    pub(crate) fn op_chart_repoint(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        if ["values", "categories", "name"]
            .iter()
            .all(|k| op[*k].is_null())
        {
            return Err(invalid(
                "chart_repoint needs at least one of \"values\", \"categories\", \"name\", e.g. {\"op\":\"chart_repoint\",\"chart\":\"xl/charts/chart1.xml\",\"series\":0,\"values\":\"Model!$C$2:$E$2\"}",
            ));
        }
        let ci = self.chart_param(op)?;
        let chart = self.wb.charts[ci].clone();
        let part = chart.part.clone();
        let xml = self.pkg.part_str(&part)?;
        if is_chartex(&xml) {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                "this is a new-style chart (chartEx: waterfall, treemap, histogram...); repointing it is not supported",
            )
            .at(format!("chart:{part}")));
        }
        let doc = Doc::parse(&xml, &part)?;
        let sers = doc.find_all("ser");
        let details = series_details(&self.wb, &part, &xml);
        let ser_label = |n: usize| -> String {
            match details.get(n).and_then(|d| d["name"].as_str()) {
                Some(name) => format!("{n} ({name})"),
                None => n.to_string(),
            }
        };
        let ser_options = |cands: Vec<usize>| -> Vec<FixOption> {
            cands
                .into_iter()
                .take(10)
                .map(|n| {
                    FixOption::ops(
                        format!("Use series {}", ser_label(n)),
                        vec![with(op, "series", json!(n))],
                    )
                })
                .collect()
        };
        let all: Vec<usize> = (0..sers.len()).collect();
        let n = match &op["series"] {
            Value::Number(x) => {
                let k = x.as_u64().ok_or_else(|| {
                    invalid("\"series\" must be a 0-based index or a series name").at("series")
                })? as usize;
                if k >= sers.len() {
                    let mut rf =
                        Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                            "the chart has {} series (0-based); there is no series {k}. Series: {}",
                            sers.len(),
                            all.iter().map(|&i| ser_label(i)).collect::<Vec<_>>().join(", ")
                        ),
                        )
                        .at(format!("chart:{part}"));
                    rf.options = ser_options(all);
                    return Err(rf);
                }
                k
            }
            Value::String(s) => {
                let hit: Vec<usize> = all
                    .iter()
                    .copied()
                    .filter(|&i| {
                        details[i]["name"]
                            .as_str()
                            .is_some_and(|nm| nm.trim().eq_ignore_ascii_case(s.trim()))
                    })
                    .collect();
                match hit.len() {
                    1 => hit[0],
                    0 => {
                        let names: Vec<&str> =
                            details.iter().filter_map(|d| d["name"].as_str()).collect();
                        let near = closest(s, names, 3);
                        let order: Vec<usize> = near
                            .iter()
                            .filter_map(|nm| {
                                details.iter().position(|d| d["name"].as_str() == Some(nm))
                            })
                            .collect();
                        let mut rf = Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!(
                                "no series named '{s}'. Series: {}",
                                all.iter()
                                    .map(|&i| ser_label(i))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ),
                        )
                        .at(format!("chart:{part}"));
                        rf.options = ser_options(if order.is_empty() { all } else { order });
                        return Err(rf);
                    }
                    _ => {
                        let mut rf = Refusal::new(
                            RefusalKind::AmbiguousTarget,
                            format!("{} series are named '{s}'; use the index", hit.len()),
                        )
                        .at(format!("chart:{part}"));
                        rf.options = ser_options(hit);
                        return Err(rf);
                    }
                }
            }
            _ => {
                return Err(
                    invalid("\"series\" must be a 0-based index or a series name").at("series"),
                )
            }
        };
        let s = sers[n];
        let quote_always = doc
            .find_all("f")
            .into_iter()
            .any(|f| doc.text(f).trim_start().starts_with('\''));
        let values = self.series_ref(op, "values", chart.sheet, quote_always)?;
        let categories = self.series_ref(op, "categories", chart.sheet, quote_always)?;
        let name = self.series_ref(op, "name", chart.sheet, quote_always)?;

        let p = doc.prefix(s).to_string();
        let kids = doc.children(s);
        let find_role = |roles: &[&str]| {
            kids.iter()
                .copied()
                .find(|&c| roles.contains(&doc.local(c)))
        };
        let val_el = find_role(VALUE_ROLES);
        let cat_el = find_role(CAT_ROLES);
        let tx_el = find_role(&["tx"]);
        let loc_of = |role: &str| format!("chart:{part}/series:{n}/{role}");
        // values and categories must end up with the same number of cells
        let allow_mismatch = op[ALLOW_MISMATCH].as_bool().unwrap_or(false);
        if (values.is_some() || categories.is_some()) && !allow_mismatch {
            let old = |roles: &[&str]| -> Option<(usize, Rect)> {
                chart
                    .series
                    .get(n)?
                    .refs
                    .iter()
                    .find(|(r, _)| roles.contains(&r.as_str()))
                    .and_then(|(_, f)| ref_rect(&self.wb, f))
            };
            let (old_val, old_cat) = (old(VALUE_ROLES), old(CAT_ROLES));
            let given = |x: &Option<(String, usize, Rect)>| x.as_ref().map(|(_, s, r)| (*s, *r));
            let new_val = given(&values).or(old_val);
            let new_cat = given(&categories).or(old_cat);
            if let (Some((vs, vr)), Some((cs, cr))) = (new_val, new_cat) {
                if vr.cells() != cr.cells() {
                    let name_of = |s: usize| self.wb.sheets[s].name.as_str();
                    let show = |s: usize, r: &Rect| abs_ref(name_of(s), r, quote_always);
                    let mut rf = invalid(format!(
                        "series {} would have {} value(s) ({}) but {} categor{} ({}), so points and labels would not line up; give both the same number of cells",
                        ser_label(n),
                        vr.cells(),
                        show(vs, &vr),
                        cr.cells(),
                        if cr.cells() == 1 { "y" } else { "ies" },
                        show(cs, &cr),
                    ))
                    .at(format!("chart:{part}/series:{n}"));
                    let mut offer = |key: &str, s: usize, r: Option<Rect>, like: &str| {
                        if let Some(r) = r {
                            let fixed = show(s, &r);
                            rf.options.push(FixOption::ops(
                                format!(
                                    "Set {key} to {fixed} ({} cells, like the {like})",
                                    r.cells()
                                ),
                                vec![with(op, key, json!(fixed))],
                            ));
                        }
                    };
                    match (values.is_some(), categories.is_some()) {
                        (true, false) => offer(
                            "categories",
                            cs,
                            aligned(&vr, old_val.as_ref().map(|x| &x.1), &cr),
                            "values",
                        ),
                        (false, true) => offer(
                            "values",
                            vs,
                            aligned(&cr, old_cat.as_ref().map(|x| &x.1), &vr),
                            "categories",
                        ),
                        _ => {
                            offer("categories", cs, aligned(&vr, None, &cr), "values");
                            offer("values", vs, aligned(&cr, None, &vr), "categories");
                        }
                    }
                    rf.options.push(FixOption::ops(
                        "Keep the different lengths",
                        vec![with(op, ALLOW_MISMATCH, json!(true))],
                    ));
                    return Err(rf);
                }
            }
        }
        if values.is_some() && val_el.is_none() {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                "this series has no values element to repoint",
            )
            .at(loc_of("val")));
        }
        // the element that holds the data reference of a role
        let data_child = |el: usize| -> Option<usize> {
            doc.children(el).into_iter().find(|&c| {
                matches!(
                    doc.local(c),
                    "numRef" | "strRef" | "multiLvlStrRef" | "numLit" | "strLit" | "v"
                )
            })
        };
        let text_in = |si: usize, rect: &Rect| -> bool {
            let sd = self.wb.data(si);
            (rect.r1..=rect.r2).any(|r| {
                (rect.c1..=rect.c2).any(|c| matches!(sd.val(r, c), Val::Str(_) | Val::Bool(_)))
            })
        };
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let mut fresh: Vec<(String, bool)> = vec![];
        let mut changes: Vec<(String, Option<String>, String)> = vec![];
        let mut plan_role = |el: Option<usize>,
                             role_default: &str,
                             new: &Option<(String, usize, Rect)>,
                             num_kind: Option<bool>,
                             edits: &mut Vec<(usize, usize, String)>|
         -> Result<()> {
            let Some((f, si, rect)) = new else {
                return Ok(());
            };
            let num = num_kind.unwrap_or_else(|| !text_in(*si, rect));
            let kind = if num { "numRef" } else { "strRef" };
            let fresh_ref = format!("<{p}{kind}><{p}f>{}</{p}f></{p}{kind}>", esc_text(f));
            match el {
                Some(el) => {
                    let role = doc.local(el).to_string();
                    let dc = data_child(el);
                    let existing_f = dc
                        .filter(|&d| matches!(doc.local(d), "numRef" | "strRef"))
                        .and_then(|d| doc.child(d, "f"));
                    match existing_f {
                        Some(fi) => {
                            let old = doc.text(fi);
                            if old.trim() != f {
                                let (a, b) = doc.inner_range(fi);
                                edits.push((a, b, esc_text(f)));
                                changes.push((role.clone(), Some(old), f.clone()));
                            }
                        }
                        None => {
                            // literal data, multi-level categories or a ref without <f>
                            let old = dc.map(|d| {
                                if doc.local(d) == "multiLvlStrRef" {
                                    doc.child(d, "f").map(|x| doc.text(x)).unwrap_or_default()
                                } else {
                                    String::new()
                                }
                            });
                            match dc {
                                Some(d) => {
                                    let (a, b) = doc.span(d);
                                    edits.push((a, b, fresh_ref));
                                }
                                None => {
                                    let at = if doc.evs[el].kind == K::Start {
                                        doc.evs[el].end
                                    } else {
                                        return Err(Refusal::new(
                                            RefusalKind::UnsupportedStructure,
                                            "the series element is empty",
                                        )
                                        .at(loc_of(&role)));
                                    };
                                    edits.push((at, at, fresh_ref));
                                }
                            }
                            changes.push((role.clone(), old.filter(|o| !o.is_empty()), f.clone()));
                            fresh.push((role, num));
                        }
                    }
                }
                None => {
                    // insert a new role element at its schema position
                    let (role, at) = if role_default == "tx" {
                        let after = kids
                            .iter()
                            .copied()
                            .rfind(|&c| matches!(doc.local(c), "idx" | "order"));
                        let at = match after {
                            Some(a) => doc.span(a).1,
                            None => doc.evs[s].end,
                        };
                        ("tx".to_string(), at)
                    } else {
                        let v = val_el.ok_or_else(|| {
                            Refusal::new(
                                RefusalKind::UnsupportedStructure,
                                "this series has no values element, so categories cannot be placed",
                            )
                            .at(loc_of("cat"))
                        })?;
                        let role = if doc.local(v) == "yVal" {
                            "xVal"
                        } else {
                            "cat"
                        };
                        (role.to_string(), doc.evs[v].start)
                    };
                    edits.push((at, at, format!("<{p}{role}>{fresh_ref}</{p}{role}>")));
                    changes.push((role.clone(), None, f.clone()));
                    fresh.push((role, num));
                }
            }
            Ok(())
        };
        plan_role(tx_el, "tx", &name, Some(false), &mut edits)?;
        plan_role(cat_el, "cat", &categories, None, &mut edits)?;
        plan_role(val_el, "val", &values, Some(true), &mut edits)?;
        if changes.is_empty() {
            receipt.warnings.push(format!(
                "chart:{part}/series:{n} already points at the given ranges; nothing changed"
            ));
            return Ok(());
        }
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = crate::xml::Splicer::new(&xml);
        for (a, b, t) in edits {
            sp.replace(a, b, &t);
        }
        let new = sp.finish();
        for (role, num) in fresh {
            self.chart_dropped.insert(
                (part.clone(), n, role),
                Dropped {
                    num,
                    format_code: None,
                },
            );
        }
        self.chart_force.insert((part.clone(), n));
        self.commit_parts(vec![(part.clone(), new)])?;
        for (role, before, after) in changes {
            receipt.items.push(ItemChange {
                location: loc_of(&role),
                what: "chart_ref".into(),
                before: before.map(Value::from),
                after: Some(json!(after)),
                cause: Cause::Requested,
                op: Some(idx),
            });
        }
        // point counts of values and categories should agree
        if let Some(se) = self
            .wb
            .charts
            .iter()
            .find(|c| c.part == part)
            .and_then(|c| c.series.get(n))
        {
            let len = |roles: &[&str]| {
                se.refs
                    .iter()
                    .find(|(r, _)| roles.contains(&r.as_str()))
                    .and_then(|(_, f)| ref_rect(&self.wb, f))
                    .map(|(_, r)| r.cells())
            };
            if let (Some(v), Some(c)) = (len(VALUE_ROLES), len(CAT_ROLES)) {
                if v != c {
                    receipt.warnings.push(format!(
                        "chart:{part}/series:{n}: {v} value(s) but {c} categor{}{}",
                        if c == 1 { "y" } else { "ies" },
                        if allow_mismatch {
                            format!(", kept as requested ({ALLOW_MISMATCH})")
                        } else {
                            "; chart_repoint \"values\" or \"categories\" to ranges of the same length".to_string()
                        }
                    ));
                }
            }
        }
        self.sync_chart_caches(&[], &[], receipt, Some(idx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_are_built_like_excel() {
        let v = vec![Val::Num(110.0), Val::Empty, Val::Num(0.5)];
        assert_eq!(
            build_cache("c:", true, Some("0.0"), &v, ""),
            "<c:numCache><c:formatCode>0.0</c:formatCode><c:ptCount val=\"3\"/><c:pt idx=\"0\"><c:v>110</c:v></c:pt><c:pt idx=\"2\"><c:v>0.5</c:v></c:pt></c:numCache>"
        );
        let s = vec![Val::Str("Q2 & Q3".into()), Val::Num(2024.0)];
        assert_eq!(
            build_cache("", false, None, &s, ""),
            "<strCache><ptCount val=\"2\"/><pt idx=\"0\"><v>Q2 &amp; Q3</v></pt><pt idx=\"1\"><v>2024</v></pt></strCache>"
        );
    }
}
