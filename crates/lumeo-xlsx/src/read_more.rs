//! Read targets beyond cells: `errors`, `styles:`, `tables`, `parts`,
//! `part:`, and the refusal for a target that is none of them.

use crate::addr::{closest, qcell, qualified, Rect};
use crate::compute::Shown;
use crate::model::{Val, Workbook};
use crate::read::read_targets;
use crate::target::resolve_str;
use crate::verify::formula_error_codes;
use crate::XlsxEngine;
use lumeo_core::{FixOption, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

const PART_DEFAULT_CHARS: usize = 4000;
const PART_MAX_CHARS: usize = 200_000;

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn read_call(t: &str) -> FixOption {
    FixOption::call(format!("Read {t}"), json!({"tool": "read", "target": t}))
}

fn page(limit: usize, default: usize) -> usize {
    if limit == 0 {
        default
    } else {
        limit.min(10_000)
    }
}

/// read("errors") / read("errors:Sheet"): every cell whose value is an error
/// (saved in the file, or computed when the file has no saved value) or whose
/// formula text carries an error.
pub(crate) fn errors_json(
    e: &XlsxEngine,
    target: &str,
    only: Option<usize>,
    offset: usize,
    limit: usize,
) -> Value {
    let wb = &e.wb;
    let limit = page(limit, 200);
    let mut list = vec![];
    let mut count = 0usize;
    let mut note_needed = false;
    for (si, s) in wb.sheets.iter().enumerate() {
        if only.is_some_and(|o| o != si) {
            continue;
        }
        for (&(r, c), cell) in &s.data.cells {
            let codes = match &cell.formula {
                Some(f) => formula_error_codes(wb, f),
                None => vec![],
            };
            let shown = if cell.formula.is_some() && !cell.cached {
                Some(e.computed().get(si, r, c))
            } else {
                None
            };
            let value = match &shown {
                Some(Shown::Value(v)) => v,
                Some(Shown::Unknown(_)) => &Val::Empty,
                None => &cell.value,
            };
            let (error, from) = match (value, codes.first()) {
                (Val::Err(code), _) => (
                    code.to_ascii_uppercase(),
                    if shown.is_some() {
                        "computed"
                    } else {
                        "cached"
                    },
                ),
                (_, Some(code)) => (code.clone(), "formula"),
                _ => continue,
            };
            count += 1;
            if count <= offset || list.len() >= limit {
                continue;
            }
            let mut o = serde_json::Map::new();
            o.insert("addr".into(), json!(qcell(&s.name, r, c)));
            o.insert("error".into(), json!(error));
            o.insert("from".into(), json!(from));
            if let Some(f) = &cell.formula {
                o.insert("formula".into(), json!(trunc(&format!("={f}"), 120)));
            }
            if from == "formula" {
                match &shown {
                    Some(Shown::Unknown(why)) => {
                        note_needed = true;
                        o.insert("uncomputed".into(), json!(why));
                    }
                    _ if *value != Val::Empty => {
                        o.insert("value".into(), value.to_json());
                    }
                    _ => {}
                }
            }
            list.push(Value::Object(o));
        }
    }
    let next = offset + list.len();
    let mut out = json!({"target": target, "count": count, "errors": list});
    if next < count {
        out["next_offset"] = json!(next);
    }
    if let (true, Some(why)) = (note_needed, calc_note(e)) {
        out["calc_note"] = json!(why);
    }
    out
}

/// Why this document's formulas were not recalculated, if that is the case.
pub(crate) fn calc_note(e: &XlsxEngine) -> Option<String> {
    e.computed.get().and_then(|s| s.failed.clone())
}

/// read("tables").
pub(crate) fn tables_json(wb: &Workbook, target: &str) -> Value {
    let list: Vec<Value> = wb
        .tables
        .iter()
        .map(|t| {
            let cols: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
            let mut o = json!({"name": t.name, "ref": qualified(&wb.sheets[t.sheet].name, &t.rect), "columns": cols});
            let calc: Vec<&str> = t
                .columns
                .iter()
                .filter(|c| c.calc.is_some())
                .map(|c| c.name.as_str())
                .collect();
            if !calc.is_empty() {
                o["calculated"] = json!(calc);
            }
            if t.totals_rows > 0 {
                o["totals_row"] = json!(true);
            }
            o
        })
        .collect();
    json!({"target": target, "tables": list})
}

/// The rule every `styles` read ends with (also in `schema set_style`).
pub(crate) const COPY_RULE: &str =
    "to copy a cell's exact formatting use copy_format {from,to}, not set_style";

/// read("styles:Sheet1!A1:D9") / read("styles:Sheet1") / read("styles"):
/// the formatting of the cells in a range, as rectangles of cells whose
/// stored formatting is identical. Cells with the workbook's default look
/// are left out. A rectangle's attributes are `set_style` fields; `also`
/// says what the stored format has or lacks beyond them (see
/// [`crate::styles::StyleBook::look`]), so two rectangles that would print
/// the same attributes but are stored differently never look the same.
pub(crate) fn styles_json(
    e: &XlsxEngine,
    target: &str,
    rest: &str,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let wb = &e.wb;
    let limit = page(limit, 100);
    let areas: Vec<(usize, Rect)> = if rest.trim().is_empty() {
        wb.sheets
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_worksheet)
            .filter_map(|(i, s)| s.data.used().map(|u| (i, u)))
            .collect()
    } else {
        let retarget = |t: &str| Some(read_call(&format!("styles:{t}")));
        let res = resolve_str(wb, rest, &retarget).map_err(|mut r| {
            r.location = Some(target.to_string());
            r
        })?;
        vec![(res.sheet, res.rect)]
    };
    let qualify = rest.trim().is_empty() && areas.len() > 1;
    let Some(part) = e.styles_part() else {
        return Ok(
            json!({"target": target, "count": 0, "styles": [], "note": "this workbook has no styles part; every cell has the default look"}),
        );
    };
    let xml = e.pkg.part_str(&part)?;
    let mut book = crate::styles::StyleBook::parse(&xml, &part)?;
    // Distinct looks, and the look of each style id (None = the default
    // look). Two style ids share one rectangle only when the formats they
    // point to are stored the same.
    let mut looks: Vec<crate::styles::Look> = vec![];
    let mut look_by_key: HashMap<String, u32> = HashMap::new();
    let mut look_of: HashMap<u32, Option<u32>> = HashMap::new();
    let mut out: Vec<(usize, Rect, u32)> = vec![];
    for (si, rect) in &areas {
        let sd = wb.data(*si);
        // open rectangles by (first col, last col, style) -> index in `out`
        let mut open: HashMap<(u32, u32, u32), usize> = HashMap::new();
        let mut run: Option<(u32, u32, u32, u32)> = None; // row, c1, c2, style
        let close = |run: &mut Option<(u32, u32, u32, u32)>,
                     open: &mut HashMap<(u32, u32, u32), usize>,
                     out: &mut Vec<(usize, Rect, u32)>| {
            let Some((r, c1, c2, st)) = run.take() else {
                return;
            };
            match open.get(&(c1, c2, st)) {
                Some(&i) if out[i].1.r2 + 1 == r => out[i].1.r2 = r,
                _ => {
                    open.insert((c1, c2, st), out.len());
                    out.push((*si, Rect::new(r, c1, r, c2), st));
                }
            }
        };
        for (&(r, c), cell) in sd.cells.range((rect.r1, 0)..=(rect.r2, u32::MAX)) {
            if c < rect.c1 || c > rect.c2 {
                continue;
            }
            let look = *look_of.entry(cell.style).or_insert_with(|| {
                let look = book.look(cell.style);
                if look.print.is_empty() {
                    return None;
                }
                Some(*look_by_key.entry(look.key.clone()).or_insert_with(|| {
                    looks.push(look);
                    looks.len() as u32 - 1
                }))
            });
            let Some(look) = look else {
                continue;
            };
            match &mut run {
                Some((rr, _, c2, st)) if *rr == r && *c2 + 1 == c && *st == look => *c2 = c,
                _ => {
                    close(&mut run, &mut open, &mut out);
                    run = Some((r, c, c, look));
                }
            }
        }
        close(&mut run, &mut open, &mut out);
    }
    // `look` puts every stored difference into words. Should two looks
    // still print the same (a tint is printed to three places), each gets a
    // mark made from its stored format, so they cannot be taken for equal.
    let mut same_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, l) in looks.iter().enumerate() {
        let text = Value::Object(l.print.clone()).to_string();
        same_text.entry(text).or_default().push(i);
    }
    for i in same_text.into_values().filter(|g| g.len() > 1).flatten() {
        // FNV-1a: the same mark for the same format in every read
        let h = looks[i].key.bytes().fold(0x811c_9dc5_u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        let mark = format!("stored differently (#{:04x})", h & 0xffff);
        let also = match looks[i].print.get("also").and_then(Value::as_str) {
            Some(a) => format!("{a}; {mark}"),
            None => mark,
        };
        looks[i].print.insert("also".into(), json!(also));
    }
    let count = out.len();
    let list: Vec<Value> = out
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(si, rect, st)| {
            let mut o = serde_json::Map::new();
            let range = if qualify {
                qualified(&wb.sheets[*si].name, rect)
            } else {
                rect.a1()
            };
            o.insert("range".into(), json!(range));
            if let Some(l) = looks.get(*st as usize) {
                o.extend(l.print.clone());
            }
            Value::Object(o)
        })
        .collect();
    let next = offset + list.len();
    let mut v = json!({"target": target, "count": count, "styles": list});
    if count > 0 {
        v["note"] = json!(COPY_RULE);
    }
    if !qualify {
        if let Some((si, _)) = areas.first() {
            v["sheet"] = json!(wb.sheets[*si].name);
        }
    }
    if next < count {
        v["next_offset"] = json!(next);
    }
    Ok(v)
}

/// read("parts"): the package's part names and sizes.
pub(crate) fn parts_json(e: &XlsxEngine, target: &str, offset: usize, limit: usize) -> Value {
    let limit = page(limit, 200);
    let infos: Vec<_> = e
        .pkg
        .parts_info()
        .into_iter()
        .filter(|i| i.state != "deleted")
        .collect();
    let list: Vec<Value> = infos
        .iter()
        .skip(offset)
        .take(limit)
        .map(|i| json!({"part": i.name, "bytes": i.size}))
        .collect();
    let next = offset + list.len();
    let mut v = json!({"target": target, "count": infos.len(), "parts": list});
    if next < infos.len() {
        v["next_offset"] = json!(next);
    }
    v
}

/// read("part:xl/charts/chart1.xml", offset, limit): the raw text of one
/// package part, `limit` characters from character `offset`.
pub(crate) fn part_json(
    e: &XlsxEngine,
    target: &str,
    name: &str,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let wanted = name.trim().trim_start_matches('/');
    let names = e.pkg.part_names();
    let base = wanted.rsplit('/').next().unwrap_or(wanted).to_lowercase();
    // the full name, or a file name only one part has ("workbook.xml")
    let resolved = e.pkg.resolve(wanted).map(|s| s.to_string()).or_else(|| {
        let mut same = names.iter().filter(|n| {
            !wanted.contains('/') && n.rsplit('/').next().unwrap_or(n).to_lowercase() == base
        });
        match (same.next(), same.next()) {
            (Some(n), None) => Some(n.clone()),
            _ => None,
        }
    });
    let Some(part) = resolved else {
        let mut near: Vec<&String> = names
            .iter()
            .filter(|n| !base.is_empty() && n.to_lowercase().contains(&base))
            .collect();
        if near.is_empty() {
            let c = closest(wanted, names.iter().map(|s| s.as_str()), 3);
            near = names.iter().filter(|n| c.contains(n)).collect();
        }
        let mut r = Refusal::new(
            RefusalKind::TargetNotFound,
            format!("there is no part named '{wanted}'; read parts lists every part"),
        )
        .at(target.to_string());
        for n in near.into_iter().take(3) {
            r.options.push(read_call(&format!("part:{n}")));
        }
        r.options.push(read_call("parts"));
        return Err(r);
    };
    let bytes = e.pkg.part(&part)?;
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(json!({
            "target": target,
            "part": part,
            "bytes": bytes.len(),
            "binary": true,
            "note": "binary part; it has no text to read",
        }));
    };
    let total = text.chars().count();
    let limit = if limit == 0 {
        PART_DEFAULT_CHARS
    } else {
        limit.min(PART_MAX_CHARS)
    };
    let start = offset.min(total);
    let end = start.saturating_add(limit).min(total);
    let slice: String = text.chars().skip(start).take(end - start).collect();
    let mut v = json!({
        "target": target,
        "part": part,
        "total_chars": total,
        "offset": start,
        "returned_chars": end - start,
        "text": slice,
    });
    if end < total {
        v["next_offset"] = json!(end);
    }
    Ok(v)
}

/// Words agents use for a target, and the target they mean.
const GUESSES: &[(&str, &str)] = &[
    ("pivot", "pivots"),
    ("err", "errors"),
    ("style", "styles"),
    ("format", "styles"),
    ("valid", "validations"),
    ("dv", "validations"),
    ("cond", "conditional_formats"),
    ("cf", "conditional_formats"),
    ("defined", "names"),
    ("name", "names"),
    ("chart", "charts"),
    ("series", "charts"),
    ("image", "images"),
    ("pic", "images"),
    ("table", "tables"),
    ("part", "parts"),
    ("xml", "parts"),
    ("raw", "parts"),
    ("block", "blocks"),
];

/// A target that is no sheet, range, table, name or object listing: refuse
/// with the listings this workbook has something in, the nearest sheet names
/// and what the word probably meant, each as a ready-to-run read.
pub(crate) fn unknown_target(e: &XlsxEngine, target: &str) -> Refusal {
    let wb = &e.wb;
    let t = target.trim();
    let (word, rest) = match t.split_once(':') {
        Some((w, r)) => (w, r.trim()),
        None => (t, ""),
    };
    let lw = word.to_ascii_lowercase();
    let rest_sheet = wb.sheet_index(rest.trim_matches('\''));
    let blocks = crate::blocks::enabled();
    let mut targets: Vec<String> = vec![];
    let push = |t: String, targets: &mut Vec<String>| {
        if !targets.contains(&t) && (blocks || !t.starts_with("blocks")) {
            targets.push(t);
        }
    };
    // what the word probably meant
    for (k, to) in GUESSES {
        if !lw.contains(k) {
            continue;
        }
        let per_sheet = !matches!(*to, "names" | "tables" | "parts");
        match (rest_sheet, wb.sheets.first()) {
            (Some(si), _) if per_sheet => {
                push(format!("{to}:{}", wb.sheets[si].name), &mut targets)
            }
            (None, Some(first)) if *to == "styles" => {
                push(format!("styles:{}", first.name), &mut targets)
            }
            _ => push(to.to_string(), &mut targets),
        }
    }
    // a misspelt sheet name
    if rest.is_empty() {
        let near: Vec<String> = wb
            .sheet_names()
            .into_iter()
            .filter(|s| crate::addr::distance(&s.to_lowercase(), &lw) <= (lw.len() / 3).max(1))
            .map(String::from)
            .collect();
        for s in near.into_iter().take(3) {
            push(s, &mut targets);
        }
    }
    // the listings that have something in this workbook
    let has_cf = wb.sheets.iter().any(|s| !s.data.cond_fmts.is_empty());
    let has_dv = wb.sheets.iter().any(|s| !s.data.validations.is_empty());
    let pictures = crate::images::pictures(e)
        .map(|p| !p.is_empty())
        .unwrap_or(false);
    for (on, name) in [
        (true, "errors"),
        (!wb.pivot_list.is_empty(), "pivots"),
        (!wb.charts.is_empty(), "charts"),
        (!wb.tables.is_empty(), "tables"),
        (wb.names.iter().any(|n| !n.hidden), "names"),
        (has_dv, "validations"),
        (has_cf, "conditional_formats"),
        (pictures, "images"),
        (true, "parts"),
    ] {
        if on {
            push(name.to_string(), &mut targets);
        }
    }
    let mut r = Refusal::new(
        RefusalKind::TargetNotFound,
        format!(
            "'{t}' is not a sheet or a read target. Sheets: {}. Targets: {}",
            wb.sheet_names().join(", "),
            read_targets()
        ),
    )
    .at(target.to_string());
    if lw.contains("formula") {
        r.options.push(FixOption::call(
            "List the formula cells",
            json!({"tool": "find", "query": "=", "options": {"in": "formulas"}}),
        ));
    }
    if lw.contains("sheet") && rest.is_empty() {
        r.options.push(FixOption::call(
            "List the sheets",
            json!({"tool": "outline"}),
        ));
    }
    r.options
        .extend(targets.iter().take(10).map(|t| read_call(t)));
    r
}
