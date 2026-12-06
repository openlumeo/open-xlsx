//! Target addressing: A1 refs, whole sheets, `table:`, `name:` and semantic
//! `{sheet,row,col}` targets, with refusals that carry ready-to-run options.

use crate::addr::{closest, col_letters, qualified, quote_sheet, Rect};
use crate::formula::{tokenize, TokKind};
use crate::model::{SheetData, TableInfo, Val, Workbook};
use crate::refmap::split_qualified;
use lumeo_core::{FixOption, Refusal, RefusalKind, Result};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct Resolved {
    pub sheet: usize,
    pub rect: Rect,
    /// Table this target came from, if any.
    pub table: Option<String>,
    pub whole_sheet: bool,
}

/// How to build a ready-to-run op from an alternative target string.
pub type Retarget<'a> = &'a dyn Fn(&str) -> Option<FixOption>;

fn opts(cands: &[String], retarget: Retarget, why_label: &str) -> Vec<FixOption> {
    cands
        .iter()
        .filter_map(|c| {
            retarget(c).map(|mut o| {
                if o.label.is_empty() {
                    o.label = format!("{why_label} {c}");
                }
                o
            })
        })
        .collect()
}

fn sheet_not_found(
    wb: &Workbook,
    name: &str,
    rest: &str,
    raw: &str,
    retarget: Retarget,
) -> Refusal {
    let cands = closest(name, wb.sheet_names(), 3);
    let alts: Vec<String> = cands
        .iter()
        .map(|s| {
            if rest.is_empty() {
                s.clone()
            } else {
                format!("{}!{rest}", quote_sheet(s))
            }
        })
        .collect();
    let mut r = Refusal::new(
        RefusalKind::TargetNotFound,
        format!(
            "there is no sheet named '{name}'. Sheets in this workbook: {}",
            wb.sheet_names().join(", ")
        ),
    )
    .at(raw);
    r.options = opts(&alts, retarget, "Use");
    r
}

pub fn detect_header(sd: &SheetData, used: Rect) -> Option<(u32, Vec<(u32, String)>)> {
    let last = used.r2.min(used.r1 + 9);
    for r in used.r1..=last {
        let mut strings = vec![];
        let mut nonempty = 0;
        for c in used.c1..=used.c2 {
            let v = sd.val(r, c);
            if *v != Val::Empty {
                nonempty += 1;
            }
            if let Val::Str(s) = v {
                if sd.get(r, c).is_some_and(|x| x.formula.is_none()) && !s.trim().is_empty() {
                    strings.push((c, s.trim().to_string()));
                }
            }
        }
        // need data below and a mostly-text row with at least two labels
        if strings.len() >= 2 && strings.len() * 10 >= nonempty * 6 && r < used.r2 {
            return Some((r, strings));
        }
    }
    None
}

pub fn label_col(sd: &SheetData, used: Rect, header_row: u32) -> Option<u32> {
    for c in used.c1..=used.c2.min(used.c1 + 2) {
        let mut strings = 0;
        let mut nonempty = 0;
        for r in header_row + 1..=used.r2 {
            match sd.val(r, c) {
                Val::Empty => {}
                Val::Str(_) => {
                    strings += 1;
                    nonempty += 1
                }
                _ => nonempty += 1,
            }
        }
        if strings > 0 && strings * 10 >= nonempty * 6 {
            return Some(c);
        }
    }
    None
}

fn ambiguous(raw: &str, cands: Vec<String>, retarget: Retarget, what: &str) -> Refusal {
    let mut r = Refusal::new(
        RefusalKind::AmbiguousTarget,
        format!(
            "{what} matches {} cells: {}. Pick one.",
            cands.len(),
            cands.join(", ")
        ),
    )
    .at(raw);
    r.options = opts(&cands, retarget, "Use");
    r
}

fn find_rows(sd: &SheetData, lc: u32, from: u32, to: u32, label: &str) -> Vec<u32> {
    let l = label.trim().to_lowercase();
    (from..=to)
        .filter(|&r| match sd.val(r, lc) {
            Val::Str(s) => s.trim().to_lowercase() == l,
            Val::Num(_) | Val::Bool(_) => sd.val(r, lc).display().to_lowercase() == l,
            _ => false,
        })
        .collect()
}

fn row_labels(sd: &SheetData, lc: u32, from: u32, to: u32) -> Vec<String> {
    (from..=to)
        .filter_map(|r| match sd.val(r, lc) {
            Val::Str(s) => Some(s.trim().to_string()),
            _ => None,
        })
        .collect()
}

fn label_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Resolve `{"sheet","row","col"}`.
fn semantic(wb: &Workbook, v: &Value, retarget: Retarget) -> Result<Resolved> {
    let raw = v.to_string();
    let obj = v.as_object().ok_or_else(|| {
        Refusal::new(
            RefusalKind::InvalidOp,
            "target must be a string or an object",
        )
        .at(&raw)
    })?;
    for k in obj.keys() {
        if !matches!(k.as_str(), "sheet" | "row" | "col" | "table") {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!("unknown key '{k}' in semantic target; use {{\"sheet\",\"row\",\"col\"}} or {{\"table\",\"row\",\"col\"}}"),
            )
            .at(&raw));
        }
    }
    if let Some(t) = obj.get("table").and_then(|t| t.as_str()) {
        let mut s = format!("table:{t}");
        if let Some(c) = obj.get("col").and_then(label_str) {
            s.push_str(&format!("/col:{c}"));
        }
        if let Some(r) = obj.get("row").and_then(label_str) {
            s.push_str(&format!("/row:{r}"));
        }
        return resolve_str(wb, &s, retarget);
    }
    let sheet = obj.get("sheet").and_then(|s| s.as_str()).ok_or_else(|| {
        Refusal::new(RefusalKind::InvalidOp, "semantic target needs \"sheet\"").at(&raw)
    })?;
    let si = wb
        .sheet_index(sheet)
        .ok_or_else(|| sheet_not_found(wb, sheet, "", &raw, &|_| None))?;
    let sd = wb.data(si);
    let used = sd.used().ok_or_else(|| {
        Refusal::new(
            RefusalKind::TargetNotFound,
            format!("sheet '{sheet}' is empty, so labels cannot be matched"),
        )
        .at(&raw)
    })?;
    let (hr, labels) = detect_header(sd, used).ok_or_else(|| {
        Refusal::new(
            RefusalKind::TargetNotFound,
            format!(
                "could not find a header row on '{sheet}'; address the cell in A1 form instead"
            ),
        )
        .at(&raw)
        .with_option(FixOption::call(
            "Read the top of the sheet to find the cell",
            json!({"tool":"read","target": sheet, "offset": 0, "limit": 20}),
        ))
    })?;
    let col_label = obj.get("col").and_then(label_str);
    let row_label = obj.get("row").and_then(label_str);
    let cols: Vec<u32> = match &col_label {
        Some(cl) => labels
            .iter()
            .filter(|(_, l)| l.to_lowercase() == cl.trim().to_lowercase())
            .map(|(c, _)| *c)
            .collect(),
        None => (used.c1..=used.c2).collect(),
    };
    if let (Some(cl), true) = (&col_label, cols.is_empty()) {
        let names: Vec<&str> = labels.iter().map(|(_, l)| l.as_str()).collect();
        let cands = closest(cl, names.clone(), 3);
        let mut r = Refusal::new(
            RefusalKind::TargetNotFound,
            format!(
                "no column labelled '{}' in the header row ({}) of '{sheet}'. Columns: {}",
                cl,
                hr,
                names.join(", ")
            ),
        )
        .at(&raw);
        for c in cands {
            let mut nv = v.clone();
            nv["col"] = json!(c);
            if let Some(o) = retarget(&nv.to_string()) {
                let mut o = o;
                o.label = format!("Use column '{c}'");
                // replace the target with the object form
                for op in o.ops.iter_mut() {
                    op["target"] = nv.clone();
                }
                r.options.push(o);
            }
        }
        return Err(r);
    }
    let rows: Vec<u32> = match &row_label {
        Some(rl) => {
            let lc = label_col(sd, used, hr).unwrap_or(used.c1);
            let rows = find_rows(sd, lc, hr + 1, used.r2, rl);
            if rows.is_empty() {
                let labels = row_labels(sd, lc, hr + 1, used.r2);
                let cands = closest(rl, labels.iter().map(|s| s.as_str()), 3);
                let mut r = Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!(
                        "no row labelled '{rl}' in column {} of '{sheet}'. Row labels: {}",
                        col_letters(lc),
                        labels.join(", ")
                    ),
                )
                .at(&raw);
                for c in cands {
                    let mut nv = v.clone();
                    nv["row"] = json!(c);
                    if let Some(mut o) = retarget("") {
                        o.label = format!("Use row '{c}'");
                        for op in o.ops.iter_mut() {
                            op["target"] = nv.clone();
                        }
                        r.options.push(o);
                    }
                }
                return Err(r);
            }
            rows
        }
        None => (hr + 1..=used.r2).collect(),
    };
    if row_label.is_some() && col_label.is_some() {
        if rows.len() * cols.len() > 1 {
            let mut cands = vec![];
            for r in &rows {
                for c in &cols {
                    cands.push(qualified(&wb.sheets[si].name, &Rect::cell(*r, *c)));
                }
            }
            return Err(ambiguous(&raw, cands, retarget, "the label pair"));
        }
        return Ok(Resolved {
            sheet: si,
            rect: Rect::cell(rows[0], cols[0]),
            table: None,
            whole_sheet: false,
        });
    }
    // only one label: whole row or column inside the used range
    if let Some(_rl) = row_label {
        if rows.len() > 1 {
            let cands = rows
                .iter()
                .map(|r| qualified(&wb.sheets[si].name, &Rect::new(*r, used.c1, *r, used.c2)))
                .collect();
            return Err(ambiguous(&raw, cands, retarget, "the row label"));
        }
        return Ok(Resolved {
            sheet: si,
            rect: Rect::new(rows[0], used.c1, rows[0], used.c2),
            table: None,
            whole_sheet: false,
        });
    }
    if col_label.is_some() {
        if cols.len() > 1 {
            let cands = cols
                .iter()
                .map(|c| qualified(&wb.sheets[si].name, &Rect::new(hr + 1, *c, used.r2, *c)))
                .collect();
            return Err(ambiguous(&raw, cands, retarget, "the column label"));
        }
        return Ok(Resolved {
            sheet: si,
            rect: Rect::new(hr + 1, cols[0], used.r2, cols[0]),
            table: None,
            whole_sheet: false,
        });
    }
    Err(Refusal::new(
        RefusalKind::InvalidOp,
        "semantic target needs \"row\" and/or \"col\"",
    )
    .at(&raw))
}

fn table_not_found(wb: &Workbook, name: &str, raw: &str, retarget: Retarget) -> Refusal {
    let names: Vec<&str> = wb.tables.iter().map(|t| t.name.as_str()).collect();
    let cands = closest(name, names.clone(), 3);
    let mut r = Refusal::new(
        RefusalKind::TargetNotFound,
        if names.is_empty() {
            format!("there is no table named '{name}'; this workbook has no tables")
        } else {
            format!(
                "there is no table named '{name}'. Tables: {}",
                names.join(", ")
            )
        },
    )
    .at(raw);
    let rest = raw
        .split_once('/')
        .map(|x| format!("/{}", x.1))
        .unwrap_or_default();
    let alts: Vec<String> = cands.iter().map(|c| format!("table:{c}{rest}")).collect();
    r.options = opts(&alts, retarget, "Use");
    r
}

fn resolve_table(wb: &Workbook, raw: &str, body: &str, retarget: Retarget) -> Result<Resolved> {
    let mut parts = body.split('/');
    let tname = parts.next().unwrap_or_default().trim();
    let t: &TableInfo = wb
        .table(tname)
        .ok_or_else(|| table_not_found(wb, tname, raw, retarget))?;
    let mut col: Option<String> = None;
    let mut row: Option<String> = None;
    for p in parts {
        if let Some(c) = p.strip_prefix("col:") {
            col = Some(c.to_string());
        } else if let Some(r) = p.strip_prefix("row:") {
            row = Some(r.to_string());
        } else {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!("unknown table selector '{p}'; use table:{tname}/col:<column>/row:<label>"),
            )
            .at(raw));
        }
    }
    let data = t.data_rect();
    let ci = match &col {
        Some(c) => Some(t.col_index(c).ok_or_else(|| {
            let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
            let cands = closest(c, names.clone(), 3);
            let alts: Vec<String> = cands
                .iter()
                .map(|x| {
                    let mut s = format!("table:{}/col:{x}", t.name);
                    if let Some(r) = &row {
                        s.push_str(&format!("/row:{r}"));
                    }
                    s
                })
                .collect();
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "table {} has no column '{c}'. Columns: {}",
                    t.name,
                    names.join(", ")
                ),
            )
            .at(raw);
            r.options = opts(&alts, retarget, "Use");
            r
        })? as u32),
        None => None,
    };
    let rows: Option<Vec<u32>> = match &row {
        Some(label) => {
            let d = data.ok_or_else(|| {
                Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!("table {} has no data rows", t.name),
                )
                .at(raw)
            })?;
            let sd = wb.data(t.sheet);
            let rows = find_rows(sd, t.rect.c1, d.r1, d.r2, label);
            if rows.is_empty() {
                let labels = row_labels(sd, t.rect.c1, d.r1, d.r2);
                let cands = closest(label, labels.iter().map(|s| s.as_str()), 3);
                let alts: Vec<String> = cands
                    .iter()
                    .map(|x| {
                        let mut s = format!("table:{}", t.name);
                        if let Some(c) = &col {
                            s.push_str(&format!("/col:{c}"));
                        }
                        s.push_str(&format!("/row:{x}"));
                        s
                    })
                    .collect();
                let mut r = Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!(
                        "no row labelled '{label}' in the first column of table {}. Labels: {}",
                        t.name,
                        labels.join(", ")
                    ),
                )
                .at(raw);
                r.options = opts(&alts, retarget, "Use");
                return Err(r);
            }
            Some(rows)
        }
        None => None,
    };
    let sheet = &wb.sheets[t.sheet].name;
    let (c1, c2) = match ci {
        Some(i) => (t.rect.c1 + i, t.rect.c1 + i),
        None => (t.rect.c1, t.rect.c2),
    };
    let rect = match (&rows, data) {
        (Some(rs), _) => {
            if rs.len() > 1 {
                let cands = rs
                    .iter()
                    .map(|r| qualified(sheet, &Rect::new(*r, c1, *r, c2)))
                    .collect();
                return Err(ambiguous(raw, cands, retarget, "the row label"));
            }
            Rect::new(rs[0], c1, rs[0], c2)
        }
        (None, Some(d)) if ci.is_some() => Rect::new(d.r1, c1, d.r2, c2),
        (None, _) => Rect::new(t.rect.r1, c1, t.rect.r2, c2),
    };
    Ok(Resolved {
        sheet: t.sheet,
        rect,
        table: Some(t.name.clone()),
        whole_sheet: false,
    })
}

pub fn resolve_str(wb: &Workbook, raw: &str, retarget: Retarget) -> Result<Resolved> {
    let s = raw.trim();
    if let Some(body) = s.strip_prefix("table:") {
        return resolve_table(wb, raw, body, retarget);
    }
    if let Some(name) = s.strip_prefix("name:") {
        let d = wb.name(name, None).ok_or_else(|| {
            let names: Vec<&str> = wb
                .names
                .iter()
                .map(|n| n.name.as_str())
                .filter(|n| !n.starts_with("_xlnm"))
                .collect();
            let cands = closest(name, names.clone(), 3);
            let alts: Vec<String> = cands.iter().map(|c| format!("name:{c}")).collect();
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no defined name '{name}'. Names: {}",
                    names.join(", ")
                ),
            )
            .at(raw);
            r.options = opts(&alts, retarget, "Use");
            r
        })?;
        let toks = tokenize(&d.formula);
        let refs: Vec<_> = toks
            .iter()
            .filter(|t| !matches!(t.kind, TokKind::Space))
            .collect();
        if refs.len() == 1 {
            if let TokKind::Ref {
                sheet,
                area: Some(area),
            } = &refs[0].kind
            {
                let si = match sheet {
                    Some(sr) => wb.sheet_index(&sr.first),
                    None => d.local_sheet,
                };
                if let Some(si) = si {
                    return Ok(Resolved {
                        sheet: si,
                        rect: area.rect(),
                        table: None,
                        whole_sheet: false,
                    });
                }
            }
        }
        return Err(Refusal::new(
            RefusalKind::UnsupportedStructure,
            format!(
                "name '{}' refers to '{}', which is not a single range on one sheet",
                d.name, d.formula
            ),
        )
        .at(raw));
    }
    if let Some((sheet, a1)) = split_qualified(s) {
        let si = wb.sheet_index(&sheet).ok_or_else(|| {
            prefix_refusal(wb, raw)
                .unwrap_or_else(|| sheet_not_found(wb, &sheet, &a1, raw, retarget))
        })?;
        let rect = Rect::parse(&a1).ok_or_else(|| {
            Refusal::new(
                RefusalKind::InvalidOp,
                format!("'{a1}' is not a cell or range address (expected e.g. B4 or B2:D9)"),
            )
            .at(raw)
        })?;
        return Ok(Resolved {
            sheet: si,
            rect,
            table: None,
            whole_sheet: false,
        });
    }
    let unq = if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    };
    if let Some(si) = wb.sheet_index(&unq) {
        let used = wb.data(si).used().unwrap_or(Rect::cell(1, 1));
        return Ok(Resolved {
            sheet: si,
            rect: Rect::new(1, 1, used.r2, used.c2),
            table: None,
            whole_sheet: true,
        });
    }
    if let Some(rect) = Rect::parse(s) {
        if wb.sheets.len() == 1 {
            return Ok(Resolved {
                sheet: 0,
                rect,
                table: None,
                whole_sheet: false,
            });
        }
        let cands: Vec<String> = wb
            .sheets
            .iter()
            .map(|sh| qualified(&sh.name, &rect))
            .collect();
        return Err(ambiguous(
            raw,
            cands,
            retarget,
            &format!("'{s}' without a sheet name"),
        ));
    }
    if wb.table(s).is_some() {
        return resolve_table(wb, raw, s, retarget);
    }
    if let Some(r) = prefix_refusal(wb, raw) {
        return Err(r);
    }
    Err(sheet_not_found(wb, s, "", raw, retarget))
}

fn prefix_refusal(wb: &Workbook, raw: &str) -> Option<Refusal> {
    let p = unknown_prefix(wb, raw)?;
    Some(
        Refusal::new(
            RefusalKind::TargetNotFound,
            format!(
                "'{p}:' is not a target prefix. Targets: Sheet1!B4, 'Q3 Model'!B4:D9, Sheet1 (whole sheet), table:Name[/col:X][/row:Y], name:Name, or {{\"sheet\",\"row\",\"col\"}}. Sheets: {}",
                wb.sheet_names().join(", ")
            ),
        )
        .at(raw),
    )
}

/// `word:rest` that is neither a sheet, a range nor a known prefix: the
/// unknown word. Sheet names cannot contain ':', so this is never a sheet.
pub fn unknown_prefix(wb: &Workbook, raw: &str) -> Option<String> {
    let s = raw.trim();
    let (p, _) = s.split_once(':')?;
    if p.is_empty()
        || !p.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
        || matches!(p, "table" | "name")
        || Rect::parse(s).is_some()
        || wb.sheet_index(s).is_some()
    {
        return None;
    }
    Some(p.to_string())
}

pub fn resolve(wb: &Workbook, v: &Value, retarget: Retarget) -> Result<Resolved> {
    match v {
        Value::String(s) => resolve_str(wb, s, retarget),
        Value::Object(_) => semantic(wb, v, retarget),
        Value::Null => Err(Refusal::new(RefusalKind::InvalidOp, "missing \"target\"")),
        other => Err(Refusal::new(
            RefusalKind::InvalidOp,
            format!("target must be a string like \"Sheet1!B4\" or an object like {{\"sheet\":..,\"row\":..,\"col\":..}}, got {other}"),
        )),
    }
}
