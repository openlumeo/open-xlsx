//! outline / read / find / explain.

use crate::addr::{cell_name, col_letters, qcell, qualified, Rect};
use crate::compute::Shown;
use crate::deps::precedents;
use crate::model::{serial_to_iso, Cell, Val, Workbook};
use crate::read_more::{calc_note, unknown_target};
use crate::target::{detect_header, label_col, resolve_str};
use crate::verify::formula_error_codes;
use crate::XlsxEngine;
use lumeo_core::{FixOption, Refusal, RefusalKind, Result};
use serde_json::{json, Value};

fn tokens(v: &Value) -> usize {
    serde_json::to_string(v)
        .map(|s| s.len())
        .unwrap_or(0)
        .div_ceil(4)
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

/// One cell for read / explain. A formula cell the file has no saved value
/// for shows what the formula computes to, marked `"computed": true`; when it
/// cannot be computed the value is null, the type "unknown" and `"uncomputed"`
/// says why. `"formula_error"` names an error written in the formula text
/// when the value is not already that error.
pub fn cell_json(e: &XlsxEngine, sheet: usize, r: u32, c: u32, cell: &Cell) -> Value {
    let wb = &e.wb;
    let mut o = serde_json::Map::new();
    o.insert("addr".into(), json!(cell_name(r, c)));
    let shown = if cell.formula.is_some() && !cell.cached {
        Some(e.computed().get(sheet, r, c))
    } else {
        None
    };
    let value = match &shown {
        Some(Shown::Value(v)) => v,
        Some(Shown::Unknown(_)) => &Val::Empty,
        None => &cell.value,
    };
    let unknown = matches!(shown, Some(Shown::Unknown(_)));
    let is_date = matches!(value, Val::Num(_)) && wb.styles.is_date(cell.style);
    o.insert("value".into(), value.to_json());
    o.insert(
        "type".into(),
        json!(if unknown {
            "unknown"
        } else if is_date {
            "date"
        } else {
            value.type_name()
        }),
    );
    if is_date {
        if let Val::Num(n) = value {
            if let Some(iso) = serial_to_iso(*n, wb.date1904) {
                o.insert("iso".into(), json!(iso));
            }
        }
    }
    if let Some(f) = &cell.formula {
        o.insert("formula".into(), json!(format!("={f}")));
        match &shown {
            Some(Shown::Value(_)) => {
                o.insert("computed".into(), json!(true));
            }
            Some(Shown::Unknown(why)) => {
                o.insert("uncomputed".into(), json!(why));
            }
            None => {}
        }
        if let Some(code) = formula_error_codes(wb, f).first() {
            if !matches!(value, Val::Err(v) if v.eq_ignore_ascii_case(code)) {
                o.insert("formula_error".into(), json!(code));
            }
        }
    }
    if let Some(code) = wb.styles.format_code(cell.style) {
        o.insert("number_format".into(), json!(code));
    }
    Value::Object(o)
}

/// True when any of these cell objects could not be computed.
fn any_uncomputed(cells: &[Value]) -> bool {
    cells.iter().any(|c| c.get("uncomputed").is_some())
}

fn read_retarget(t: &str) -> Option<FixOption> {
    Some(FixOption::call(
        format!("Read {t}"),
        json!({"tool": "read", "target": t}),
    ))
}

#[derive(Clone, Copy)]
struct Level {
    sample_rows: usize,
    sample_cols: usize,
    headers: usize,
    series: bool,
    names: usize,
    table_cols: usize,
    /// Validation / conditional-format ranges listed per sheet.
    ranges: usize,
    /// Detected blocks listed per sheet, and fields shown per block.
    blocks: usize,
    block_fields: usize,
    minimal: bool,
}

fn build_outline(e: &XlsxEngine, lv: Level, det: Option<&crate::blocks::Detection>) -> Value {
    let wb = &e.wb;
    let mut sheets = vec![];
    for (si, s) in wb.sheets.iter().enumerate() {
        let sd = &s.data;
        let used = sd.used();
        let mut o = serde_json::Map::new();
        o.insert("name".into(), json!(s.name));
        if s.state != "visible" {
            o.insert("state".into(), json!(s.state));
        }
        if !s.is_worksheet {
            o.insert("kind".into(), json!("chartsheet"));
            sheets.push(Value::Object(o));
            continue;
        }
        o.insert("used_range".into(), json!(used.map(|u| u.a1())));
        let formulas = sd.cells.values().filter(|c| c.formula.is_some()).count();
        o.insert("formulas".into(), json!(formulas));
        if lv.minimal {
            sheets.push(Value::Object(o));
            continue;
        }
        if let Some(u) = used {
            o.insert("rows".into(), json!(u.rows()));
            o.insert("cols".into(), json!(u.cols()));
            if let Some((hr, labels)) = detect_header(sd, u) {
                o.insert("header_row".into(), json!(hr));
                let hl: Vec<String> = labels
                    .iter()
                    .take(lv.headers)
                    .map(|(c, l)| format!("{}:{}", col_letters(*c), trunc(l, 24)))
                    .collect();
                o.insert("headers".into(), json!(hl));
                if labels.len() > lv.headers {
                    o.insert("headers_more".into(), json!(labels.len() - lv.headers));
                }
                if let Some(lc) = label_col(sd, u, hr) {
                    o.insert("label_col".into(), json!(col_letters(lc)));
                }
            }
            if lv.sample_rows > 0 {
                let mut rows = vec![];
                for r in u.r1..(u.r1 + lv.sample_rows as u32).min(u.r2 + 1) {
                    let mut row = vec![];
                    for c in u.c1..(u.c1 + lv.sample_cols as u32).min(u.c2 + 1) {
                        // a formula without a saved value shows its text,
                        // never an empty cell (read computes it)
                        let unsaved = sd
                            .get(r, c)
                            .filter(|x| !x.cached)
                            .and_then(|x| x.formula.as_ref());
                        row.push(match (unsaved, sd.val(r, c)) {
                            (Some(f), _) => json!(trunc(&format!("={f}"), 20)),
                            (None, Val::Str(s)) => json!(trunc(s, 20)),
                            (None, other) => other.to_json(),
                        });
                    }
                    rows.push(Value::Array(row));
                }
                o.insert(
                    "sample".into(),
                    json!({"from": cell_name(u.r1, u.c1), "rows": rows}),
                );
            }
        }
        if !sd.merged.is_empty() {
            o.insert("merged".into(), json!(sd.merged.len()));
        }
        let ranges = |v: Vec<String>| -> Value {
            let mut l: Vec<Value> = v
                .iter()
                .take(lv.ranges)
                .map(|s| json!(trunc(s, 40)))
                .collect();
            if v.len() > lv.ranges {
                l.push(json!(format!("+{} more", v.len() - lv.ranges)));
            }
            Value::Array(l)
        };
        if !sd.validations.is_empty() {
            o.insert("validations".into(), json!(sd.validations.len()));
            if lv.ranges > 0 {
                let v = sd
                    .validations
                    .iter()
                    .map(|v| crate::addr::fmt_sqref(&v.sqref))
                    .collect();
                o.insert("validation_ranges".into(), ranges(v));
            }
        }
        if !sd.cond_fmts.is_empty() {
            o.insert("conditional_formats".into(), json!(sd.cond_fmts.len()));
            if lv.ranges > 0 {
                let v = sd
                    .cond_fmts
                    .iter()
                    .map(|v| crate::addr::fmt_sqref(&v.sqref))
                    .collect();
                o.insert("conditional_format_ranges".into(), ranges(v));
            }
        }
        if sd.protection.is_some() {
            o.insert("protected".into(), json!(true));
        }
        let tnames: Vec<&str> = wb
            .tables
            .iter()
            .filter(|t| t.sheet == si)
            .map(|t| t.name.as_str())
            .collect();
        if !tnames.is_empty() {
            o.insert("tables".into(), json!(tnames));
        }
        if let Some(det) = det {
            let (blocks, ambiguous) =
                crate::blocks::outline_json(det, si, lv.blocks, lv.block_fields);
            if let Some(b) = blocks {
                o.insert("blocks".into(), b);
            }
            if let Some(a) = ambiguous {
                o.insert("ambiguous".into(), a);
            }
        }
        sheets.push(Value::Object(o));
    }
    let mut out = serde_json::Map::new();
    out.insert("format".into(), json!("xlsx"));
    out.insert("sheets".into(), Value::Array(sheets));
    if !wb.tables.is_empty() {
        let tables: Vec<Value> = wb
            .tables
            .iter()
            .map(|t| {
                if lv.minimal {
                    json!({"name": t.name, "ref": qualified(&wb.sheets[t.sheet].name, &t.rect)})
                } else {
                    let cols: Vec<&str> = t.columns.iter().take(lv.table_cols).map(|c| c.name.as_str()).collect();
                    let mut o = json!({"name": t.name, "ref": qualified(&wb.sheets[t.sheet].name, &t.rect), "columns": cols});
                    if t.columns.len() > lv.table_cols {
                        o["columns_more"] = json!(t.columns.len() - lv.table_cols);
                    }
                    let calc: Vec<&str> = t.columns.iter().filter(|c| c.calc.is_some()).map(|c| c.name.as_str()).collect();
                    if !calc.is_empty() {
                        o["calculated"] = json!(calc);
                    }
                    if t.totals_rows > 0 {
                        o["totals_row"] = json!(true);
                    }
                    o
                }
            })
            .collect();
        out.insert("tables".into(), Value::Array(tables));
    }
    let names: Vec<&crate::model::DefinedName> = wb.names.iter().filter(|n| !n.hidden).collect();
    if !names.is_empty() {
        if lv.minimal {
            out.insert("names_count".into(), json!(names.len()));
        } else {
            let list: Vec<Value> = names
                .iter()
                .take(lv.names)
                .map(|n| {
                    let mut o = json!({"name": n.name, "refers_to": trunc(&n.formula, 60)});
                    if let Some(l) = n.local_sheet.and_then(|l| wb.sheets.get(l)) {
                        o["scope"] = json!(l.name);
                    }
                    o
                })
                .collect();
            out.insert("names".into(), Value::Array(list));
            if names.len() > lv.names {
                out.insert("names_more".into(), json!(names.len() - lv.names));
            }
        }
    }
    if !wb.charts.is_empty() {
        if lv.minimal {
            out.insert("charts_count".into(), json!(wb.charts.len()));
        } else {
            let charts: Vec<Value> = wb
                .charts
                .iter()
                .map(|c| {
                    let mut o = json!({"part": c.part});
                    if let Some(s) = c.sheet {
                        o["sheet"] = json!(wb.sheets[s].name);
                    }
                    if let Some(t) = &c.title {
                        o["title"] = json!(trunc(t, 40));
                    }
                    if lv.series {
                        let series: Vec<Value> = c
                            .series
                            .iter()
                            .map(|s| {
                                let mut m = serde_json::Map::new();
                                for (role, f) in &s.refs {
                                    m.insert(role.clone(), json!(f));
                                }
                                Value::Object(m)
                            })
                            .collect();
                        o["series"] = Value::Array(series);
                    } else {
                        o["series_count"] = json!(c.series.len());
                    }
                    o
                })
                .collect();
            out.insert("charts".into(), Value::Array(charts));
        }
    }
    if !wb.pivot_list.is_empty() {
        if lv.minimal || !lv.series {
            out.insert("pivots_count".into(), json!(wb.pivot_list.len()));
        } else {
            out.insert("pivots".into(), crate::pivots::brief_json(wb, None));
        }
    }
    let pics = crate::images::pictures(e).unwrap_or_default();
    if !pics.is_empty() {
        if lv.minimal || !lv.series {
            out.insert("images_count".into(), json!(pics.len()));
        } else {
            let list: Vec<Value> = pics
                .iter()
                .map(|p| {
                    let mut v = p.to_json(&wb.sheets[p.sheet].name, false);
                    v["name"] = json!(trunc(&p.name, 40));
                    v
                })
                .collect();
            out.insert("images".into(), Value::Array(list));
        }
    }
    if !e.stale.is_empty() {
        out.insert("stale_formula_cells".into(), json!(e.stale.len()));
    }
    Value::Object(out)
}

/// Every target form `read` accepts, for refusals.
pub(crate) fn read_targets() -> String {
    format!(
        "Sheet1!B4, 'Q3 Model'!B4:D9, Sheet1, table:Name[/col:X][/row:Y], name:Name, names, tables, validations, conditional_formats, charts, chart:<n>, images, pivots, errors, styles:<range>{}, parts, part:<name> (most listings take :Sheet)",
        if crate::blocks::enabled() {
            ", blocks"
        } else {
            ""
        }
    )
}

/// `chart1`, `chart:1`, `chart:<part>` or `chart:<title>`: what follows
/// "chart" when the target names one chart.
fn one_chart(t: &str) -> Option<&str> {
    let lower = t.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("chart:") {
        return Some(t[t.len() - rest.len()..].trim());
    }
    let digits = lower.strip_prefix("chart")?;
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
        .then(|| &t[t.len() - digits.len()..])
}

/// Indexes of the charts a `one_chart` selector names.
fn pick_charts(wb: &Workbook, sel: &str) -> Vec<usize> {
    let sel = sel.trim_start_matches('/');
    let by = |f: &dyn Fn(&crate::model::ChartInfo) -> bool| -> Vec<usize> {
        (0..wb.charts.len()).filter(|&i| f(&wb.charts[i])).collect()
    };
    let hit = by(&|c| c.part.eq_ignore_ascii_case(sel));
    if !hit.is_empty() {
        return hit;
    }
    if let Ok(n) = sel.parse::<usize>() {
        // the number in the part name (chart1.xml), else the n-th chart
        let file = format!("/chart{n}.xml");
        let hit = by(&|c| c.part.to_ascii_lowercase().ends_with(&file));
        if !hit.is_empty() {
            return hit;
        }
        return if n >= 1 && n <= wb.charts.len() {
            vec![n - 1]
        } else {
            vec![]
        };
    }
    by(&|c| {
        c.title
            .as_deref()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case(sel.trim()))
    })
}

fn validation_json(wb: &Workbook, si: usize, v: &crate::model::Validation) -> Value {
    let mut o = json!({"sheet": wb.sheets[si].name, "applies_to": crate::addr::fmt_sqref(&v.sqref), "type": v.kind});
    if let Some(x) = &v.operator {
        o["operator"] = json!(x);
    }
    if let Some(x) = &v.formula1 {
        o["formula1"] = json!(x);
    }
    if let Some(x) = &v.formula2 {
        o["formula2"] = json!(x);
    }
    if v.x14 {
        o["x14"] = json!(true);
    }
    o
}

fn cond_fmt_json(wb: &Workbook, si: usize, v: &crate::model::CondFmt) -> Value {
    let mut o = json!({"sheet": wb.sheets[si].name, "applies_to": crate::addr::fmt_sqref(&v.sqref), "rules": v.rule_types});
    if !v.formulas.is_empty() {
        o["formulas"] = json!(v.formulas);
    }
    if v.x14 {
        o["x14"] = json!(true);
    }
    o
}

/// read("images"), read("images:Sheet"), read("charts"), read("chart:xl/charts/chart1.xml"),
/// read("names"), read("validations[:Sheet]"), read("conditional_formats[:Sheet]").
fn read_objects(
    e: &XlsxEngine,
    target: &str,
    offset: usize,
    limit: usize,
) -> Result<Option<Value>> {
    let wb = &e.wb;
    let t = target.trim();
    // a sheet called "Pivot", "Errors" or "Charts" is read as that sheet
    // ("pivots:", "errors:" still give the listing)
    if wb.sheet_index(t.trim_matches('\'')).is_some() {
        return Ok(None);
    }
    let sheet_filter = |rest: &str| -> Result<Option<usize>> {
        let rest = rest.trim();
        if rest.is_empty() {
            return Ok(None);
        }
        let name = rest.trim_matches('\'').replace("''", "'");
        wb.sheet_index(&name).map(Some).ok_or_else(|| {
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no sheet named '{name}'. Sheets: {}",
                    wb.sheet_names().join(", ")
                ),
            )
            .at(target.to_string());
            for c in crate::addr::closest(&name, wb.sheet_names(), 3) {
                let kind = t.split(':').next().unwrap_or("images");
                r.options.push(FixOption::call(
                    format!("Read {kind}:{c}"),
                    json!({"tool": "read", "target": format!("{kind}:{c}")}),
                ));
            }
            r
        })
    };
    let lower = t.to_ascii_lowercase();
    if crate::blocks::enabled() && (lower == "blocks" || lower.starts_with("blocks:")) {
        let only = sheet_filter(t.get(7..).unwrap_or(""))?;
        let det = crate::blocks::detect(e, only);
        return Ok(Some(crate::blocks::detail_json(&det, wb, t)));
    }
    // `kind` or `kind:Sheet` for any of the spellings in `kinds`
    let listing = |kinds: &[&str]| -> Option<&str> {
        kinds.iter().find_map(|k| {
            if lower == *k {
                Some("")
            } else if lower.starts_with(&format!("{k}:")) {
                Some(&t[k.len() + 1..])
            } else {
                None
            }
        })
    };
    if let Some(rest) = listing(&["pivots", "pivot_tables", "pivot"]) {
        let only = match rest.trim() {
            "" | "all" => None,
            _ => sheet_filter(rest)?,
        };
        return Ok(Some(crate::pivots::pivots_json(e, t, only)));
    }
    if let Some(rest) = listing(&["errors", "formula_errors"]) {
        let only = sheet_filter(rest)?;
        return Ok(Some(crate::read_more::errors_json(
            e, t, only, offset, limit,
        )));
    }
    if let Some(rest) = listing(&["styles", "style", "formats"]) {
        return crate::read_more::styles_json(e, t, rest, offset, limit).map(Some);
    }
    if lower == "tables" {
        return Ok(Some(crate::read_more::tables_json(wb, t)));
    }
    if lower == "parts" {
        return Ok(Some(crate::read_more::parts_json(e, t, offset, limit)));
    }
    if lower.starts_with("part:") {
        return crate::read_more::part_json(e, t, &t[5..], offset, limit).map(Some);
    }
    if lower == "names" || lower == "defined_names" {
        let list: Vec<Value> = wb
            .names
            .iter()
            .map(|n| {
                let mut o = json!({"name": n.name, "refers_to": n.formula});
                if let Some(l) = n.local_sheet.and_then(|l| wb.sheets.get(l)) {
                    o["scope"] = json!(l.name);
                }
                if n.hidden {
                    o["hidden"] = json!(true);
                }
                if n.name.starts_with("_xlnm.") {
                    o["builtin"] = json!(true);
                }
                o
            })
            .collect();
        return Ok(Some(json!({"target": t, "names": list})));
    }
    for (prefixes, key) in [
        (&["validations", "data_validations"][..], "validations"),
        (
            &["conditional_formats", "conditional_formatting"][..],
            "conditional_formats",
        ),
    ] {
        let Some(rest) = prefixes.iter().find_map(|p| {
            if lower == *p {
                Some("")
            } else if lower.starts_with(&format!("{p}:")) {
                Some(&t[p.len() + 1..])
            } else {
                None
            }
        }) else {
            continue;
        };
        let only = sheet_filter(rest)?;
        let mut list = vec![];
        for (si, s) in wb.sheets.iter().enumerate() {
            if only.is_some_and(|o| o != si) {
                continue;
            }
            if key == "validations" {
                list.extend(
                    s.data
                        .validations
                        .iter()
                        .map(|v| validation_json(wb, si, v)),
                );
            } else {
                list.extend(s.data.cond_fmts.iter().map(|v| cond_fmt_json(wb, si, v)));
            }
        }
        let op = if key == "validations" {
            "set_validation_range"
        } else {
            "set_conditional_format_range"
        };
        return Ok(Some(json!({
            "target": t,
            key: list,
            "hint": format!("change a range with {op} {{sheet, from: <applies_to>, to}}")
        })));
    }
    if lower == "images" || lower.starts_with("images:") {
        let only = sheet_filter(t.get(7..).unwrap_or(""))?;
        let pics = crate::images::pictures(e)?;
        let list: Vec<Value> = pics
            .iter()
            .filter(|p| only.is_none_or(|s| s == p.sheet))
            .map(|p| p.to_json(&wb.sheets[p.sheet].name, true))
            .collect();
        return Ok(Some(json!({"target": t, "images": list})));
    }
    let chart_part = one_chart(t);
    if lower == "charts" || lower.starts_with("charts:") || chart_part.is_some() {
        let only = match chart_part {
            Some(_) => None,
            None => sheet_filter(t.get(7..).unwrap_or(""))?,
        };
        let picked = chart_part.map(|p| pick_charts(wb, p));
        let mut list = vec![];
        for (ci, c) in wb.charts.iter().enumerate() {
            if picked.as_ref().is_some_and(|p| !p.contains(&ci)) {
                continue;
            }
            if only.is_some() && c.sheet != only {
                continue;
            }
            let xml = e.pkg.part_str(&c.part)?;
            let mut o =
                json!({"part": c.part, "series": crate::charts::series_details(wb, &c.part, &xml)});
            if let Some(s) = c.sheet {
                o["sheet"] = json!(wb.sheets[s].name);
            }
            if let Some(ti) = &c.title {
                o["title"] = json!(ti);
            }
            list.push(o);
        }
        if let (Some(p), true) = (chart_part, list.is_empty()) {
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                if wb.charts.is_empty() {
                    format!("no chart '{p}': this workbook has no charts")
                } else {
                    format!(
                        "no chart '{p}'. Charts: {}",
                        wb.charts
                            .iter()
                            .map(|c| c.part.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                },
            )
            .at(target.to_string());
            for c in wb.charts.iter().take(5) {
                r.options.push(FixOption::call(
                    format!("Read chart:{}", c.part),
                    json!({"tool": "read", "target": format!("chart:{}", c.part)}),
                ));
            }
            return Err(r);
        }
        return Ok(Some(json!({"target": t, "charts": list})));
    }
    Ok(None)
}

pub fn outline(e: &XlsxEngine, budget: usize) -> Result<Value> {
    let levels = [
        Level {
            sample_rows: 3,
            sample_cols: 4,
            headers: 20,
            series: true,
            names: 50,
            table_cols: 30,
            ranges: 8,
            blocks: 8,
            block_fields: 12,
            minimal: false,
        },
        Level {
            sample_rows: 2,
            sample_cols: 3,
            headers: 8,
            series: true,
            names: 20,
            table_cols: 12,
            ranges: 4,
            blocks: 4,
            block_fields: 6,
            minimal: false,
        },
        Level {
            sample_rows: 0,
            sample_cols: 0,
            headers: 5,
            series: false,
            names: 10,
            table_cols: 6,
            ranges: 0,
            blocks: 2,
            block_fields: 0,
            minimal: false,
        },
        Level {
            sample_rows: 0,
            sample_cols: 0,
            headers: 0,
            series: false,
            names: 0,
            table_cols: 0,
            ranges: 0,
            blocks: 0,
            block_fields: 0,
            minimal: true,
        },
    ];
    let hint = "outline was truncated to fit the budget; call read(\"<Sheet>\", 0, 50), read(\"table:<Name>\"), read(\"names\"), read(\"validations:<Sheet>\") or read(\"conditional_formats:<Sheet>\") to drill down, explain(\"Sheet!A1\") for formulas, or call outline with a bigger budget";
    let det = if crate::blocks::enabled() {
        Some(crate::blocks::detect(e, None))
    } else {
        None
    };
    for (k, lv) in levels.iter().enumerate() {
        let mut v = build_outline(e, *lv, det.as_ref());
        if k > 0 {
            v["truncated"] = json!(true);
            v["hint"] = json!(hint);
        }
        if tokens(&v) <= budget {
            return Ok(v);
        }
    }
    // last resort: sheet names only, as many as fit
    let names: Vec<String> = e.wb.sheets.iter().map(|s| s.name.clone()).collect();
    let mut keep = names.len();
    loop {
        let v = json!({
            "format": "xlsx",
            "sheet_count": names.len(),
            "sheets": names[..keep],
            "truncated": true,
            "hint": "budget too small; call outline with a bigger budget or read(\"<Sheet>\")",
        });
        if tokens(&v) <= budget || keep == 0 {
            if tokens(&v) <= budget {
                return Ok(v);
            }
            let tiny = json!({"truncated": true, "hint": "read(\"Sheet\")"});
            return Ok(tiny);
        }
        keep -= 1;
    }
}

/// `sheet:Name` and `sheet:Name!A1:D9` are the plain sheet targets.
fn strip_sheet_alias(target: &str) -> &str {
    let t = target.trim();
    match t.get(..6) {
        Some(p) if p.eq_ignore_ascii_case("sheet:") && !t[6..].trim().is_empty() => t[6..].trim(),
        _ => target,
    }
}

pub fn read(e: &XlsxEngine, target: &str, offset: usize, limit: usize) -> Result<Value> {
    let asked = target;
    let target = strip_sheet_alias(target);
    if let Some(v) = read_objects(e, target, offset, limit)? {
        return Ok(v);
    }
    let wb = &e.wb;
    let res = match resolve_str(wb, target, &read_retarget) {
        Ok(r) => r,
        // neither cells nor a listing: say what can be read instead
        Err(r)
            if r.kind == RefusalKind::TargetNotFound && {
                let t = target.trim();
                !t.contains('!') && !t.starts_with("table:") && !t.starts_with("name:")
            } =>
        {
            return Err(unknown_target(e, asked))
        }
        Err(r) => return Err(r),
    };
    let s = &wb.sheets[res.sheet];
    let sd = &s.data;
    let limit = if limit == 0 { 50 } else { limit.min(10_000) };
    let mut rect = res.rect;
    if let Some(u) = sd.used() {
        // clamp huge ranges (A:A, 1:1, whole sheet) to data
        rect = Rect::new(
            rect.r1.max(1),
            rect.c1,
            rect.r2.min(u.r2.max(rect.r1)),
            rect.c2.min(u.c2.max(rect.c1)),
        );
    }
    let mut rows: Vec<Value> = vec![];
    let mut total = 0usize;
    let mut uncomputed = false;
    // (row, its cells, row is on the requested page). Only cells on the page
    // are built, so only they can trigger a calculation.
    let mut cur: Option<(u32, Vec<Value>, bool)> = None;
    let mut flush = |cur: &mut Option<(u32, Vec<Value>, bool)>, rows: &mut Vec<Value>| {
        if let Some((r, cells, true)) = cur.take() {
            uncomputed |= any_uncomputed(&cells);
            rows.push(json!({"row": r, "cells": cells}));
        }
    };
    for (&(r, c), cell) in sd.cells.range((rect.r1, 0)..=(rect.r2, u32::MAX)) {
        if c < rect.c1 || c > rect.c2 {
            continue;
        }
        if cell.value == Val::Empty && cell.formula.is_none() {
            continue;
        }
        if cur.as_ref().map(|x| x.0) != Some(r) {
            flush(&mut cur, &mut rows);
            let on_page = total >= offset && rows.len() < limit;
            total += 1;
            cur = Some((r, vec![], on_page));
        }
        if let Some((_, cells, true)) = cur.as_mut() {
            cells.push(cell_json(e, res.sheet, r, c, cell));
        }
    }
    flush(&mut cur, &mut rows);
    let next = if offset + rows.len() < total {
        Some(offset + rows.len())
    } else {
        None
    };
    let mut out = json!({
        "target": target,
        "sheet": s.name,
        "range": res.rect.a1(),
        "total_rows": total,
        "offset": offset,
        "returned_rows": rows.len(),
        "next_offset": next,
        "rows": rows,
    });
    if let Some(t) = res.table.as_ref().and_then(|t| wb.table(t)) {
        out["table"] = json!(t.name);
        out["columns"] = json!(t.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>());
    }
    if let (true, Some(why)) = (uncomputed, calc_note(e)) {
        out["calc_note"] = json!(why);
    }
    Ok(out)
}

pub fn find(e: &XlsxEngine, query: &str, options: &Value) -> Result<Value> {
    let wb = &e.wb;
    let scope = options.get("in").and_then(|v| v.as_str()).unwrap_or("both");
    if !matches!(scope, "values" | "formulas" | "both") {
        return Err(Refusal::new(
            RefusalKind::InvalidOp,
            "options.in must be \"values\", \"formulas\" or \"both\"",
        )
        .with_option(FixOption::call(
            "Search both",
            json!({"tool":"find","query": query,"options":{"in":"both"}}),
        )));
    }
    let use_regex = options
        .get("regex")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let limit = options
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .clamp(1, 5000) as usize;
    let sheet_filter = options.get("sheet").and_then(|v| v.as_str());
    for k in options
        .as_object()
        .map(|o| o.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
    {
        if !matches!(
            k.as_str(),
            "in" | "regex" | "sheet" | "limit" | "case_sensitive"
        ) {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!(
                    "unknown find option '{k}'; options are in, regex, sheet, limit, case_sensitive"
                ),
            ));
        }
    }
    let sheets: Vec<usize> = match sheet_filter {
        Some(sn) => vec![wb.sheet_index(sn).ok_or_else(|| {
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!("there is no sheet named '{sn}'"),
            )
            .at(sn);
            for c in crate::addr::closest(sn, wb.sheet_names(), 3) {
                let mut o = options.clone();
                o["sheet"] = json!(c);
                r.options.push(FixOption::call(
                    format!("Search sheet {c}"),
                    json!({"tool":"find","query":query,"options":o}),
                ));
            }
            r
        })?],
        None => (0..wb.sheets.len()).collect(),
    };
    let re = if use_regex {
        Some(regex::Regex::new(query).map_err(|err| {
            Refusal::new(RefusalKind::InvalidOp, format!("invalid regex: {err}")).with_option(
                FixOption::call(
                    "Search as plain text",
                    json!({"tool":"find","query":query,"options":{"in":scope}}),
                ),
            )
        })?)
    } else {
        None
    };
    let q = query.to_lowercase();
    let case_sensitive = options
        .get("case_sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let hit = |text: &str| -> Option<(usize, usize)> {
        match &re {
            Some(re) => re.find(text).map(|m| (m.start(), m.end())),
            None if case_sensitive => text.find(query).map(|i| (i, i + query.len())),
            None => {
                let lower = text.to_lowercase();
                // byte offsets may differ after lowercasing non-ASCII; fall back to 0
                lower.find(&q).map(|i| {
                    if lower.len() == text.len() {
                        (i, i + q.len())
                    } else {
                        (0, 0)
                    }
                })
            }
        }
    };
    let snippet = |text: &str, (a, b): (usize, usize)| -> String {
        let start = text[..a.min(text.len())]
            .char_indices()
            .rev()
            .nth(30)
            .map(|x| x.0)
            .unwrap_or(0);
        let end = text[b.min(text.len())..]
            .char_indices()
            .nth(30)
            .map(|x| x.0 + b)
            .unwrap_or(text.len());
        let mut s = String::new();
        if start > 0 {
            s.push('…');
        }
        s.push_str(&text[start..end]);
        if end < text.len() {
            s.push('…');
        }
        s
    };
    let mut matches = vec![];
    let mut count = 0usize;
    for si in sheets {
        let s = &wb.sheets[si];
        for (&(r, c), cell) in &s.data.cells {
            let mut found: Option<(&str, String)> = None;
            if scope != "formulas" {
                let text = cell.value.display();
                if let Some(m) = hit(&text) {
                    found = Some(("value", snippet(&text, m)));
                }
            }
            if found.is_none() && scope != "values" {
                if let Some(f) = &cell.formula {
                    let text = format!("={f}");
                    if let Some(m) = hit(&text) {
                        found = Some(("formula", snippet(&text, m)));
                    }
                }
            }
            if let Some((kind, snip)) = found {
                count += 1;
                if matches.len() < limit {
                    let mut m = json!({"addr": qcell(&s.name, r, c), "in": kind, "snippet": snip, "value": cell.value.to_json()});
                    // a formula without a saved value: show what it computes to
                    if cell.formula.is_some() && !cell.cached {
                        match e.computed().get(si, r, c) {
                            Shown::Value(v) => {
                                m["value"] = v.to_json();
                                m["computed"] = json!(true);
                            }
                            Shown::Unknown(why) => m["uncomputed"] = json!(why),
                        }
                    }
                    matches.push(m);
                }
            }
        }
    }
    Ok(json!({"query": query, "count": count, "matches": matches, "truncated": count > limit}))
}

pub fn explain(e: &XlsxEngine, target: &str) -> Result<Value> {
    let wb = &e.wb;
    let target = strip_sheet_alias(target);
    let res = resolve_str(wb, target, &read_retarget)?;
    let s = &wb.sheets[res.sheet];
    let sd = &s.data;
    let g = e.graph();
    let rect = res.rect;
    let mut out = serde_json::Map::new();
    out.insert("target".into(), json!(target));
    out.insert("range".into(), json!(qualified(&s.name, &rect)));
    if let Some(n) = target.trim().strip_prefix("name:") {
        if let Some(d) = wb.name(n, None) {
            out.insert(
                "defined_name".into(),
                json!({"name": d.name, "refers_to": d.formula}),
            );
        }
    }
    if let Some(t) = &res.table {
        out.insert("table".into(), json!(t));
    }
    if rect.is_cell() {
        let (r, c) = (rect.r1, rect.c1);
        match sd.get(r, c) {
            Some(cell) => {
                let cj = cell_json(e, res.sheet, r, c, cell);
                if let (true, Some(why)) = (cj.get("uncomputed").is_some(), calc_note(e)) {
                    out.insert("calc_note".into(), json!(why));
                }
                out.insert("cell".into(), cj);
                if let Some(f) = &cell.formula {
                    let p = precedents(wb, Some(res.sheet), r, c, f);
                    let mut precs = vec![];
                    for (ps, area) in p.areas.iter().take(30) {
                        let psd = wb.data(*ps);
                        let mut vals = vec![];
                        let mut n = 0;
                        for (&(rr, cc), pc) in psd.cells.range((area.r1, 0)..=(area.r2, u32::MAX)) {
                            if cc < area.c1
                                || cc > area.c2
                                || (pc.value == Val::Empty && pc.formula.is_none())
                            {
                                continue;
                            }
                            n += 1;
                            if vals.len() < 12 {
                                let mut v =
                                    json!({"addr": cell_name(rr, cc), "value": pc.value.to_json()});
                                if pc.formula.is_some() && !pc.cached {
                                    match e.computed().get(*ps, rr, cc) {
                                        Shown::Value(x) => {
                                            v["value"] = x.to_json();
                                            v["computed"] = json!(true);
                                        }
                                        Shown::Unknown(why) => v["uncomputed"] = json!(why),
                                    }
                                }
                                vals.push(v);
                            }
                        }
                        precs.push(json!({"range": qualified(&wb.sheets[*ps].name, area), "nonempty_cells": n, "values": vals}));
                    }
                    out.insert("precedents".into(), Value::Array(precs));
                    if !p.names.is_empty() {
                        out.insert("names_used".into(), json!(p.names));
                    }
                    if !p.tables.is_empty() {
                        out.insert("tables_used".into(), json!(p.tables));
                    }
                    if !p.dynamic.is_empty() {
                        out.insert("unresolved".into(), json!(p.dynamic));
                    }
                }
            }
            None => {
                out.insert(
                    "cell".into(),
                    json!({"addr": cell_name(r, c), "value": null, "type": "empty"}),
                );
            }
        }
        if let Some(m) = sd.merged_at(r, c) {
            out.insert("merged".into(), json!(m.a1()));
        }
    } else {
        let formulas = sd
            .cells
            .range((rect.r1, 0)..=(rect.r2, u32::MAX))
            .filter(|((_, cc), x)| *cc >= rect.c1 && *cc <= rect.c2 && x.formula.is_some())
            .count();
        out.insert("formulas_inside".into(), json!(formulas));
    }
    // dependents
    let direct: Vec<String> = g
        .direct_dependents(res.sheet, &rect)
        .into_iter()
        .map(|id| {
            let n = &g.nodes[id];
            qcell(&wb.sheets[n.sheet].name, n.row, n.col)
        })
        .collect();
    let (all, _) = g.dependents(&[(res.sheet, rect)]);
    let all_list: Vec<String> = all
        .iter()
        .take(50)
        .map(|id| {
            let n = &g.nodes[*id];
            qcell(&wb.sheets[n.sheet].name, n.row, n.col)
        })
        .collect();
    out.insert("dependents".into(), json!({"direct": direct, "transitive_count": all.len(), "transitive": all_list, "capped": all.len() > 50}));
    // validations, conditional formats, names, charts touching the range
    let vals: Vec<Value> = sd
        .validations
        .iter()
        .filter(|v| v.sqref.iter().any(|q| q.intersects(&rect)))
        .map(|v| json!({"type": v.kind, "operator": v.operator, "formula1": v.formula1, "formula2": v.formula2, "applies_to": crate::addr::fmt_sqref(&v.sqref), "x14": v.x14}))
        .collect();
    if !vals.is_empty() {
        out.insert("validation".into(), Value::Array(vals));
    }
    let cfs: Vec<Value> = sd
        .cond_fmts
        .iter()
        .filter(|v| v.sqref.iter().any(|q| q.intersects(&rect)))
        .map(|v| json!({"rules": v.rule_types, "formulas": v.formulas, "applies_to": crate::addr::fmt_sqref(&v.sqref)}))
        .collect();
    if !cfs.is_empty() {
        out.insert("conditional_formats".into(), Value::Array(cfs));
    }
    let mut names = vec![];
    for d in &wb.names {
        let p = precedents(wb, d.local_sheet, 1, 1, &d.formula);
        if p.areas
            .iter()
            .any(|(ps, a)| *ps == res.sheet && a.intersects(&rect))
        {
            names.push(json!({"name": d.name, "refers_to": d.formula}));
        }
    }
    if !names.is_empty() {
        out.insert("in_names".into(), Value::Array(names));
    }
    let mut charts = vec![];
    for ch in &wb.charts {
        for se in &ch.series {
            for (role, f) in &se.refs {
                let p = precedents(wb, None, 1, 1, f);
                if p.areas
                    .iter()
                    .any(|(ps, a)| *ps == res.sheet && a.intersects(&rect))
                {
                    charts.push(json!({"chart": ch.title.clone().unwrap_or(ch.part.clone()), "series": se.index, "role": role, "ref": f}));
                }
            }
        }
    }
    if !charts.is_empty() {
        out.insert("in_charts".into(), Value::Array(charts));
    }
    let pivots = crate::pivots::brief_json(wb, Some((res.sheet, rect)));
    if pivots.as_array().is_some_and(|a| !a.is_empty()) {
        out.insert("in_pivots".into(), pivots);
    }
    Ok(Value::Object(out))
}
