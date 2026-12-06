//! Edit ops. Each op validates everything before mutating anything.

use crate::addr::{
    cell_name, closest, col_letters, letters_col, qcell, qualified, quote_sheet, Rect, MAX_COL,
    MAX_ROW,
};
use crate::cells::{NewVal, Patch};
use crate::formula::{
    known_function, parse_struct_spec, syntax_problem, tokenize, translate, TokKind, FUNCTIONS,
};
use crate::model::{FType, Val};
use crate::refmap::{same_sheet, Axis, DeadCols, Shift, Xform};
use crate::target::{resolve, Resolved};
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

const SPECS: &[(&str, &[&str], &[&str])] = &[
    ("set", &["target", "value"], &["acknowledge_protection"]),
    (
        "set_formula",
        &["target", "formula"],
        &["acknowledge_protection"],
    ),
    (
        "set_range",
        &["target", "values"],
        &["acknowledge_protection"],
    ),
    (
        "insert_rows",
        &["sheet", "before"],
        &["count", "format_from", "grow_adjacent"],
    ),
    (
        "delete_rows",
        &["sheet", "start"],
        &["count", "allow_ref_errors"],
    ),
    (
        "insert_cols",
        &["sheet", "before"],
        &["count", "format_from", "grow_adjacent"],
    ),
    (
        "delete_cols",
        &["sheet", "start"],
        &["count", "allow_ref_errors"],
    ),
    ("rename_sheet", &["sheet", "to"], &[]),
    ("append_table_row", &["table", "values"], &[]),
    (
        "copy_format",
        &["from", "to"],
        &["what", "acknowledge_protection"],
    ),
    (
        "set_number_format",
        &["target", "format"],
        &["acknowledge_protection"],
    ),
    (
        "set_style",
        &["target"],
        &[
            "bold",
            "italic",
            "underline",
            "strike",
            "font_name",
            "font_size",
            "font_color",
            "fill",
            "number_format",
            "horizontal",
            "vertical",
            "wrap",
            "border",
            "locked",
            "hidden",
            "acknowledge_protection",
        ],
    ),
    (
        "chart_repoint",
        &["chart", "series"],
        &["values", "categories", "name"],
    ),
    ("replace_image", &["sheet", "image"], &["path", "data"]),
    // authoring (author.rs)
    ("add_sheet", &["name"], &["after"]),
    ("delete_sheet", &["sheet"], &["allow_ref_errors"]),
    ("set_column_width", &["sheet", "col", "width"], &[]),
    ("freeze_panes", &["sheet", "cell"], &[]),
    (
        "add_data_validation",
        &["target", "type"],
        &[
            "values",
            "source",
            "operator",
            "formula1",
            "formula2",
            "allow_blank",
            "in_cell_dropdown",
            "show_input",
            "show_error",
            "error_style",
            "error_title",
            "error",
            "prompt_title",
            "prompt",
        ],
    ),
    (
        "add_chart",
        &["sheet", "anchor", "type", "series"],
        &["title", "width_cm", "height_cm", "legend"],
    ),
    // minimal formatting (style_ops.rs)
    ("set_font", &["target"], &["bold", "italic"]),
    // names and object ranges (range_ops.rs)
    ("set_defined_name", &["name", "refers_to"], &["scope"]),
    (
        "delete_defined_name",
        &["name"],
        &["scope", "allow_ref_errors"],
    ),
    ("set_validation_range", &["from", "to"], &["sheet"]),
    ("set_conditional_format_range", &["from", "to"], &["sheet"]),
    // blocks (block_ops.rs); only when blocks::enabled()
    (
        "add_row",
        &["block", "values"],
        &["position", "override_formulas"],
    ),
    (
        "add_col",
        &["block", "values"],
        &["position", "override_formulas"],
    ),
];

/// Ops that exist only while the block features are on (`LUMEO_BLOCKS=1`).
pub const BLOCK_OPS: &[&str] = &["add_row", "add_col"];

/// Escape-hatch flags: boolean fields an op accepts on top of its `SPECS`
/// fields, each of which switches off one safety refusal. They are kept out
/// of the everyday field list on purpose: a refusal (or the schema's `common`
/// section) names the flag for the rare case it is wanted.
const ESCAPE_FLAGS: &[(&str, &[&str])] = &[
    ("set", &[crate::pivots::ALLOW_FLAG]),
    ("set_formula", &[crate::pivots::ALLOW_FLAG]),
    ("set_range", &[crate::pivots::ALLOW_FLAG]),
    ("chart_repoint", &[crate::charts::ALLOW_MISMATCH]),
];

fn escape_flags(op: &str) -> &'static [&'static str] {
    ESCAPE_FLAGS
        .iter()
        .find(|(n, _)| *n == op)
        .map(|(_, f)| *f)
        .unwrap_or(&[])
}

/// The escape-hatch flags of each op that has any (see [`op_fields`], which
/// does not list them).
pub fn op_escape_flags() -> Vec<(&'static str, Vec<&'static str>)> {
    ESCAPE_FLAGS.iter().map(|(n, f)| (*n, f.to_vec())).collect()
}

type Spec = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

/// The ops this process accepts: all of `SPECS`, minus the block ops unless
/// the block features are on.
fn specs() -> impl Iterator<Item = &'static Spec> {
    let on = crate::blocks::enabled();
    SPECS
        .iter()
        .filter(move |s| on || !BLOCK_OPS.contains(&s.0))
}

/// Every op with its required and optional field names (besides `op`, `id`
/// and the escape-hatch flags of [`op_escape_flags`]). Guides and their tests
/// check themselves against this list. It includes the block ops
/// ([`BLOCK_OPS`]) whether or not they are enabled.
pub fn op_fields() -> Vec<(&'static str, Vec<&'static str>, Vec<&'static str>)> {
    SPECS
        .iter()
        .map(|(n, req, opt)| (*n, req.to_vec(), opt.to_vec()))
        .collect()
}

pub fn op_schema() -> Value {
    let mut schema = full_op_schema();
    if !crate::blocks::enabled() {
        if let Some(ops) = schema["ops"].as_array_mut() {
            ops.retain(|o| !BLOCK_OPS.iter().any(|b| o["op"] == *b));
        }
        if let Some(t) = schema["targets"]["read_only"].as_array_mut() {
            t.retain(|x| !x.as_str().is_some_and(|s| s.starts_with("blocks")));
        }
    }
    schema
}

fn full_op_schema() -> Value {
    json!({
        "format": "xlsx",
        "targets": {
            "a1": ["Sheet1!B4", "'Q3 Model'!B4:D9", "Sheet1 (whole sheet)"],
            "table": ["table:Revenue", "table:Revenue/col:Q3", "table:Revenue/col:Q3/row:EBITDA"],
            "name": ["name:TaxRate"],
            "semantic": [{"sheet": "Model", "row": "EBITDA", "col": "Q3"}],
            "read_only": ["names", "validations", "validations:Sheet1", "conditional_formats", "conditional_formats:Sheet1", "charts", "charts:Sheet1", "chart:xl/charts/chart1.xml", "chart:1", "images", "images:Sheet1", "pivots", "pivots:Sheet1", "errors", "errors:Sheet1", "styles:Sheet1!A1:D9", "styles:Sheet1", "tables", "sheet:Sheet1", "parts", "part:xl/workbook.xml", "blocks", "blocks:Sheet1"]
        },
        "ops": [
            {"op": "set", "target": "Sheet1!B4", "value": 42, "note": "value: number | string | bool | null. Strings starting with '=' are stored as text."},
            {"op": "set_formula", "target": "Sheet1!B5", "formula": "=SUM(B2:B4)"},
            {"op": "set_range", "target": "Sheet1!B2:C3", "values": [[1, 2], [3, "x"]]},
            {"op": "insert_rows", "sheet": "Sheet1", "before": 5, "count": 1, "format_from": "above", "grow_adjacent": false, "note": "format_from: above (default) | below | none; new cells take the neighbour row's cell styles, custom height and row style. grow_adjacent (default false = Excel): true also extends ranges that END on the row just above (names, validations, conditional formats, chart series, formula ranges such as SUM(B5:B6); at least 2 rows tall). Use it to add a row at the end of a block; the receipt warns about such ranges when it is false"},
            {"op": "delete_rows", "sheet": "Sheet1", "start": 5, "count": 1, "allow_ref_errors": false},
            {"op": "insert_cols", "sheet": "Sheet1", "before": "C", "count": 1, "format_from": "left", "grow_adjacent": false, "note": "format_from: left (default) | right | none; new cells take the neighbour column's cell styles and <col> width/style. grow_adjacent: as for insert_rows, for ranges ending on the column just left"},
            {"op": "delete_cols", "sheet": "Sheet1", "start": "C", "count": 1, "allow_ref_errors": false},
            {"op": "rename_sheet", "sheet": "Sheet1", "to": "Model"},
            {"op": "append_table_row", "table": "Revenue", "values": {"Product": "New", "Units": 10}},
            {"op": "copy_format", "from": "Sheet1!B2", "to": "Sheet1!B3:B9", "what": ["all"], "note": "what: all (default; reuses the source style) or any of number_format, font, fill, border, alignment, protection. A range 'from' is tiled over 'to'."},
            {"op": "set_number_format", "target": "Sheet1!C2:C9", "format": "0.00%"},
            {"op": "set_style", "target": "Sheet1!A1:D1", "bold": true, "italic": false, "underline": "single", "strike": false, "font_name": "Calibri", "font_size": 12, "font_color": "#1F3864", "fill": "#FFF2CC", "number_format": "$#,##0.00", "horizontal": "center", "vertical": "center", "wrap": true, "border": "thin", "locked": true, "hidden": false, "note": format!("give at least one field; fill: colour or null for none; border applies to all four sides; {}", crate::read_more::COPY_RULE)},
            {"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "values": "Model!$C$2:$E$2", "categories": "Model!$C$1:$E$1", "name": "Model!$A$2", "note": "chart: part name, chart title, or {\"sheet\": \"Model\", \"title\"?, \"index\"?: 0-based}; series: 0-based index or series name; give at least one of values / categories / name (sheet-qualified, one row or column). Cached points are rewritten from the cells; read(\"charts\") lists every series."},
            {"op": "replace_image", "sheet": "Model", "image": "H20", "path": "new-logo.png", "note": "image: picture name, 0-based index on the sheet, or its anchor cell; path (a file; relative paths resolve against the working directory) or data (base64). PNG, JPEG or GIF only. Size, position and crop are kept; a media part shared with other pictures is copied so only this picture changes. read(\"images\") lists pictures."},
            {"op": "add_sheet", "name": "Assumptions", "after": "Sheet1", "note": "after: optional; default is the end"},
            {"op": "delete_sheet", "sheet": "Scratch", "allow_ref_errors": false, "note": "refused when formulas or names use the sheet, unless allow_ref_errors"},
            {"op": "set_column_width", "sheet": "Sheet1", "col": "B:D", "width": 14, "note": "width in characters, as in Excel"},
            {"op": "freeze_panes", "sheet": "Sheet1", "cell": "B2", "note": "first unfrozen cell; \"A1\" unfreezes"},
            {"op": "set_font", "target": "Sheet1!A1:D1", "bold": true, "italic": false},
            {"op": "add_data_validation", "target": "Sheet1!C3", "type": "list", "values": ["Low", "Medium", "High"], "note": "type: list (values or source range) | whole | decimal | date | time | textLength (operator, formula1, formula2) | custom (formula1). allow_blank, in_cell_dropdown, show_input, show_error default to true, as in Excel"},
            {"op": "set_defined_name", "name": "RevenueRows", "refers_to": "'Q3 Model'!$A$5:$D$7", "scope": "Q3 Model", "note": "creates or updates a defined name; refers_to: sheet-qualified absolute range or formula; scope: optional sheet for a sheet-local name (omit for workbook-wide). read(\"names\") lists names"},
            {"op": "delete_defined_name", "name": "OldRange", "scope": "Q3 Model", "allow_ref_errors": false, "note": "refused while formulas use the name, unless allow_ref_errors"},
            {"op": "set_validation_range", "sheet": "Sheet1", "from": "B5:B6", "to": "B5:B7", "note": "changes the cells an existing data validation applies to; from = its whole current range (read(\"validations:Sheet1\")); several areas: \"B5:B7 D5:D7\""},
            {"op": "set_conditional_format_range", "sheet": "Sheet1", "from": "D5:D6", "to": "D5:D7", "note": "changes the cells existing conditional formatting applies to; from = its whole current range (read(\"conditional_formats:Sheet1\"))"},
            {"op": "add_chart", "sheet": "Sheet1", "anchor": "F2", "type": "column", "title": "Revenue", "series": [{"values": "Sheet1!B2:B5", "categories": "Sheet1!A2:A5", "name": "Sheet1!B1"}], "note": "type: column | bar | line | pie; width_cm/height_cm default 15 x 7.5; no cached points are written (Excel and LibreOffice read the cells)"},
            {"op": "add_row", "block": "Sheet1!A5:D9", "values": {"Product": "New", "Units": 10, "Price": 4.5}, "position": "end", "override_formulas": false, "note": "adds one row to a block that outline lists with axis rows. block: its data range, a cell inside it, or table:Name. values: {column label: value} or an array for the columns that are not formulas (or one item per column, null for formula columns). Formula columns are copied from the row above, formats too; totals, names, validations, conditional formats and chart series that cover the block grow with it, and the receipt lists each one. position: \"end\" (default) or the sheet row the new row takes inside the block. Refused for ambiguous areas"},
            {"op": "add_col", "block": "Model!B1:E5", "values": {"Metric": "Q5", "Revenue": 150}, "position": "end", "override_formulas": false, "note": "the same for a block with axis cols (records are columns, e.g. periods): values are keyed by the row labels; position: \"end\" or the column letter the new column takes"}
        ],
        "common": {
            "id": "optional string; retries with the same id are skipped",
            "acknowledge_protection": "set, set_formula, set_range and the formatting ops only: true to edit a protected sheet's locked cells (values) or its formatting anyway; the protection itself is never removed. Only after the user asked for that change.",
            "allow_pivot_overwrite": "set, set_formula and set_range only: true to write inside a pivot table's range anyway. Excel replaces those cells when the pivot refreshes, so edit the pivot's source instead (read(\"pivots\") names it) unless the user asked for exactly this.",
            "allow_length_mismatch": "chart_repoint only: true to leave a series with a different number of values and categories."
        }
    })
}

pub(crate) fn with(base: &Value, key: &str, v: Value) -> Value {
    let mut o = base.clone();
    o[key] = v;
    o
}

pub(crate) fn invalid(why: impl Into<String>) -> Refusal {
    Refusal::new(RefusalKind::InvalidOp, why)
}

fn check_fields(op: &Value) -> Result<&'static str> {
    let obj = op
        .as_object()
        .ok_or_else(|| invalid("each op must be a JSON object like {\"op\": \"set\", ...}"))?;
    let name = obj.get("op").and_then(|v| v.as_str()).ok_or_else(|| {
        invalid(format!(
            "missing \"op\"; supported ops: {}",
            specs().map(|s| s.0).collect::<Vec<_>>().join(", ")
        ))
    })?;
    let Some((spec_name, req, optional)) = specs().find(|s| s.0 == name) else {
        // Another op name is only offered for a near-miss spelling whose
        // fields the caller's op already fits. Anything further away would
        // carry the caller's params into an op they did not mean.
        let typed = name.to_ascii_lowercase().replace('-', "_");
        let near = specs()
            .map(|s| (crate::addr::distance(&typed, s.0), s))
            .filter(|(d, s)| *d <= 2 && d * 3 <= s.0.len())
            .min_by_key(|(d, _)| *d)
            .map(|(_, s)| s);
        let Some((c, creq, copt)) = near else {
            return Err(invalid(format!(
                "unknown op '{name}'. Supported: {}",
                specs().map(|s| s.0).collect::<Vec<_>>().join(", ")
            )));
        };
        let fits = obj.keys().all(|k| {
            matches!(k.as_str(), "op" | "id")
                || creq.contains(&k.as_str())
                || copt.contains(&k.as_str())
                || escape_flags(c).contains(&k.as_str())
        });
        let mut r = invalid(format!("unknown op '{name}'. Did you mean '{c}'?"));
        if fits {
            r.options.push(FixOption::ops(
                format!("Use op '{c}'"),
                vec![with(op, "op", json!(c))],
            ));
        } else {
            let fields: Vec<String> = creq
                .iter()
                .map(|f| f.to_string())
                .chain(copt.iter().map(|f| format!("{f}?")))
                .collect();
            r.why
                .push_str(&format!(" Its fields: {}", fields.join(", ")));
        }
        return Err(r);
    };
    let escapes = escape_flags(spec_name);
    for k in escapes {
        if let Some(v) = obj.get(*k) {
            if !v.is_boolean() {
                return Err(invalid(format!("\"{k}\" must be true or false")).at(k.to_string()));
            }
        }
    }
    let allowed: Vec<&str> = req
        .iter()
        .chain(optional.iter())
        .chain(escapes.iter())
        .copied()
        .chain(["op", "id"])
        .collect();
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            let mut r = invalid(format!(
                "op '{name}' does not take field '{k}'. Fields: {}",
                req.iter()
                    .chain(optional.iter())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .at(k.clone());
            let cands = closest(
                k,
                allowed.iter().copied().filter(|a| !obj.contains_key(*a)),
                1,
            );
            for c in cands {
                if crate::addr::distance(k, &c) <= 3 {
                    let mut o = op.clone();
                    let v = o.as_object_mut().unwrap().remove(k).unwrap_or(Value::Null);
                    o[c.as_str()] = v;
                    r.options
                        .push(FixOption::ops(format!("Rename '{k}' to '{c}'"), vec![o]));
                }
            }
            let mut o = op.clone();
            o.as_object_mut().unwrap().remove(k);
            r.options
                .push(FixOption::ops(format!("Drop '{k}'"), vec![o]));
            return Err(r);
        }
    }
    for k in req.iter() {
        if !obj.contains_key(*k) {
            return Err(invalid(format!(
                "op '{name}' needs field '{k}'. Example: {}",
                op_schema()["ops"]
                    .as_array()
                    .and_then(|a| a.iter().find(|o| o["op"] == *spec_name))
                    .map(|o| o.to_string())
                    .unwrap_or_default()
            )));
        }
    }
    Ok(spec_name)
}

pub(crate) fn to_newval(v: &Value) -> std::result::Result<NewVal, String> {
    Ok(match v {
        Value::Null => NewVal::Empty,
        Value::Bool(b) => NewVal::Bool(*b),
        Value::Number(n) => {
            let f = n.as_f64().ok_or("number out of range")?;
            if !f.is_finite() {
                return Err("number must be finite".into());
            }
            NewVal::Num(f)
        }
        Value::String(s) => NewVal::Str(s.clone()),
        other => {
            return Err(format!(
                "cell values must be a number, string, bool or null; got {other}"
            ))
        }
    })
}

fn newval_json(v: &NewVal) -> Value {
    match v {
        NewVal::Num(n) => crate::model::num_json(*n),
        NewVal::Str(s) => json!(s),
        NewVal::Bool(b) => json!(b),
        NewVal::Formula(f) => json!(format!("={f}")),
        NewVal::Empty => Value::Null,
    }
}

/// `s` is exactly one reference (optionally sheet-qualified), e.g. "'Plan'!$A$5:$D$7".
fn looks_like_reference(s: &str) -> bool {
    let toks = tokenize(s);
    let real: Vec<_> = toks
        .iter()
        .filter(|t| !matches!(t.kind, TokKind::Space))
        .collect();
    real.len() == 1 && matches!(real[0].kind, TokKind::Ref { area: Some(_), .. })
}

/// Receipt warning about ranges that end right before an insertion.
fn adjacent_warning(
    found: &[String],
    op: &Value,
    axis: Axis,
    at: u32,
    count: u32,
    grow: bool,
) -> String {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let list: Vec<&str> = found
        .iter()
        .map(|f| f.as_str())
        .filter(|f| seen.insert(f))
        .collect();
    const SHOW: usize = 15;
    let mut shown = list
        .iter()
        .take(SHOW)
        .copied()
        .collect::<Vec<_>>()
        .join("; ");
    if list.len() > SHOW {
        shown.push_str(&format!("; and {} more", list.len() - SHOW));
    }
    let (word, last, new) = match axis {
        Axis::Row => (
            "row",
            (at - 1).to_string(),
            format!("{}:{}", at, at + count - 1),
        ),
        Axis::Col => (
            "column",
            col_letters(at - 1),
            format!("{}:{}", col_letters(at), col_letters(at + count - 1)),
        ),
    };
    if grow {
        format!(
            "grow_adjacent: {} range(s) that ended on {word} {last} were extended to cover the inserted {new} (locations as before the insert): {shown}",
            list.len()
        )
    } else {
        let mut retry = op.clone();
        retry["grow_adjacent"] = json!(true);
        format!(
            "{} range(s) end on {word} {last}, right before the inserted {new}, and were NOT extended (Excel semantics), so they do not cover the new {word}(s) (locations as before the insert): {shown}. To include them, plan/apply this insert again on the unedited file (undo first in a session) with \"grow_adjacent\": true ({retry}), or fix each one with set_defined_name, set_validation_range, set_conditional_format_range, chart_repoint or set_formula",
            list.len()
        )
    }
}

/// Ops that address cells through a sheet-qualified `target`.
const TARGET_OPS: &[&str] = &[
    "set",
    "set_formula",
    "set_range",
    "set_number_format",
    "set_style",
    "set_font",
    "add_data_validation",
];

fn same_ref(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().replace('$', "").to_ascii_uppercase();
    n(a) == n(b)
}

/// Accept `sheet` + `cell` / `range` as another way to write a sheet-qualified
/// `target` (and `sheet` as the default sheet of `copy_format`'s `from` / `to`).
/// Agents guess this form often; it is rewritten to the canonical op before
/// the field check. Refused only when the two forms disagree.
pub(crate) fn normalize_target_form(op: &Value) -> Result<std::borrow::Cow<'_, Value>> {
    use std::borrow::Cow;
    let Some(obj) = op.as_object() else {
        return Ok(Cow::Borrowed(op));
    };
    let name = obj.get("op").and_then(|v| v.as_str()).unwrap_or_default();
    let sheet = obj.get("sheet").and_then(|v| v.as_str());
    let qualify = |a1: &str, sheet: Option<&str>| -> String {
        match sheet {
            Some(s) if !a1.contains('!') => format!("{}!{}", quote_sheet(s), a1.trim()),
            _ => a1.trim().to_string(),
        }
    };
    if name == "copy_format" {
        let Some(s) = sheet else {
            return Ok(Cow::Borrowed(op));
        };
        let mut o = obj.clone();
        o.remove("sheet");
        for k in ["from", "to"] {
            if let Some(Value::String(v)) = obj.get(k) {
                if !v.contains(':') || Rect::parse(v).is_some() {
                    o.insert(k.into(), json!(qualify(v, Some(s))));
                }
            }
        }
        return Ok(Cow::Owned(Value::Object(o)));
    }
    if !TARGET_OPS.contains(&name) {
        return Ok(Cow::Borrowed(op));
    }
    let cell = obj.get("cell").and_then(|v| v.as_str());
    let range = obj.get("range").and_then(|v| v.as_str());
    if sheet.is_none() && cell.is_none() && range.is_none() {
        return Ok(Cow::Borrowed(op));
    }
    let strip = |keep: &str| -> Value {
        let mut o = obj.clone();
        for k in ["sheet", "cell", "range", "target"] {
            if k != keep {
                o.remove(k);
            }
        }
        if keep != "target" {
            if let Some(v) = o.remove(keep) {
                let v = v.as_str().map(|a| qualify(a, sheet)).unwrap_or_default();
                o.insert("target".into(), json!(v));
            }
        }
        Value::Object(o)
    };
    let conflict = |a: &str, b: &str| -> Refusal {
        let mut r = invalid(format!(
            "op '{name}' gives the cells twice and they disagree: \"{a}\" is {} but \"{b}\" is {}. Give one sheet-qualified \"target\" such as \"Sheet1!B4\"",
            obj[a], obj[b]
        ))
        .at(b.to_string());
        for keep in [a, b] {
            if keep != "sheet" {
                r.options
                    .push(FixOption::ops(format!("Use \"{keep}\""), vec![strip(keep)]));
            }
        }
        r
    };
    if let (Some(c), Some(r)) = (cell, range) {
        if !same_ref(c, r) {
            return Err(conflict("cell", "range"));
        }
    }
    let loc_key = if cell.is_some() { "cell" } else { "range" };
    let loc = cell.or(range);
    let mut o = obj.clone();
    for k in ["sheet", "cell", "range"] {
        o.remove(k);
    }
    match obj.get("target") {
        Some(Value::String(t)) => {
            let (t_sheet, t_ref) = match crate::refmap::split_qualified(t) {
                Some((s, r)) => (Some(s), r),
                None => (None, t.trim().to_string()),
            };
            if let Some(l) = loc {
                let l_ref = crate::refmap::split_qualified(l)
                    .map(|(_, r)| r)
                    .unwrap_or_else(|| l.trim().to_string());
                if !same_ref(&t_ref, &l_ref) {
                    return Err(conflict("target", loc_key));
                }
            }
            match (&t_sheet, sheet) {
                (Some(ts), Some(s)) if !same_sheet(ts, s) => {
                    return Err(conflict("target", "sheet"));
                }
                // a bare sheet name as target stays a whole-sheet target
                (None, Some(s))
                    if !(t.trim().starts_with("table:")
                        || t.trim().starts_with("name:")
                        || same_sheet(t.trim(), s)) =>
                {
                    o.insert("target".into(), json!(qualify(t, Some(s))));
                }
                _ => {}
            }
        }
        Some(_) => return Ok(Cow::Borrowed(op)),
        None => {
            let Some(l) = loc else {
                // only `sheet`: a whole-sheet target, as written
                let s = sheet.unwrap_or_default();
                o.insert("target".into(), json!(s));
                return Ok(Cow::Owned(Value::Object(o)));
            };
            if let (Some((ls, _)), Some(s)) = (crate::refmap::split_qualified(l), sheet) {
                if !same_sheet(&ls, s) {
                    return Err(conflict(loc_key, "sheet"));
                }
            }
            o.insert("target".into(), json!(qualify(l, sheet)));
        }
    }
    Ok(Cow::Owned(Value::Object(o)))
}

impl XlsxEngine {
    pub(crate) fn apply_op(&mut self, op: &Value, idx: usize, receipt: &mut Receipt) -> Result<()> {
        let normalized = normalize_target_form(op)?;
        let op: &Value = &normalized;
        let name = check_fields(op)?;
        match name {
            "set" => self.op_set(op, idx, receipt, false),
            "set_formula" => self.op_set(op, idx, receipt, true),
            "set_range" => self.op_set_range(op, idx, receipt),
            "insert_rows" => self.op_structural(op, idx, receipt, Axis::Row, false),
            "delete_rows" => self.op_structural(op, idx, receipt, Axis::Row, true),
            "insert_cols" => self.op_structural(op, idx, receipt, Axis::Col, false),
            "delete_cols" => self.op_structural(op, idx, receipt, Axis::Col, true),
            "rename_sheet" => self.op_rename(op, idx, receipt),
            "append_table_row" => self.op_append(op, idx, receipt),
            "copy_format" => self.op_copy_format(op, idx, receipt),
            "set_style" => self.op_set_style(op, idx, receipt, false),
            "set_number_format" => {
                // Accept presets (currency0, percent, ...) as well as format codes.
                let op = crate::style_ops::resolve_number_format_preset(op)?;
                self.op_set_style(&op, idx, receipt, true)
            }
            "chart_repoint" => self.op_chart_repoint(op, idx, receipt),
            "replace_image" => self.op_replace_image(op, idx, receipt),
            "add_sheet" => self.op_add_sheet(op, idx, receipt),
            "delete_sheet" => self.op_delete_sheet(op, idx, receipt),
            "set_column_width" => self.op_set_column_width(op, idx, receipt),
            "freeze_panes" => self.op_freeze_panes(op, idx, receipt),
            "add_data_validation" => self.op_add_validation(op, idx, receipt),
            "add_chart" => self.op_add_chart(op, idx, receipt),
            "set_font" => self.op_set_font(op, idx, receipt),
            "set_defined_name" => self.op_set_defined_name(op, idx, receipt),
            "delete_defined_name" => self.op_delete_defined_name(op, idx, receipt),
            "set_validation_range" => self.op_set_validation_range(op, idx, receipt),
            "set_conditional_format_range" => {
                self.op_set_conditional_format_range(op, idx, receipt)
            }
            "add_row" => self.op_add_record(op, idx, receipt, Axis::Row),
            "add_col" => self.op_add_record(op, idx, receipt, Axis::Col),
            _ => Err(invalid("unsupported op")),
        }
    }

    fn resolve_target(&self, op: &Value) -> Result<Resolved> {
        let base = op.clone();
        let retarget = move |t: &str| -> Option<FixOption> {
            Some(FixOption::ops(
                format!("Use {t}"),
                vec![with(&base, "target", json!(t))],
            ))
        };
        resolve(&self.wb, &op["target"], &retarget)
    }

    /// Refuse writes to protected, merged-interior, array or table-header cells.
    fn check_writable(&self, si: usize, r: u32, c: u32, op: &Value) -> Result<()> {
        let sd = self.wb.data(si);
        let sheet = &self.wb.sheets[si].name;
        let loc = qcell(sheet, r, c);
        let ack = op["acknowledge_protection"].as_bool().unwrap_or(false);
        if sd.protection.is_some() && !ack {
            let style = sd.get(r, c).map(|x| x.style).unwrap_or(0);
            if self.wb.styles.locked(style) {
                let unlocked: Vec<String> = sd
                    .cells
                    .iter()
                    .filter(|(_, x)| !self.wb.styles.locked(x.style))
                    .take(20)
                    .map(|(&(rr, cc), _)| cell_name(rr, cc))
                    .collect();
                let mut why = format!(
                    "'{sheet}' is protected and {} is a locked cell",
                    cell_name(r, c)
                );
                if unlocked.is_empty() {
                    why.push_str("; the sheet has no unlocked input cells. Ask the user to unprotect the sheet");
                } else {
                    why.push_str(&format!(". Unlocked input cells: {}", unlocked.join(", ")));
                }
                let mut rf = Refusal::new(RefusalKind::ProtectedContent, why).at(loc);
                if op.get("target").is_some() {
                    for u in unlocked.iter().take(3) {
                        rf.options.push(FixOption::ops(
                            format!("Write to unlocked input cell {u} instead"),
                            vec![with(
                                op,
                                "target",
                                json!(format!("{}!{u}", quote_sheet(sheet))),
                            )],
                        ));
                    }
                }
                rf.why.push_str(". Writing a locked cell anyway keeps the sheet protected; do it only if the user asked to change this cell");
                rf.options.push(FixOption::ops(
                    "Write the locked cell anyway and keep the sheet protected (protection settings unchanged)",
                    vec![with(op, "acknowledge_protection", json!(true))],
                ));
                return Err(rf);
            }
        }
        if let Some(m) = sd.merged_at(r, c) {
            if (m.r1, m.c1) != (r, c) {
                let anchor = qcell(sheet, m.r1, m.c1);
                let mut rf = Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "{} is inside merged range {}; only its top-left cell {} holds a value",
                        cell_name(r, c),
                        m.a1(),
                        cell_name(m.r1, m.c1)
                    ),
                )
                .at(loc);
                if op.get("target").is_some() && op["op"] != "set_range" {
                    rf.options.push(FixOption::ops(
                        format!("Write to {anchor}"),
                        vec![with(op, "target", json!(anchor))],
                    ));
                }
                return Err(rf);
            }
        }
        for &(ar, ac, rect) in &sd.arrays {
            {
                if rect.contains(r, c) {
                    return Err(Refusal::new(
                        RefusalKind::UnsupportedStructure,
                        format!(
                            "{} is part of the array formula in {} ({}); change the whole array instead",
                            cell_name(r, c),
                            cell_name(ar, ac),
                            rect.a1()
                        ),
                    )
                    .at(loc));
                }
            }
        }
        self.check_pivot_owned(si, r, c, op)?;
        if let Some(t) = self.wb.table_at(si, r, c) {
            if t.header_rows > 0 && r < t.rect.r1 + t.header_rows {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "{} is a header cell of table {}; renaming table columns is not supported because structured references use the header text",
                        cell_name(r, c),
                        t.name
                    ),
                )
                .at(loc));
            }
        }
        Ok(())
    }

    /// Warning for locked cells written on a protected sheet under
    /// `acknowledge_protection`.
    fn locked_write_warning(&self, si: usize, cells: &[(u32, u32)], op: &Value) -> Option<String> {
        let sd = self.wb.data(si);
        if sd.protection.is_none() || !op["acknowledge_protection"].as_bool().unwrap_or(false) {
            return None;
        }
        let locked: Vec<String> = cells
            .iter()
            .filter(|(r, c)| {
                self.wb
                    .styles
                    .locked(sd.get(*r, *c).map(|x| x.style).unwrap_or(0))
            })
            .map(|(r, c)| cell_name(*r, *c))
            .collect();
        if locked.is_empty() {
            return None;
        }
        Some(format!(
            "'{}' is protected; locked cell(s) {} were written as requested (acknowledge_protection) and the sheet protection was left unchanged",
            self.wb.sheets[si].name,
            locked.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
        ))
    }

    /// Validate a formula; returns it without the leading '='.
    fn validate_formula(&self, raw: &str, si: usize, r: u32, c: u32, op: &Value) -> Result<String> {
        let f = raw.trim();
        let f = f.strip_prefix('=').unwrap_or(f).to_string();
        let loc = qcell(&self.wb.sheets[si].name, r, c);
        if let Some(p) = syntax_problem(&f) {
            return Err(invalid(format!("the formula '{raw}' cannot be read: {p}")).at(loc));
        }
        let toks = tokenize(&f);
        let has_let = toks
            .iter()
            .any(|t| matches!(&t.kind, TokKind::Func(n) if matches!(n.to_ascii_uppercase().trim_start_matches("_XLFN.").trim_start_matches("_XLPM."), "LET" | "LAMBDA")));
        let fix = |t: &crate::formula::Token, rep: &str| -> Value {
            let nf = format!("={}{}{}", &f[..t.start], rep, &f[t.end..]);
            with(op, "formula", json!(nf))
        };
        for t in &toks {
            match &t.kind {
                TokKind::Func(n) => {
                    let defined = self.wb.name(n, Some(si)).is_some();
                    if !known_function(n) && !defined && !has_let {
                        let cands = closest(&n.to_ascii_uppercase(), FUNCTIONS.iter().copied(), 3);
                        let mut rf = invalid(format!(
                            "'{n}' is not an Excel function, so Excel would show #NAME?. Did you mean {}?",
                            cands.join(" or ")
                        ))
                        .at(loc.clone());
                        for cnd in cands {
                            rf.options
                                .push(FixOption::ops(format!("Use {cnd}"), vec![fix(t, &cnd)]));
                        }
                        return Err(rf);
                    }
                }
                TokKind::Ref {
                    sheet: Some(sr), ..
                }
                | TokKind::Name {
                    sheet: Some(sr), ..
                } => {
                    if sr.book.is_some() {
                        continue;
                    }
                    for s in std::iter::once(&sr.first).chain(sr.last.iter()) {
                        if self.wb.sheet_index(s).is_none() {
                            let cands = closest(s, self.wb.sheet_names(), 3);
                            let mut rf = Refusal::new(
                                RefusalKind::TargetNotFound,
                                format!(
                                    "the formula refers to sheet '{s}', which does not exist. Sheets: {}",
                                    self.wb.sheet_names().join(", ")
                                ),
                            )
                            .at(loc.clone());
                            for cnd in cands {
                                let txt = &f[t.start..t.end];
                                let rest = &txt[sr.raw.len()..];
                                rf.options.push(FixOption::ops(
                                    format!("Use sheet '{cnd}'"),
                                    vec![fix(t, &format!("{}{rest}", quote_sheet(&cnd)))],
                                ));
                            }
                            return Err(rf);
                        }
                    }
                }
                TokKind::Name { sheet: None, name } => {
                    if has_let {
                        continue;
                    }
                    if self.wb.name(name, Some(si)).is_none() && self.wb.table(name).is_none() {
                        let mut pool: Vec<&str> = self
                            .wb
                            .names
                            .iter()
                            .map(|d| d.name.as_str())
                            .filter(|n| !n.starts_with("_xlnm"))
                            .collect();
                        pool.extend(self.wb.tables.iter().map(|t| t.name.as_str()));
                        let cands = if pool.is_empty() {
                            vec![]
                        } else {
                            closest(name, pool, 3)
                        };
                        let mut rf = invalid(format!(
                            "'{name}' is not a defined name, table or cell reference, so Excel would show #NAME?{}",
                            if cands.is_empty() { String::new() } else { format!(". Close names: {}", cands.join(", ")) }
                        ))
                        .at(loc.clone());
                        for cnd in cands {
                            rf.options
                                .push(FixOption::ops(format!("Use {cnd}"), vec![fix(t, &cnd)]));
                        }
                        return Err(rf);
                    }
                }
                TokKind::Struct { table, spec } => {
                    let tb = match table {
                        Some(n) => match self.wb.table(n) {
                            Some(t) => t,
                            None => {
                                let cands = closest(n, self.wb.tables.iter().map(|t| t.name.as_str()), 3);
                                let mut rf = Refusal::new(
                                    RefusalKind::TargetNotFound,
                                    format!("there is no table named '{n}'"),
                                )
                                .at(loc.clone());
                                for cnd in cands {
                                    rf.options.push(FixOption::ops(
                                        format!("Use table {cnd}"),
                                        vec![fix(t, &format!("{cnd}{spec}"))],
                                    ));
                                }
                                return Err(rf);
                            }
                        },
                        None => match self.wb.table_at(si, r, c) {
                            Some(t) => t,
                            None => {
                                return Err(invalid(format!(
                                    "'{spec}' has no table name and {} is not inside a table; write it as TableName{spec}",
                                    cell_name(r, c)
                                ))
                                .at(loc))
                            }
                        },
                    };
                    if let Some(s) = parse_struct_spec(spec) {
                        if let Some((a, b)) = &s.cols {
                            for col in [a, b] {
                                if tb.col_index(col).is_none() {
                                    let cands =
                                        closest(col, tb.columns.iter().map(|c| c.name.as_str()), 3);
                                    let mut rf = Refusal::new(
                                        RefusalKind::TargetNotFound,
                                        format!(
                                            "table {} has no column '{col}'. Columns: {}",
                                            tb.name,
                                            tb.columns
                                                .iter()
                                                .map(|c| c.name.as_str())
                                                .collect::<Vec<_>>()
                                                .join(", ")
                                        ),
                                    )
                                    .at(loc.clone());
                                    for cnd in cands {
                                        let txt = f[t.start..t.end].replace(col.as_str(), &cnd);
                                        rf.options.push(FixOption::ops(
                                            format!("Use column {cnd}"),
                                            vec![fix(t, &txt)],
                                        ));
                                    }
                                    return Err(rf);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(f)
    }

    fn record(
        receipt: &mut Receipt,
        op: usize,
        loc: String,
        what: &str,
        before: Value,
        after: Value,
        cause: Cause,
    ) {
        receipt.items.push(ItemChange {
            location: loc,
            what: what.into(),
            before: if before.is_null() { None } else { Some(before) },
            after: if after.is_null() { None } else { Some(after) },
            cause,
            op: Some(op),
        });
    }

    /// Write cells (shared by set / set_formula / set_range). `writes` are validated.
    fn write_cells(
        &mut self,
        si: usize,
        writes: Vec<(u32, u32, NewVal)>,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let sheet = self.wb.sheets[si].name.clone();
        let sd = self.wb.sheets[si].data.clone();
        let mut patches: BTreeMap<(u32, u32), Patch> = BTreeMap::new();
        let written: BTreeSet<(u32, u32)> = writes.iter().map(|w| (w.0, w.1)).collect();
        let mut removed_formulas: Vec<(u32, u32)> = vec![];
        let mut new_formulas: Vec<(usize, u32, u32)> = vec![];
        for (r, c, val) in &writes {
            let old = sd.get(*r, *c);
            let loc = qcell(&sheet, *r, *c);
            let old_val = old.map(|o| o.value.to_json()).unwrap_or(Value::Null);
            let old_f = old.and_then(|o| o.formula.clone());
            match val {
                NewVal::Formula(f) => {
                    let before = old_f
                        .clone()
                        .map(|x| json!(format!("={x}")))
                        .unwrap_or(old_val.clone());
                    Self::record(
                        receipt,
                        idx,
                        loc.clone(),
                        "formula",
                        before,
                        json!(format!("={f}")),
                        Cause::Requested,
                    );
                    new_formulas.push((si, *r, *c));
                }
                _ => {
                    if let Some(of) = &old_f {
                        Self::record(
                            receipt,
                            idx,
                            loc.clone(),
                            "formula",
                            json!(format!("={of}")),
                            Value::Null,
                            Cause::Requested,
                        );
                        receipt.warnings.push(format!(
                            "{loc} held the formula ={of}; it was replaced by a constant"
                        ));
                        removed_formulas.push((*r, *c));
                    }
                    if let NewVal::Str(s) = val {
                        if s.starts_with('=') {
                            receipt.warnings.push(format!(
                                "{loc}: the value \"{s}\" starts with '=' and was stored as text; use set_formula to write a formula"
                            ));
                        }
                    }
                    let before = if old_f.is_some() && !old.is_some_and(|o| o.cached) {
                        Value::Null
                    } else {
                        old_val
                    };
                    Self::record(
                        receipt,
                        idx,
                        loc.clone(),
                        "value",
                        before,
                        newval_json(val),
                        Cause::Requested,
                    );
                }
            }
            patches.insert(
                (*r, *c),
                Patch::Write {
                    val: val.clone(),
                    style: None,
                },
            );
            self.stale.remove(&loc);
            // overwriting a shared-formula master: make the other members explicit
            if let Some(FType::Shared {
                si: sid,
                master: true,
                ..
            }) = old.map(|o| &o.ftype)
            {
                for (&(rr, cc), cell) in &sd.cells {
                    if let FType::Shared {
                        si: s2,
                        master: false,
                        ..
                    } = &cell.ftype
                    {
                        if s2 == sid && !written.contains(&(rr, cc)) {
                            if let Some(f) = &cell.formula {
                                patches.insert((rr, cc), Patch::Explicit(f.clone()));
                            }
                        }
                    }
                }
            }
        }
        let mut by_sheet = BTreeMap::new();
        by_sheet.insert(si, patches);
        self.patch_cells(by_sheet)?;
        if !removed_formulas.is_empty() {
            if let Some(cc) = self.wb.calc_chain.clone() {
                let id = self.wb.sheets[si].sheet_id;
                if let Some(new) =
                    crate::structural::rewrite_calc_chain(&self.pkg, &cc, |sid, r, c| {
                        if sid == id && removed_formulas.contains(&(r, c)) {
                            None
                        } else {
                            Some((r, c))
                        }
                    })?
                {
                    self.commit_parts(vec![(cc, new)])?;
                }
            }
        }
        for (s, r, c) in &new_formulas {
            self.stale.insert(qcell(&self.wb.sheets[*s].name, *r, *c));
        }
        let rects: Vec<(usize, Rect)> = writes
            .iter()
            .map(|(r, c, _)| (si, Rect::cell(*r, *c)))
            .collect();
        self.invalidate(&rects, &new_formulas, receipt, idx)
    }

    fn op_set(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        formula: bool,
    ) -> Result<()> {
        let res = self.resolve_target(op)?;
        let sheet = self.wb.sheets[res.sheet].name.clone();
        let opname = op["op"].as_str().unwrap_or("set");
        let name_target = op["target"]
            .as_str()
            .and_then(|t| t.trim().strip_prefix("name:"))
            .map(|n| n.trim().to_string());
        // `set` on name:X with a reference-looking value means "repoint the
        // name", which set_defined_name does; never offer to write the text
        // into the named cells.
        if let (Some(n), false) = (&name_target, formula) {
            let refish = op["value"].as_str().is_some_and(|v| {
                let v = v.trim().trim_start_matches('=');
                looks_like_reference(v) && (!res.rect.is_cell() || v.contains('!'))
            });
            if !res.rect.is_cell() || refish {
                let mut rf = invalid(format!(
                    "name:{n} refers to {}; '{opname}' writes a cell value there, it does not change what the name refers to{}",
                    qualified(&sheet, &res.rect),
                    if refish {
                        ". To repoint the name, use set_defined_name"
                    } else {
                        ". To fill the named cells use set_range with one value per cell"
                    }
                ))
                .at(format!("name:{n}"));
                if refish {
                    let v = op["value"].as_str().unwrap_or_default();
                    rf.options.push(FixOption::ops(
                        format!("Make {n} refer to {}", v.trim().trim_start_matches('=')),
                        vec![json!({"op": "set_defined_name", "name": n, "refers_to": v})],
                    ));
                }
                rf.options.push(FixOption::call(
                    format!("Read the cells of name:{n}"),
                    json!({"tool": "read", "target": format!("name:{n}")}),
                ));
                return Err(rf);
            }
        }
        if !res.rect.is_cell() {
            let mut rf = invalid(format!(
                "{} is a range of {} cells; '{opname}' writes one cell",
                qualified(&sheet, &res.rect),
                res.rect.cells(),
            ))
            .at(qualified(&sheet, &res.rect));
            // Filling a range is only offered when it overwrites nothing.
            let blank = res.rect.cells() <= 1000
                && !self
                    .wb
                    .data(res.sheet)
                    .cells
                    .range((res.rect.r1, 0)..=(res.rect.r2, u32::MAX))
                    .any(|(&(_, c), x)| {
                        c >= res.rect.c1
                            && c <= res.rect.c2
                            && (x.formula.is_some() || x.value != Val::Empty)
                    });
            if !formula && blank {
                let row: Vec<Value> = vec![op["value"].clone(); res.rect.cols() as usize];
                let values: Vec<Value> = vec![Value::Array(row); res.rect.rows() as usize];
                rf.options.push(FixOption::ops(
                    "Write the same value to every (empty) cell with set_range",
                    vec![json!({"op":"set_range","target": format!("{}!{}", quote_sheet(&sheet), res.rect.a1_range()),"values": values})],
                ));
            }
            if name_target.is_none() {
                rf.options.push(FixOption::ops(
                    format!(
                        "Write only the first cell {}",
                        cell_name(res.rect.r1, res.rect.c1)
                    ),
                    vec![with(
                        op,
                        "target",
                        json!(qcell(&sheet, res.rect.r1, res.rect.c1)),
                    )],
                ));
            }
            return Err(rf);
        }
        let (r, c) = (res.rect.r1, res.rect.c1);
        self.check_writable(res.sheet, r, c, op)?;
        receipt
            .warnings
            .extend(self.locked_write_warning(res.sheet, &[(r, c)], op));
        receipt
            .warnings
            .extend(self.pivot_write_warning(res.sheet, &[(r, c)], op));
        let val = if formula {
            let raw = op["formula"]
                .as_str()
                .ok_or_else(|| invalid("\"formula\" must be a string like \"=SUM(B2:B4)\""))?;
            NewVal::Formula(self.validate_formula(raw, res.sheet, r, c, op)?)
        } else {
            to_newval(&op["value"]).map_err(|e| invalid(e).at(qcell(&sheet, r, c)))?
        };
        self.write_cells(res.sheet, vec![(r, c, val)], idx, receipt)
    }

    fn op_set_range(&mut self, op: &Value, idx: usize, receipt: &mut Receipt) -> Result<()> {
        let res = self.resolve_target(op)?;
        let sheet = self.wb.sheets[res.sheet].name.clone();
        let rows = op["values"]
            .as_array()
            .ok_or_else(|| invalid("\"values\" must be a 2D array, e.g. [[1,2],[3,4]]"))?;
        let mut grid: Vec<Vec<Value>> = vec![];
        for row in rows {
            match row {
                Value::Array(a) => grid.push(a.clone()),
                other => grid.push(vec![other.clone()]),
            }
        }
        let h = grid.len() as u32;
        let w = grid.iter().map(|r| r.len()).max().unwrap_or(0) as u32;
        if h == 0 || w == 0 {
            return Err(invalid("\"values\" is empty"));
        }
        let fits = res.rect.rows() == h && res.rect.cols() == w;
        if !fits && !(res.whole_sheet) {
            let r2 = (res.rect.r1 + h - 1).min(MAX_ROW);
            let c2 = (res.rect.c1 + w - 1).min(MAX_COL);
            let fixed = format!(
                "{}!{}",
                quote_sheet(&sheet),
                Rect::new(res.rect.r1, res.rect.c1, r2, c2).a1_range()
            );
            let mut rf = invalid(format!(
                "target {} is {}x{} but values are {}x{} (rows x columns)",
                qualified(&sheet, &res.rect),
                res.rect.rows(),
                res.rect.cols(),
                h,
                w
            ))
            .at(qualified(&sheet, &res.rect));
            // Retargeting is only offered when the cells it adds outside the
            // requested target are empty: never suggest overwriting data
            // (e.g. a total row under a named range) the caller did not name.
            let grown = Rect::new(res.rect.r1, res.rect.c1, r2, c2);
            let spills = self
                .wb
                .data(res.sheet)
                .cells
                .range((grown.r1, 0)..=(grown.r2, u32::MAX))
                .any(|(&(r, c), x)| {
                    grown.contains(r, c)
                        && !res.rect.contains(r, c)
                        && (x.formula.is_some() || x.value != Val::Empty)
                });
            if !spills {
                rf.options.push(FixOption::ops(
                    format!("Target {fixed} to match the values"),
                    vec![with(op, "target", json!(fixed))],
                ));
            }
            return Err(rf);
        }
        let mut writes = vec![];
        for (i, row) in grid.iter().enumerate() {
            for (j, v) in row.iter().enumerate() {
                let r = res.rect.r1 + i as u32;
                let c = res.rect.c1 + j as u32;
                if r > MAX_ROW || c > MAX_COL {
                    return Err(invalid("values run past the edge of the sheet"));
                }
                let nv = to_newval(v).map_err(|e| invalid(e).at(qcell(&sheet, r, c)))?;
                self.check_writable(res.sheet, r, c, op)?;
                writes.push((r, c, nv));
            }
        }
        let cells: Vec<(u32, u32)> = writes.iter().map(|w| (w.0, w.1)).collect();
        receipt
            .warnings
            .extend(self.locked_write_warning(res.sheet, &cells, op));
        receipt
            .warnings
            .extend(self.pivot_write_warning(res.sheet, &cells, op));
        self.write_cells(res.sheet, writes, idx, receipt)
    }

    pub(crate) fn sheet_param(&self, op: &Value) -> Result<usize> {
        let name = op["sheet"]
            .as_str()
            .ok_or_else(|| invalid("\"sheet\" must be a sheet name"))?;
        self.wb.sheet_index(name).ok_or_else(|| {
            let cands = closest(name, self.wb.sheet_names(), 3);
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no sheet named '{name}'. Sheets: {}",
                    self.wb.sheet_names().join(", ")
                ),
            )
            .at(name.to_string());
            for c in cands {
                r.options.push(FixOption::ops(
                    format!("Use sheet '{c}'"),
                    vec![with(op, "sheet", json!(c))],
                ));
            }
            r
        })
    }

    fn op_structural(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        axis: Axis,
        delete: bool,
    ) -> Result<()> {
        self.op_structural_with(op, idx, receipt, axis, delete, None)
    }

    /// `op_structural` with [`Shift::no_grow`]: cells whose formulas keep
    /// Excel semantics even under `grow_adjacent` (used by add_row / add_col).
    pub(crate) fn op_structural_with(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        axis: Axis,
        delete: bool,
        no_grow: Option<Rect>,
    ) -> Result<()> {
        let si = self.sheet_param(op)?;
        let sheet = self.wb.sheets[si].name.clone();
        if !self.wb.sheets[si].is_worksheet {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!("'{sheet}' is a chart sheet, it has no rows or columns"),
            )
            .at(sheet));
        }
        let key = if delete { "start" } else { "before" };
        let max = if axis == Axis::Row { MAX_ROW } else { MAX_COL };
        let at = match (&op[key], axis) {
            (Value::Number(n), _) => n
                .as_u64()
                .filter(|&v| v >= 1 && v <= max as u64)
                .map(|v| v as u32),
            (Value::String(s), Axis::Col) => {
                letters_col(s.trim()).or_else(|| s.trim().parse().ok())
            }
            (Value::String(s), Axis::Row) => s.trim().parse().ok(),
            _ => None,
        }
        .filter(|&v| v >= 1 && v <= max)
        .ok_or_else(|| {
            invalid(format!(
                "\"{key}\" must be a {} between 1 and {max}",
                if axis == Axis::Row {
                    "row number"
                } else {
                    "column letter or number"
                }
            ))
        })?;
        let count = match &op["count"] {
            Value::Null => 1,
            Value::Number(n) => n
                .as_u64()
                .filter(|&c| c >= 1 && c <= max as u64)
                .ok_or_else(|| invalid("\"count\" must be a positive integer"))?
                as u32,
            _ => return Err(invalid("\"count\" must be a positive integer")),
        };
        let fmt_from = if delete {
            "none".to_string()
        } else {
            crate::format_ops::format_from(op, axis)?
        };
        if delete && at as u64 + count as u64 - 1 > max as u64 {
            return Err(invalid(format!(
                "cannot delete past the end of the sheet ({max})"
            )));
        }
        let allow = op["allow_ref_errors"].as_bool().unwrap_or(false);
        let grow = match &op["grow_adjacent"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => {
                return Err(invalid("\"grow_adjacent\" must be true or false")
                    .at("grow_adjacent")
                    .with_option(FixOption::ops(
                        "Grow ranges that end right before the new rows/columns",
                        vec![with(op, "grow_adjacent", json!(true))],
                    )))
            }
        };
        let what_word = if axis == Axis::Row { "rows" } else { "columns" };
        let span_label = |a: u32, n: u32| -> String {
            if axis == Axis::Row {
                format!("{}:{}", a, a + n - 1)
            } else {
                format!("{}:{}", col_letters(a), col_letters(a + n - 1))
            }
        };
        let loc = format!("{}!{}", quote_sheet(&sheet), span_label(at, count));
        let sd = self.wb.sheets[si].data.clone();
        let action = match (axis, delete) {
            (Axis::Row, false) => "insertRows",
            (Axis::Row, true) => "deleteRows",
            (Axis::Col, false) => "insertColumns",
            (Axis::Col, true) => "deleteColumns",
        };
        if sd.prohibits(action) {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                format!("'{sheet}' is protected and does not allow {} {what_word}; ask the user to unprotect it", if delete { "deleting" } else { "inserting" }),
            )
            .at(loc));
        }
        let mut shift = Shift {
            sheet: sheet.clone(),
            axis,
            at,
            count,
            delete,
            dead_cols: vec![],
            grow,
            no_grow,
        };
        // data must not be pushed off the sheet
        if !delete {
            let limit = max - count;
            if let Some((&(r, c), _)) = sd.cells.iter().find(|(&(r, c), x)| {
                (if axis == Axis::Row { r } else { c }) > limit
                    && (x.formula.is_some() || x.value != Val::Empty)
            }) {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "inserting {count} {what_word} would push {} off the end of the sheet",
                        cell_name(r, c)
                    ),
                )
                .at(loc));
            }
        }
        // array formulas cannot be split
        for &(r, c, rect) in &sd.arrays {
            {
                if shift.splits(&rect) {
                    return Err(Refusal::new(
                        RefusalKind::UnsupportedStructure,
                        format!(
                            "this would split the array formula in {} ({}); change the array first",
                            cell_name(r, c),
                            rect.a1()
                        ),
                    )
                    .at(loc));
                }
            }
        }
        for (pi, prect) in &self.wb.pivot_tables {
            if *pi == si && shift.splits(prect) {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!("this would cut through the pivot table at {}", prect.a1()),
                )
                .at(loc));
            }
        }
        // tables
        for t in self.wb.tables.iter().filter(|t| t.sheet == si) {
            if !delete {
                continue;
            }
            let dend = at + count - 1;
            match axis {
                Axis::Row => {
                    let hdr_end = t.rect.r1 + t.header_rows;
                    let hits_header = t.header_rows > 0 && at < hdr_end && dend >= t.rect.r1;
                    let tot_start = t.rect.r2 + 1 - t.totals_rows;
                    let hits_totals = t.totals_rows > 0 && dend >= tot_start && at <= t.rect.r2;
                    let data = t.data_rect();
                    let kills_data = data.is_some_and(|d| at <= d.r1 && dend >= d.r2);
                    if hits_header || hits_totals || kills_data {
                        let mut rf = Refusal::new(
                            RefusalKind::UnsupportedStructure,
                            format!(
                                "deleting {} would remove the {} of table {} ({})",
                                span_label(at, count),
                                if hits_header {
                                    "header row"
                                } else if hits_totals {
                                    "totals row"
                                } else {
                                    "last data rows"
                                },
                                t.name,
                                t.rect.a1()
                            ),
                        )
                        .at(loc.clone());
                        if let Some(d) = data {
                            let s = at.max(d.r1);
                            let e = dend.min(d.r2);
                            if s <= e && !(s == d.r1 && e == d.r2) {
                                let mut o = with(op, "start", json!(s));
                                o["count"] = json!(e - s + 1);
                                rf.options.push(FixOption::ops(
                                    format!("Delete only the table's data rows {s}:{e}"),
                                    vec![o],
                                ));
                            }
                        }
                        return Err(rf);
                    }
                }
                Axis::Col => {
                    if at <= t.rect.c1 && dend >= t.rect.c2 {
                        return Err(Refusal::new(
                            RefusalKind::UnsupportedStructure,
                            format!(
                                "deleting {} would remove every column of table {}",
                                span_label(at, count),
                                t.name
                            ),
                        )
                        .at(loc));
                    }
                    let dead: Vec<String> = t
                        .columns
                        .iter()
                        .enumerate()
                        .filter(|(k, _)| {
                            let c = t.rect.c1 + *k as u32;
                            c >= at && c <= dend
                        })
                        .map(|(_, c)| c.name.clone())
                        .collect();
                    if !dead.is_empty() {
                        shift.dead_cols.push(DeadCols {
                            table: t.name.clone(),
                            sheet: sheet.clone(),
                            all: t.columns.iter().map(|c| c.name.clone()).collect(),
                            dead,
                        });
                    }
                }
            }
        }
        let region = |a: u32, n: u32| -> Rect {
            if axis == Axis::Row {
                Rect::new(a, 1, a + n - 1, MAX_COL)
            } else {
                Rect::new(1, a, MAX_ROW, a + n - 1)
            }
        };
        let xf = Xform::Shift(shift.clone());
        // caches that a deletion makes stale (computed on the old graph)
        let mut extra: Vec<(usize, u32, u32)> = vec![];
        if delete {
            let g = self.graph();
            let (deps, _) = g.dependents(&[(si, region(at, count))]);
            for id in deps {
                let n = &g.nodes[id];
                let pos = if n.sheet == si {
                    shift.map_cell(n.row, n.col)
                } else {
                    Some((n.row, n.col))
                };
                if let Some((r, c)) = pos {
                    extra.push((n.sheet, r, c));
                }
            }
        }
        let plan = crate::structural::plan(&self.pkg, &self.wb, &xf, idx)?;
        if !plan.broken.is_empty() && !allow {
            let mut b = plan.broken.clone();
            b.sort();
            b.dedup();
            let shown: Vec<&String> = b.iter().take(20).collect();
            let used = sd.used();
            let mut rf = Refusal::new(
                RefusalKind::WouldBreakReferences,
                format!(
                    "deleting {what_word} {} on '{sheet}' would turn {} reference(s) into #REF!: {}{}",
                    span_label(at, count),
                    b.len(),
                    shown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
                    if b.len() > 20 { ", ..." } else { "" }
                ),
            )
            .at(loc.clone());
            rf.options.push(FixOption::ops(
                "Delete anyway; the listed references become #REF!",
                vec![with(op, "allow_ref_errors", json!(true))],
            ));
            if let Some(u) = used {
                let clear = match axis {
                    Axis::Row => Rect::new(at, u.c1, at + count - 1, u.c2.max(u.c1)),
                    Axis::Col => Rect::new(u.r1, at, u.r2.max(u.r1), at + count - 1),
                };
                if clear.cells() <= 5000 {
                    let values: Vec<Value> = (0..clear.rows())
                        .map(|_| Value::Array(vec![Value::Null; clear.cols() as usize]))
                        .collect();
                    rf.options.push(FixOption::ops(
                        format!("Clear the contents of {} instead of deleting (references stay valid)", clear.a1_range()),
                        vec![json!({"op":"set_range","target": format!("{}!{}", quote_sheet(&sheet), clear.a1_range()),"values": values})],
                    ));
                }
            }
            return Err(rf);
        }
        // remap stale set
        self.stale = self
            .stale
            .iter()
            .filter_map(|s| xf.map_qualified(s))
            .collect();
        let mut parts = plan.parts;
        // dedupe (a part may appear once only)
        parts.dedup_by(|a, b| a.0 == b.0);
        self.commit_parts(parts)?;
        Self::record(
            receipt,
            idx,
            loc.clone(),
            &format!(
                "{}_{}",
                if axis == Axis::Row { "rows" } else { "cols" },
                if delete { "deleted" } else { "inserted" }
            ),
            Value::Null,
            json!(format!(
                "{} {count} {what_word} at {}",
                if delete { "deleted" } else { "inserted" },
                span_label(at, count)
            )),
            Cause::Requested,
        );
        if let Some(u) = sd.used() {
            let (lo, hi) = if axis == Axis::Row {
                (u.r1, u.r2)
            } else {
                (u.c1, u.c2)
            };
            let first_moved = if delete { at + count } else { at };
            if hi >= first_moved {
                let from = match axis {
                    Axis::Row => Rect::new(first_moved.max(lo), u.c1, hi, u.c2),
                    Axis::Col => Rect::new(u.r1, first_moved.max(lo), u.r2, hi),
                };
                if let Some(to) = shift.map_rect(&from) {
                    Self::record(
                        receipt,
                        idx,
                        format!("{}!{}", quote_sheet(&sheet), to.a1()),
                        "cells",
                        json!(from.a1()),
                        json!(to.a1()),
                        Cause::Shifted,
                    );
                }
            }
        }
        for mut ch in plan.changes {
            if ch.what == "chart_ref" {
                if let Some(key) = crate::charts::series_key(&ch.location) {
                    self.chart_force.insert(key);
                }
            }
            ch.op = Some(idx);
            receipt.items.push(ch);
        }
        receipt.warnings.extend(plan.warnings);
        if !delete && !plan.adjacent.is_empty() {
            receipt
                .warnings
                .push(adjacent_warning(&plan.adjacent, op, axis, at, count, grow));
        }
        if !plan.broken.is_empty() {
            receipt.warnings.push(format!(
                "{} reference(s) now show #REF! (allow_ref_errors was set)",
                plan.broken.len()
            ));
        }
        if fmt_from != "none" {
            self.inherit_inserted_format(si, (axis, at, count), &fmt_from, idx, receipt)?;
        }
        // header cells for new table columns
        if !plan.header_writes.is_empty() {
            let mut by: BTreeMap<usize, BTreeMap<(u32, u32), Patch>> = BTreeMap::new();
            for (s, r, c, text) in &plan.header_writes {
                by.entry(*s).or_default().insert(
                    (*r, *c),
                    Patch::Write {
                        val: NewVal::Str(text.clone()),
                        style: None,
                    },
                );
                Self::record(
                    receipt,
                    idx,
                    qcell(&self.wb.sheets[*s].name, *r, *c),
                    "value",
                    Value::Null,
                    json!(text),
                    Cause::SideEffect,
                );
            }
            self.patch_cells(by)?;
        }
        let seeds = if delete {
            vec![]
        } else {
            vec![(si, region(at, count))]
        };
        self.invalidate(&seeds, &extra, receipt, idx)
    }

    fn op_rename(&mut self, op: &Value, idx: usize, receipt: &mut Receipt) -> Result<()> {
        let si = self.sheet_param(op)?;
        let old = self.wb.sheets[si].name.clone();
        let to = op["to"]
            .as_str()
            .ok_or_else(|| invalid("\"to\" must be the new sheet name"))?
            .to_string();
        if self.wb.workbook_protected {
            return Err(Refusal::new(RefusalKind::ProtectedContent, "the workbook structure is protected, so sheets cannot be renamed; ask the user to unprotect it").at(old));
        }
        let bad: Vec<char> = to
            .chars()
            .filter(|c| matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']'))
            .collect();
        let mut problem = None;
        if to.trim().is_empty() {
            problem = Some("a sheet name cannot be empty".to_string());
        } else if to.chars().count() > 31 {
            problem = Some(format!(
                "'{to}' is {} characters; Excel allows 31",
                to.chars().count()
            ));
        } else if !bad.is_empty() {
            problem = Some(format!(
                "sheet names cannot contain {}",
                bad.iter()
                    .map(|c| format!("'{c}'"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        } else if to.starts_with('\'') || to.ends_with('\'') {
            problem = Some("sheet names cannot start or end with an apostrophe".into());
        } else if to.eq_ignore_ascii_case("History") {
            problem = Some("'History' is reserved by Excel".into());
        }
        if let Some(p) = problem {
            let mut clean: String = to
                .chars()
                .filter(|c| !matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']'))
                .collect();
            clean = clean.trim_matches('\'').trim().chars().take(31).collect();
            if clean.eq_ignore_ascii_case("History") || clean.is_empty() {
                clean = format!("{old} (2)").chars().take(31).collect();
            }
            return Err(invalid(p).at(old).with_option(FixOption::ops(
                format!("Use '{clean}'"),
                vec![with(op, "to", json!(clean))],
            )));
        }
        if let Some(other) = self.wb.sheet_index(&to) {
            if other != si {
                let mut n = 2;
                let alt = loop {
                    let cand: String = format!("{to} ({n})").chars().take(31).collect();
                    if self.wb.sheet_index(&cand).is_none() {
                        break cand;
                    }
                    n += 1;
                };
                return Err(Refusal::new(
                    RefusalKind::InvalidOp,
                    format!(
                        "a sheet named '{}' already exists",
                        self.wb.sheets[other].name
                    ),
                )
                .at(old)
                .with_option(FixOption::ops(
                    format!("Use '{alt}'"),
                    vec![with(op, "to", json!(alt))],
                )));
            }
        }
        if to == old {
            return Ok(());
        }
        let xf = Xform::Rename {
            old: old.clone(),
            new: to.clone(),
        };
        let plan = crate::structural::plan(&self.pkg, &self.wb, &xf, idx)?;
        // INDIRECT strings naming the sheet are not rewritten by Excel either: warn.
        let mut indirect = vec![];
        for (s, sh) in self.wb.sheets.iter().enumerate() {
            for (&(r, c), cell) in &sh.data.cells {
                let Some(f) = &cell.formula else { continue };
                let toks = tokenize(f);
                let dynamic = toks.iter().any(|t| matches!(&t.kind, TokKind::Func(n) if crate::formula::is_dynamic_function(n)));
                let mentions = toks.iter().any(|t| {
                    matches!(t.kind, TokKind::Str)
                        && f[t.start..t.end]
                            .to_lowercase()
                            .contains(&old.to_lowercase())
                });
                if dynamic && mentions {
                    indirect.push((s, r, c));
                }
            }
        }
        self.stale = self
            .stale
            .iter()
            .filter_map(|s| xf.map_qualified(s))
            .collect();
        self.commit_parts(plan.parts)?;
        Self::record(
            receipt,
            idx,
            format!("sheet:{old}"),
            "sheet_name",
            json!(old),
            json!(to),
            Cause::Requested,
        );
        for mut ch in plan.changes {
            ch.op = Some(idx);
            receipt.items.push(ch);
        }
        receipt.warnings.extend(plan.warnings);
        if !indirect.is_empty() {
            let cells: Vec<String> = indirect
                .iter()
                .map(|(s, r, c)| qcell(&self.wb.sheets[*s].name, *r, *c))
                .collect();
            receipt.warnings.push(format!(
                "these formulas build references from text that mentions '{old}' (INDIRECT/OFFSET); Excel does not update them on rename and they may now fail: {}",
                cells.join(", ")
            ));
            self.invalidate(&[], &indirect, receipt, idx)?;
        }
        Ok(())
    }

    pub(crate) fn op_append(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let tname = op["table"]
            .as_str()
            .ok_or_else(|| invalid("\"table\" must be a table name"))?;
        let tname = tname.strip_prefix("table:").unwrap_or(tname);
        let t = match self.wb.table(tname) {
            Some(t) => t.clone(),
            None => {
                let names: Vec<&str> = self.wb.tables.iter().map(|t| t.name.as_str()).collect();
                let mut rf = Refusal::new(
                    RefusalKind::TargetNotFound,
                    if names.is_empty() {
                        format!("there is no table named '{tname}'; this workbook has no tables")
                    } else {
                        format!(
                            "there is no table named '{tname}'. Tables: {}",
                            names.join(", ")
                        )
                    },
                )
                .at(format!("table:{tname}"));
                for c in closest(tname, names, 3) {
                    rf.options.push(FixOption::ops(
                        format!("Use table {c}"),
                        vec![with(op, "table", json!(c))],
                    ));
                }
                return Err(rf);
            }
        };
        let values = op["values"]
            .as_object()
            .cloned()
            .ok_or_else(|| invalid("\"values\" must be an object of {column name: value}"))?;
        let mut given: BTreeMap<usize, NewVal> = BTreeMap::new();
        for (k, v) in &values {
            let Some(ci) = t.col_index(k) else {
                let mut rf = Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!(
                        "table {} has no column '{k}'. Columns: {}",
                        t.name,
                        t.columns
                            .iter()
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
                .at(format!("table:{}/col:{k}", t.name));
                for c in closest(k, t.columns.iter().map(|c| c.name.as_str()), 2) {
                    let mut nv: Map<String, Value> = values.clone();
                    let val = nv.remove(k).unwrap_or(Value::Null);
                    nv.insert(c.clone(), val);
                    rf.options.push(FixOption::ops(
                        format!("Use column '{c}'"),
                        vec![with(op, "values", Value::Object(nv))],
                    ));
                }
                return Err(rf);
            };
            given.insert(
                ci,
                to_newval(v).map_err(|e| invalid(e).at(format!("table:{}/col:{k}", t.name)))?,
            );
        }
        let si = t.sheet;
        let sheet = self.wb.sheets[si].name.clone();
        if self.wb.data(si).protection.is_some() {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                format!("'{sheet}' is protected; ask the user to unprotect it before adding rows"),
            )
            .at(format!("table:{}", t.name)));
        }
        let new_row;
        if t.totals_rows > 0 {
            new_row = t.rect.r2 + 1 - t.totals_rows;
            let ins = json!({"op": "insert_rows", "sheet": sheet, "before": new_row, "count": 1});
            self.op_structural(&ins, idx, receipt, Axis::Row, false)?;
        } else {
            new_row = t.rect.r2 + 1;
            if new_row > MAX_ROW {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    "the table already ends at the last row of the sheet",
                ));
            }
            let sd = self.wb.data(si);
            let blocked: Vec<String> = (t.rect.c1..=t.rect.c2)
                .filter(|&c| !sd.is_blank(new_row, c))
                .map(|c| cell_name(new_row, c))
                .collect();
            let other = self.wb.tables.iter().any(|o| {
                o.name != t.name
                    && o.sheet == si
                    && o.rect
                        .intersects(&Rect::new(new_row, t.rect.c1, new_row, t.rect.c2))
            });
            if !blocked.is_empty() || other {
                let mut rf = Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "the row below table {} is not empty ({}); insert a row first",
                        t.name,
                        if blocked.is_empty() {
                            "another table".to_string()
                        } else {
                            blocked.join(", ")
                        }
                    ),
                )
                .at(format!("{}!{}", quote_sheet(&sheet), new_row));
                rf.options.push(FixOption::ops(
                    "Insert an empty row below the table, then append",
                    vec![
                        json!({"op":"insert_rows","sheet": sheet,"before": new_row,"count": 1}),
                        op.clone(),
                    ],
                ));
                return Err(rf);
            }
            // extend table ref and autoFilter
            let xml = self.pkg.part_str(&t.part)?;
            let doc = crate::xml::Doc::parse(&xml, &t.part)?;
            let mut sp = crate::xml::Splicer::new(&xml);
            let nr = Rect::new(t.rect.r1, t.rect.c1, new_row, t.rect.c2);
            for i in 0..doc.evs.len() {
                if !doc.evs[i].is_open() {
                    continue;
                }
                match doc.local(i) {
                    "table" | "autoFilter" => {
                        if let Some(rr) = doc.attr(i, "ref").and_then(|v| Rect::parse(&v)) {
                            if rr.r2 == t.rect.r2 {
                                let n = Rect::new(rr.r1, rr.c1, new_row, rr.c2);
                                sp.replace(
                                    doc.evs[i].start,
                                    doc.evs[i].end,
                                    &crate::xml::set_attr(doc.raw(i), "ref", &n.a1()),
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
            let new = sp.finish();
            self.commit_parts(vec![(t.part.clone(), new)])?;
            Self::record(
                receipt,
                idx,
                format!("table:{}", t.name),
                "table_ref",
                json!(t.rect.a1()),
                json!(nr.a1()),
                Cause::Requested,
            );
            // update dimension etc. through cell writes below
        }
        // fill the row
        let t2 = self.wb.table(&t.name).cloned().unwrap_or(t.clone());
        let sd = self.wb.sheets[si].data.clone();
        let mut writes: BTreeMap<(u32, u32), Patch> = BTreeMap::new();
        let mut new_formulas = vec![];
        let data_first = t2.rect.r1 + t2.header_rows;
        for (k, col) in t2.columns.iter().enumerate() {
            let c = t2.rect.c1 + k as u32;
            let above = if new_row > data_first {
                sd.get(new_row - 1, c)
            } else {
                None
            };
            let style = above.map(|a| a.style).filter(|s| *s != 0);
            let loc = qcell(&sheet, new_row, c);
            if let Some(v) = given.get(&k) {
                if col.calc.is_some() || above.is_some_and(|a| a.formula.is_some()) {
                    receipt.warnings.push(format!("{loc}: column '{}' is calculated; the given value overrides the formula in this row", col.name));
                }
                Self::record(
                    receipt,
                    idx,
                    loc,
                    "value",
                    Value::Null,
                    newval_json(v),
                    Cause::Requested,
                );
                writes.insert(
                    (new_row, c),
                    Patch::Write {
                        val: v.clone(),
                        style,
                    },
                );
                continue;
            }
            let formula = match above.and_then(|a| a.formula.clone()) {
                Some(f) => Some(translate(&f, 1, 0)),
                None => col.calc.clone(),
            };
            if let Some(f) = formula {
                Self::record(
                    receipt,
                    idx,
                    loc.clone(),
                    "formula",
                    Value::Null,
                    json!(format!("={f}")),
                    Cause::SideEffect,
                );
                writes.insert(
                    (new_row, c),
                    Patch::Write {
                        val: NewVal::Formula(f),
                        style,
                    },
                );
                new_formulas.push((si, new_row, c));
                self.stale.insert(loc);
            } else if style.is_some() {
                writes.insert(
                    (new_row, c),
                    Patch::Write {
                        val: NewVal::Empty,
                        style,
                    },
                );
            }
        }
        let mut by = BTreeMap::new();
        by.insert(si, writes);
        self.patch_cells(by)?;
        let seeds = vec![(si, Rect::new(new_row, t2.rect.c1, new_row, t2.rect.c2))];
        self.invalidate(&seeds, &new_formulas, receipt, idx)?;
        let _ = same_sheet;
        Ok(())
    }
}
