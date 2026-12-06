//! Pivot tables: what they own, where their data comes from, and the guard
//! that keeps value edits out of their output range.

use crate::addr::{qcell, qualified, quote_sheet, Rect};
use crate::model::{PivotSource, PivotTable, Workbook};
use crate::XlsxEngine;
use lumeo_core::{FixOption, Refusal, RefusalKind};
use serde_json::{json, Value};

/// Op field that lets a value edit land inside a pivot table's range.
pub(crate) const ALLOW_FLAG: &str = "allow_pivot_overwrite";

fn cache_of<'a>(wb: &'a Workbook, t: &PivotTable) -> Option<&'a PivotSource> {
    let c = t.cache.as_ref()?;
    wb.pivots.iter().find(|p| &p.part == c)
}

/// The pivot's source as a read target (`Sheet!A1:C9`, `table:Name`,
/// `name:Name`), plus the range it covers when that is known.
pub(crate) fn source_of(wb: &Workbook, t: &PivotTable) -> Option<(String, Option<(usize, Rect)>)> {
    let p = cache_of(wb, t)?;
    match (&p.sheet, &p.reference, &p.name) {
        (Some(s), Some(r), _) => {
            let at = wb.sheet_index(s).zip(Rect::parse(r));
            Some((format!("{}!{r}", quote_sheet(s)), at))
        }
        (_, _, Some(n)) => match wb.table(n) {
            Some(tb) => Some((format!("table:{}", tb.name), Some((tb.sheet, tb.rect)))),
            None => Some((format!("name:{n}"), None)),
        },
        // a reference without a sheet is on the pivot's own sheet
        (None, Some(r), None) => Some((
            format!("{}!{r}", quote_sheet(&wb.sheets[t.sheet].name)),
            Rect::parse(r).map(|x| (t.sheet, x)),
        )),
        _ => None,
    }
}

/// The pivot table whose output range holds this cell.
pub(crate) fn pivot_at(wb: &Workbook, si: usize, r: u32, c: u32) -> Option<&PivotTable> {
    wb.pivot_list
        .iter()
        .find(|t| t.sheet == si && t.rect.contains(r, c))
}

fn label(t: &PivotTable) -> String {
    if t.name.is_empty() {
        "a pivot table".to_string()
    } else {
        format!("pivot table {}", t.name)
    }
}

/// Name, range and source of each pivot table (of those touching `within`,
/// when given), for the outline and explain.
pub(crate) fn brief_json(wb: &Workbook, within: Option<(usize, Rect)>) -> Value {
    wb.pivot_list
        .iter()
        .filter(|t| within.is_none_or(|(s, r)| s == t.sheet && r.intersects(&t.rect)))
        .map(|t| {
            let mut o =
                json!({"name": t.name, "range": qualified(&wb.sheets[t.sheet].name, &t.rect)});
            if let Some((src, _)) = source_of(wb, t) {
                o["source"] = json!(src);
            }
            o
        })
        .collect()
}

/// read("pivots") / read("pivots:Sheet").
pub(crate) fn pivots_json(e: &XlsxEngine, target: &str, only: Option<usize>) -> Value {
    let wb = &e.wb;
    let list: Vec<Value> = wb
        .pivot_list
        .iter()
        .filter(|t| only.is_none_or(|s| s == t.sheet))
        .map(|t| {
            let mut o = serde_json::Map::new();
            o.insert("name".into(), json!(t.name));
            o.insert("sheet".into(), json!(wb.sheets[t.sheet].name));
            o.insert("range".into(), json!(t.rect.a1()));
            if let Some((src, _)) = source_of(wb, t) {
                o.insert("source".into(), json!(src));
            }
            for (k, v) in [
                ("rows", &t.rows),
                ("cols", &t.cols),
                ("values", &t.values),
                ("filters", &t.filters),
            ] {
                if !v.is_empty() {
                    o.insert(k.into(), json!(v));
                }
            }
            if let Some(c) = cache_of(wb, t) {
                o.insert("cache".into(), json!(c.part));
                if c.refresh_on_load {
                    o.insert("refresh_on_load".into(), json!(true));
                }
            }
            Value::Object(o)
        })
        .collect();
    let mut out = json!({"target": target, "pivots": list});
    if !out["pivots"].as_array().is_some_and(|a| a.is_empty()) {
        out["note"] = json!(
            "a pivot's range is rebuilt from its source when Excel opens the file: edit the source cells, never the pivot's range"
        );
    }
    out
}

impl XlsxEngine {
    /// Refuse a value write inside a pivot table's output range.
    pub(crate) fn check_pivot_owned(
        &self,
        si: usize,
        r: u32,
        c: u32,
        op: &Value,
    ) -> lumeo_core::Result<()> {
        if op[ALLOW_FLAG].as_bool().unwrap_or(false) {
            return Ok(());
        }
        let wb = &self.wb;
        let Some(t) = pivot_at(wb, si, r, c) else {
            return Ok(());
        };
        let sheet = &wb.sheets[si].name;
        let src = source_of(wb, t);
        let mut why = format!(
            "{} is inside {} ({}). Excel rebuilds that range from",
            qcell(sheet, r, c),
            label(t),
            qualified(sheet, &t.rect),
        );
        match &src {
            Some((s, _)) => why.push_str(&format!(
                " {s} when the file is opened, so a value written here is lost. Remove this op; to change what the pivot shows, edit {s} (the pivot then refreshes on open)"
            )),
            None => why.push_str(
                " its source data when the file is opened, so a value written here is lost. Remove this op and change the source data instead",
            ),
        }
        let mut rf = Refusal::new(RefusalKind::ProtectedContent, why).at(qcell(sheet, r, c));
        if let Some((s, _)) = &src {
            rf.options.push(FixOption::call(
                format!("Read the pivot's source {s}"),
                json!({"tool": "read", "target": s}),
            ));
        }
        rf.options.push(FixOption::call(
            "List the pivot tables and their sources",
            json!({"tool": "read", "target": "pivots"}),
        ));
        Err(rf)
    }

    /// Receipt warning for cells written inside a pivot under the allow flag.
    pub(crate) fn pivot_write_warning(
        &self,
        si: usize,
        cells: &[(u32, u32)],
        op: &Value,
    ) -> Option<String> {
        if !op[ALLOW_FLAG].as_bool().unwrap_or(false) {
            return None;
        }
        let wb = &self.wb;
        let t = cells.iter().find_map(|(r, c)| pivot_at(wb, si, *r, *c))?;
        let n = cells
            .iter()
            .filter(|(r, c)| pivot_at(wb, si, *r, *c).is_some())
            .count();
        Some(format!(
            "{n} cell(s) inside {} ({}) were overwritten as requested ({ALLOW_FLAG}); Excel replaces them when the pivot refreshes",
            label(t),
            qualified(&wb.sheets[si].name, &t.rect)
        ))
    }
}
