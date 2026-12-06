//! Formatting ops (`copy_format`, `set_style`, `set_number_format`), the
//! protection gate they share, and style inheritance for inserted rows and
//! columns. Only `styles.xml` (append-only, see [`crate::styles`]) and the
//! target sheet's `s` attributes change; values and formula caches are never
//! touched, so nothing is recalculated.

use crate::addr::{cell_name, closest, col_letters, qcell, qualified, quote_sheet, Rect};
use crate::cells::{patch_sheet_rows, Patch, RowAttrs};
use crate::refmap::Axis;
use crate::styles::{parse_color, StyleBook, StyleChange, CATEGORIES};
use crate::target::{resolve, Resolved};
use crate::xml::{attr_list, esc_attr, Doc, Splicer, K};
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Most cells one formatting op may restyle cell by cell.
const MAX_FORMAT_CELLS: u64 = 100_000;

const HORIZONTAL: &[&str] = &[
    "general",
    "left",
    "center",
    "right",
    "fill",
    "justify",
    "centerContinuous",
    "distributed",
];
const VERTICAL: &[&str] = &["top", "center", "bottom", "justify", "distributed"];
const BORDERS: &[&str] = &[
    "none",
    "thin",
    "medium",
    "thick",
    "dashed",
    "dotted",
    "double",
    "hair",
    "mediumDashed",
    "dashDot",
    "mediumDashDot",
    "dashDotDot",
    "mediumDashDotDot",
    "slantDashDot",
];
const UNDERLINES: &[&str] = &[
    "single",
    "double",
    "singleAccounting",
    "doubleAccounting",
    "none",
];

/// Style fields accepted by `set_style`.
pub(crate) const STYLE_FIELDS: &[&str] = &[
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
];

fn invalid(why: impl Into<String>) -> Refusal {
    Refusal::new(RefusalKind::InvalidOp, why)
}

fn with(base: &Value, key: &str, v: Value) -> Value {
    let mut o = base.clone();
    o[key] = v;
    o
}

fn without(base: &Value, keys: &[&str]) -> Value {
    let mut o = base.clone();
    if let Some(m) = o.as_object_mut() {
        for k in keys {
            m.remove(*k);
        }
    }
    o
}

/// One of `allowed`, or an invalid_op refusal offering the closest values.
fn pick(op: &Value, key: &str, allowed: &[&str]) -> Result<String> {
    let s = op[key].as_str().ok_or_else(|| {
        invalid(format!("\"{key}\" must be one of: {}", allowed.join(", "))).at(key)
    })?;
    if let Some(a) = allowed.iter().find(|a| a.eq_ignore_ascii_case(s.trim())) {
        return Ok(a.to_string());
    }
    let mut r = invalid(format!(
        "\"{key}\": '{s}' is not one of: {}",
        allowed.join(", ")
    ))
    .at(key);
    for c in closest(s, allowed.iter().copied(), 2) {
        r.options.push(FixOption::ops(
            format!("Use {key} '{c}'"),
            vec![with(op, key, json!(c))],
        ));
    }
    Err(r)
}

fn bool_field(op: &Value, key: &str) -> Result<Option<bool>> {
    match &op[key] {
        Value::Null if op.get(key).is_none() => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        other => Err(
            invalid(format!("\"{key}\" must be true or false, got {other}"))
                .at(key)
                .with_option(FixOption::ops(
                    format!("Set {key} to true"),
                    vec![with(op, key, json!(true))],
                )),
        ),
    }
}

/// Basic sanity of a number format code: Excel refuses unbalanced quotes or
/// brackets and more than four sections.
fn format_code_problem(code: &str) -> Option<String> {
    if code.trim().is_empty() {
        return Some("the number format is empty".into());
    }
    if code.chars().count() > 255 {
        return Some("number formats are limited to 255 characters".into());
    }
    let (mut quote, mut depth, mut sections, mut esc) = (false, 0i32, 1, false);
    for ch in code.chars() {
        if esc {
            esc = false;
            continue;
        }
        match ch {
            '\\' if !quote => esc = true,
            '"' => quote = !quote,
            '[' if !quote => depth += 1,
            ']' if !quote => depth -= 1,
            ';' if !quote && depth == 0 => sections += 1,
            _ => {}
        }
        if depth < 0 {
            return Some("']' without a matching '['".into());
        }
    }
    if quote {
        return Some("a quoted literal is not closed".into());
    }
    if depth != 0 {
        return Some("a '[' is not closed".into());
    }
    if sections > 4 {
        return Some(format!(
            "a number format has at most 4 sections separated by ';', this one has {sections}"
        ));
    }
    None
}

/// The `what` list of copy_format: categories to copy (None = everything,
/// i.e. reuse the source's style index).
fn parse_what(op: &Value) -> Result<Option<Vec<&'static str>>> {
    let raw: Vec<Value> = match &op["what"] {
        Value::Null if op.get("what").is_none() => return Ok(None),
        Value::String(s) => vec![Value::String(s.clone())],
        Value::Array(a) if !a.is_empty() => a.clone(),
        _ => {
            return Err(invalid(format!(
                "\"what\" must be a list drawn from: all, {}",
                CATEGORIES.join(", ")
            ))
            .at("what")
            .with_option(FixOption::ops(
                "Copy everything",
                vec![without(op, &["what"])],
            )))
        }
    };
    let mut out: Vec<&'static str> = vec![];
    for v in raw {
        let s = v.as_str().unwrap_or("").trim().to_ascii_lowercase();
        if s == "all" {
            return Ok(None);
        }
        let s = match s.as_str() {
            "number_formats" | "numfmt" | "number" | "format" => "number_format".to_string(),
            "fonts" => "font".into(),
            "fills" | "background" => "fill".into(),
            "borders" => "border".into(),
            _ => s,
        };
        match CATEGORIES.iter().find(|c| **c == s) {
            Some(c) => {
                if !out.contains(c) {
                    out.push(c)
                }
            }
            None => {
                let mut r = invalid(format!(
                    "\"what\": '{v}' is not a formatting category. Use: all, {}",
                    CATEGORIES.join(", ")
                ))
                .at("what");
                for c in closest(&s, CATEGORIES.iter().copied(), 2) {
                    let mut o = op.clone();
                    if let Some(a) = o["what"].as_array_mut() {
                        for x in a.iter_mut() {
                            if *x == v {
                                *x = json!(c);
                            }
                        }
                    } else {
                        o["what"] = json!([c]);
                    }
                    r.options
                        .push(FixOption::ops(format!("Copy '{c}' instead"), vec![o]));
                }
                return Err(r);
            }
        }
    }
    if out.len() == CATEGORIES.len() {
        return Ok(None);
    }
    Ok(Some(out))
}

/// Parse the style fields of set_style / set_number_format.
fn parse_change(op: &Value, number_key: &str) -> Result<StyleChange> {
    let mut ch = StyleChange {
        bold: bool_field(op, "bold")?,
        italic: bool_field(op, "italic")?,
        strike: bool_field(op, "strike")?,
        wrap: bool_field(op, "wrap")?,
        locked: bool_field(op, "locked")?,
        hidden: bool_field(op, "hidden")?,
        ..Default::default()
    };
    if op.get("underline").is_some() {
        ch.underline = Some(match &op["underline"] {
            Value::Bool(true) => Some("single".into()),
            Value::Bool(false) | Value::Null => None,
            Value::String(_) => {
                let u = pick(op, "underline", UNDERLINES)?;
                if u == "none" {
                    None
                } else {
                    Some(u)
                }
            }
            other => {
                return Err(invalid(format!(
                    "\"underline\" must be true, false or one of {}; got {other}",
                    UNDERLINES.join(", ")
                ))
                .at("underline"))
            }
        });
    }
    if op.get("font_name").is_some() {
        let n = op["font_name"].as_str().map(str::trim).unwrap_or("");
        if n.is_empty() || n.chars().count() > 31 {
            return Err(invalid(
                "\"font_name\" must be a font name of 1 to 31 characters, e.g. \"Calibri\"",
            )
            .at("font_name"));
        }
        ch.font_name = Some(n.to_string());
    }
    if op.get("font_size").is_some() {
        let n = op["font_size"]
            .as_f64()
            .filter(|n| (1.0..=409.0).contains(n))
            .ok_or_else(|| {
                invalid("\"font_size\" must be a number of points between 1 and 409")
                    .at("font_size")
            })?;
        ch.font_size = Some((n * 2.0).round() / 2.0);
    }
    if op.get("font_color").is_some() {
        let c = op["font_color"]
            .as_str()
            .and_then(parse_color)
            .ok_or_else(|| {
                invalid("\"font_color\" must be a hex colour like \"#C00000\" or \"FFC00000\"")
                    .at("font_color")
            })?;
        ch.font_color = Some(c);
    }
    if op.get("fill").is_some() {
        ch.fill = Some(match &op["fill"] {
            Value::Null => None,
            Value::String(s) if s.eq_ignore_ascii_case("none") => None,
            Value::String(s) => Some(parse_color(s).ok_or_else(|| {
                invalid("\"fill\" must be a hex colour like \"#FFF2CC\", or null / \"none\" to remove the fill")
                    .at("fill")
            })?),
            other => {
                return Err(invalid(format!(
                    "\"fill\" must be a hex colour like \"#FFF2CC\" or null; got {other}"
                ))
                .at("fill"))
            }
        });
    }
    if op.get(number_key).is_some() {
        let code = op[number_key].as_str().ok_or_else(|| {
            invalid(format!(
                "\"{number_key}\" must be an Excel number format like \"0.00%\" or \"$#,##0.00\""
            ))
            .at(number_key)
        })?;
        if let Some(p) = format_code_problem(code) {
            return Err(invalid(format!("\"{number_key}\": {p}")).at(number_key));
        }
        ch.number_format = Some(code.to_string());
    }
    if op.get("horizontal").is_some() {
        ch.horizontal = Some(pick(op, "horizontal", HORIZONTAL)?);
    }
    if op.get("vertical").is_some() {
        ch.vertical = Some(pick(op, "vertical", VERTICAL)?);
    }
    if op.get("border").is_some() {
        ch.border = Some(pick(op, "border", BORDERS)?);
    }
    Ok(ch)
}

/// What a formatting op will do to each cell, computed before anything is written.
struct FormatPlan {
    styles: Option<(String, String)>,
    patches: BTreeMap<(u32, u32), Patch>,
    items: Vec<ItemChange>,
    /// Cells whose locked/hidden flag changes.
    protection_changed: Vec<String>,
    locked_targets: usize,
    unlocked_targets: usize,
}

impl XlsxEngine {
    pub(crate) fn styles_part(&self) -> Option<String> {
        self.wb
            .rels
            .iter()
            .find(|r| r.short_type() == "styles")
            .and_then(|r| r.target_part.clone())
            .filter(|p| self.pkg.has_part(p))
    }

    fn resolve_key(&self, op: &Value, key: &str) -> Result<Resolved> {
        let base = op.clone();
        let k = key.to_string();
        let retarget = move |t: &str| -> Option<FixOption> {
            Some(FixOption::ops(
                format!("Use {t}"),
                vec![with(&base, &k, json!(t))],
            ))
        };
        resolve(&self.wb, &op[key], &retarget).map_err(|mut r| {
            if r.location.is_none() {
                r.location = Some(key.to_string());
            }
            r
        })
    }

    /// Resolve and bound a formatting target.
    fn format_target(&self, op: &Value, key: &str) -> Result<Resolved> {
        let res = self.resolve_key(op, key)?;
        let sheet = &self.wb.sheets[res.sheet];
        if !sheet.is_worksheet {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "'{}' is a chart sheet, it has no cells to format",
                    sheet.name
                ),
            )
            .at(sheet.name.clone()));
        }
        if res.rect.cells() > MAX_FORMAT_CELLS {
            let mut rf = Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "{} has {} cells; formatting ops restyle at most {MAX_FORMAT_CELLS} cells one by one (whole-row and whole-column styles are not supported)",
                    qualified(&sheet.name, &res.rect),
                    res.rect.cells()
                ),
            )
            .at(qualified(&sheet.name, &res.rect));
            if let Some(u) = sheet.data.used() {
                let r = res.rect;
                let i = Rect::new(
                    r.r1.max(u.r1),
                    r.c1.max(u.c1),
                    r.r2.min(u.r2),
                    r.c2.min(u.c2),
                );
                if i.r1 <= i.r2 && i.c1 <= i.c2 && i.cells() <= MAX_FORMAT_CELLS {
                    rf.options.push(FixOption::ops(
                        format!("Format only the used cells {}", i.a1_range()),
                        vec![with(
                            op,
                            key,
                            json!(format!("{}!{}", quote_sheet(&sheet.name), i.a1_range())),
                        )],
                    ));
                }
            }
            return Err(rf);
        }
        Ok(res)
    }

    /// Plan new style indices for every cell of `rect` on sheet `si`.
    fn plan_format(
        &self,
        si: usize,
        rect: Rect,
        idx: usize,
        mut new_style: impl FnMut(&mut StyleBook, u32, u32, u32) -> u32,
    ) -> Result<FormatPlan> {
        let part = self.styles_part().ok_or_else(|| {
            Refusal::new(
                RefusalKind::UnsupportedStructure,
                "this workbook has no styles part (xl/styles.xml), so Lumeo cannot add formatting to it",
            )
        })?;
        let xml = self.pkg.part_str(&part)?;
        let mut book = StyleBook::parse(&xml, &part)?;
        if !book.has_cell_xfs() {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                "the styles part has no cellXfs list, so cell formats cannot be added",
            )
            .at(part));
        }
        let sd = self.wb.data(si);
        let sheet = &self.wb.sheets[si].name;
        let mut plan = FormatPlan {
            styles: None,
            patches: BTreeMap::new(),
            items: vec![],
            protection_changed: vec![],
            locked_targets: 0,
            unlocked_targets: 0,
        };
        for r in rect.r1..=rect.r2 {
            for c in rect.c1..=rect.c2 {
                let old = sd.get(r, c).map(|x| x.style).unwrap_or(0);
                let old = if (old as usize) < book.xf_count() {
                    old
                } else {
                    0
                };
                let before = book.xf(old);
                if before.locked() {
                    plan.locked_targets += 1;
                } else {
                    plan.unlocked_targets += 1;
                }
                let new = new_style(&mut book, r, c, old);
                if new == old {
                    continue;
                }
                let after = book.xf(new);
                if after.locked() != before.locked() || after.hidden() != before.hidden() {
                    plan.protection_changed.push(cell_name(r, c));
                }
                plan.items.push(ItemChange {
                    location: qcell(sheet, r, c),
                    what: "style".into(),
                    before: Some(book.describe(old)),
                    after: Some(book.describe(new)),
                    cause: Cause::Requested,
                    op: Some(idx),
                });
                plan.patches.insert((r, c), Patch::Style(new));
            }
        }
        plan.styles = book.finish().map(|x| (part.clone(), x));
        Ok(plan)
    }

    /// Protected sheets: Excel only lets users format cells when the
    /// protection allows `formatCells`, and changing a cell's locked/hidden
    /// flag changes what the protection guards. Both need an explicit
    /// `acknowledge_protection: true`; the protection itself is never changed.
    fn protection_gate(
        &self,
        si: usize,
        op: &Value,
        target: &str,
        plan: &FormatPlan,
        safer: Option<(String, Value)>,
    ) -> Result<Option<String>> {
        let sd = self.wb.data(si);
        if sd.protection.is_none() || plan.patches.is_empty() {
            return Ok(None);
        }
        let sheet = &self.wb.sheets[si].name;
        let blocked = sd.prohibits("formatCells");
        if !blocked && plan.protection_changed.is_empty() {
            return Ok(None);
        }
        let shown = |v: &[String]| -> String {
            let mut s = v.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
            if v.len() > 10 {
                s.push_str(", ...");
            }
            s
        };
        let ack = op["acknowledge_protection"].as_bool().unwrap_or(false);
        if ack {
            let mut w = format!("'{sheet}' is protected");
            if blocked {
                w.push_str(" and its protection does not allow formatting cells in Excel");
            }
            w.push_str("; the formatting was written as requested (acknowledge_protection) and the sheet protection was left unchanged");
            if !plan.protection_changed.is_empty() {
                w.push_str(&format!(
                    "; the locked/hidden setting changed on {}",
                    shown(&plan.protection_changed)
                ));
            }
            return Ok(Some(w));
        }
        let mut why = format!("'{sheet}' is protected");
        if blocked {
            why.push_str(
                " and its protection does not allow formatting cells (sheetProtection formatCells), so Excel would not let a user make this change",
            );
        }
        if !plan.protection_changed.is_empty() {
            why.push_str(&format!(
                "{}this would change the locked/hidden setting of {}, which changes what the protection guards",
                if blocked { "; " } else { ", and " },
                shown(&plan.protection_changed)
            ));
        }
        why.push_str(&format!(
            ". The target has {} unlocked and {} locked cell(s). Lumeo can write the formatting into the file and leave the sheet protection exactly as it is; do that only if the user asked for this formatting change. Lumeo never removes sheet protection",
            plan.unlocked_targets, plan.locked_targets
        ));
        let mut rf = Refusal::new(RefusalKind::ProtectedContent, why).at(target.to_string());
        if let Some((label, safe)) = safer {
            // with formatCells blocked the safer op still needs the acknowledgement
            let (label, safe) = if blocked {
                (
                    format!("{label}, keeping the sheet protected"),
                    with(&safe, "acknowledge_protection", json!(true)),
                )
            } else {
                (label, safe)
            };
            rf.options.push(FixOption::ops(label, vec![safe]));
        }
        rf.options.push(FixOption::ops(
            "Apply the formatting anyway and keep the sheet protected (protection settings unchanged)",
            vec![with(op, "acknowledge_protection", json!(true))],
        ));
        Err(rf)
    }

    fn commit_format(
        &mut self,
        si: usize,
        plan: FormatPlan,
        warning: Option<String>,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let mut parts = vec![];
        if !plan.patches.is_empty() {
            if let Some(st) = plan.styles {
                parts.push(st);
            }
            let part = self.wb.sheets[si].part.clone();
            let xml = self.pkg.part_str(&part)?;
            let new = patch_sheet_rows(&xml, &part, &plan.patches, &BTreeMap::new())?;
            if new != xml {
                parts.push((part, new));
            }
        }
        self.commit_parts(parts)?;
        receipt.items.extend(plan.items);
        receipt.warnings.extend(warning);
        Ok(())
    }

    pub(crate) fn op_copy_format(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let what = parse_what(op)?;
        ack_field(op)?;
        let from = self.resolve_key(op, "from")?;
        if !self.wb.sheets[from.sheet].is_worksheet {
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "'{}' is a chart sheet, it has no cell formats",
                    self.wb.sheets[from.sheet].name
                ),
            )
            .at("from"));
        }
        let to = self.format_target(op, "to")?;
        let src_sd = self.wb.sheets[from.sheet].data.clone();
        let fr = from.rect;
        let tr = to.rect;
        let src_style = |r: u32, c: u32| -> u32 {
            let sr = fr.r1 + (r - tr.r1) % fr.rows();
            let sc = fr.c1 + (c - tr.c1) % fr.cols();
            src_sd.get(sr, sc).map(|x| x.style).unwrap_or(0)
        };
        let plan = self.plan_format(to.sheet, tr, idx, |book, r, c, old| {
            let s = src_style(r, c);
            let s = if (s as usize) < book.xf_count() { s } else { 0 };
            match &what {
                None => s,
                Some(cats) => {
                    let base = book.xf(old);
                    let merged = book.merge(&base, &book.xf(s), cats);
                    if merged == base {
                        old
                    } else {
                        book.intern_xf(merged)
                    }
                }
            }
        })?;
        let target = qualified(&self.wb.sheets[to.sheet].name, &tr);
        let safer = if plan.protection_changed.is_empty() {
            None
        } else {
            let keep: Vec<&str> = match &what {
                None => CATEGORIES.to_vec(),
                Some(c) => c.clone(),
            }
            .into_iter()
            .filter(|c| *c != "protection")
            .collect();
            (!keep.is_empty()).then(|| {
                (
                    "Copy the formatting but keep each cell's locked/hidden setting".to_string(),
                    with(op, "what", json!(keep)),
                )
            })
        };
        let warning = self.protection_gate(to.sheet, op, &target, &plan, safer)?;
        if plan.patches.is_empty() {
            receipt.warnings.push(format!(
                "{target} already has the requested formatting; nothing changed"
            ));
        }
        self.commit_format(to.sheet, plan, warning, receipt)
    }

    pub(crate) fn op_set_style(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        number_only: bool,
    ) -> Result<()> {
        let key = if number_only {
            "format"
        } else {
            "number_format"
        };
        let ch = parse_change(op, key)?;
        ack_field(op)?;
        if ch.is_empty() {
            return Err(invalid(format!(
                "set_style needs at least one style field: {}",
                STYLE_FIELDS.join(", ")
            ))
            .with_option(FixOption::ops(
                "Make the cells bold",
                vec![with(op, "bold", json!(true))],
            )));
        }
        let res = self.format_target(op, "target")?;
        let mut cache: BTreeMap<u32, u32> = BTreeMap::new();
        let plan = self.plan_format(res.sheet, res.rect, idx, |book, _, _, old| {
            if let Some(n) = cache.get(&old) {
                return *n;
            }
            let base = book.xf(old);
            let x = book.apply_change(&base, &ch);
            let n = if x == base { old } else { book.intern_xf(x) };
            cache.insert(old, n);
            n
        })?;
        let target = qualified(&self.wb.sheets[res.sheet].name, &res.rect);
        let safer = if !plan.protection_changed.is_empty() && !number_only {
            let o = without(op, &["locked", "hidden"]);
            let still = STYLE_FIELDS
                .iter()
                .any(|f| *f != "locked" && *f != "hidden" && o.get(*f).is_some());
            still.then(|| {
                (
                    "Apply the other style fields but leave locked/hidden as they are".to_string(),
                    o,
                )
            })
        } else {
            None
        };
        let warning = self.protection_gate(res.sheet, op, &target, &plan, safer)?;
        if plan.patches.is_empty() {
            receipt.warnings.push(format!(
                "{target} already has the requested formatting; nothing changed"
            ));
        }
        self.commit_format(res.sheet, plan, warning, receipt)
    }

    /// After rows/columns were inserted at `at..at+count`, give the new cells
    /// the formatting of the neighbouring row/column (`from`: above / below /
    /// left / right). Rows also take the neighbour's custom height and row
    /// style; columns its `<col>` width and style.
    pub(crate) fn inherit_inserted_format(
        &mut self,
        si: usize,
        (axis, at, count): (Axis, u32, u32),
        from: &str,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let max = if axis == Axis::Row {
            crate::addr::MAX_ROW
        } else {
            crate::addr::MAX_COL
        };
        let src = match from {
            "above" | "left" => at.checked_sub(1).filter(|&v| v >= 1),
            "below" | "right" => Some(at + count).filter(|&v| v <= max),
            _ => None,
        };
        let Some(src) = src else { return Ok(()) };
        let sheet = self.wb.sheets[si].name.clone();
        let part = self.wb.sheets[si].part.clone();
        let sd = self.wb.sheets[si].data.clone();
        let mut patches: BTreeMap<(u32, u32), Patch> = BTreeMap::new();
        let mut styled: Vec<String> = vec![];
        for (&(r, c), cell) in &sd.cells {
            let on_src = if axis == Axis::Row {
                r == src
            } else {
                c == src
            };
            if !on_src || cell.style == 0 {
                continue;
            }
            for k in at..at + count {
                let (nr, nc) = if axis == Axis::Row { (k, c) } else { (r, k) };
                patches.insert((nr, nc), Patch::Style(cell.style));
                if styled.len() < 20 {
                    styled.push(cell_name(nr, nc));
                }
            }
        }
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let mut row_attrs: RowAttrs = BTreeMap::new();
        let mut extra = json!({});
        let mut cols_xml: Option<String> = None;
        let truthy = |v: Option<String>| matches!(v.as_deref(), Some("1") | Some("true"));
        match axis {
            Axis::Row => {
                if let Some(sdi) = doc.find_first("sheetData") {
                    let mut n = 0u32;
                    for ri in doc.children(sdi) {
                        if doc.local(ri) != "row" {
                            continue;
                        }
                        n = doc
                            .attr(ri, "r")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(n + 1);
                        if n != src {
                            continue;
                        }
                        let mut attrs: Vec<(String, String)> = vec![];
                        if truthy(doc.attr(ri, "customHeight")) {
                            if let Some(h) = doc.attr(ri, "ht") {
                                attrs.push(("ht".into(), h));
                                attrs.push(("customHeight".into(), "1".into()));
                            }
                        }
                        if truthy(doc.attr(ri, "customFormat")) {
                            if let Some(s) = doc.attr(ri, "s") {
                                attrs.push(("s".into(), s));
                                attrs.push(("customFormat".into(), "1".into()));
                            }
                        }
                        if !attrs.is_empty() {
                            extra["row"] = attrs
                                .iter()
                                .map(|(k, v)| (k.clone(), json!(v)))
                                .collect::<serde_json::Map<_, _>>()
                                .into();
                            for k in at..at + count {
                                row_attrs.insert(k, attrs.clone());
                            }
                        }
                        break;
                    }
                }
            }
            Axis::Col => {
                if let Some(ci) = doc.find_first("cols") {
                    let kids: Vec<(usize, u32, u32)> = doc
                        .children(ci)
                        .into_iter()
                        .filter(|&c| doc.local(c) == "col")
                        .filter_map(|c| {
                            let lo = doc.attr(c, "min")?.parse().ok()?;
                            let hi = doc.attr(c, "max")?.parse().ok()?;
                            Some((c, lo, hi))
                        })
                        .collect();
                    let end = at + count - 1;
                    let covered = kids.iter().any(|&(_, lo, hi)| lo <= end && hi >= at);
                    let source = kids.iter().find(|&&(_, lo, hi)| lo <= src && src <= hi);
                    if let (false, Some(&(sc, _, _))) = (covered, source) {
                        let p = doc.prefix(sc).to_string();
                        let mut t = format!("<{p}col min=\"{at}\" max=\"{end}\"");
                        let mut desc = serde_json::Map::new();
                        for (k, v) in attr_list(doc.raw(sc)) {
                            if matches!(k.as_str(), "min" | "max" | "hidden" | "collapsed") {
                                continue;
                            }
                            t.push_str(&format!(" {k}=\"{}\"", esc_attr(&v)));
                            desc.insert(k, json!(v));
                        }
                        t.push_str("/>");
                        let pos = kids
                            .iter()
                            .find(|&&(_, lo, _)| lo > end)
                            .map(|&(c, _, _)| doc.evs[c].start)
                            .unwrap_or_else(|| {
                                if doc.evs[ci].kind == K::Start {
                                    doc.evs[doc.evs[ci].close].start
                                } else {
                                    doc.evs[ci].end
                                }
                            });
                        if doc.evs[ci].kind == K::Start {
                            let mut sp = Splicer::new(&xml);
                            sp.insert(pos, &t);
                            cols_xml = Some(sp.finish());
                            extra["col"] = desc.into();
                        }
                    }
                }
            }
        }
        if patches.is_empty() && row_attrs.is_empty() && cols_xml.is_none() {
            return Ok(());
        }
        let base = cols_xml.unwrap_or_else(|| xml.clone());
        let new = patch_sheet_rows(&base, &part, &patches, &row_attrs)?;
        self.commit_parts(vec![(part, new)])?;
        let span = |a: u32, b: u32| -> String {
            if axis == Axis::Row {
                format!("{a}:{b}")
            } else {
                format!("{}:{}", col_letters(a), col_letters(b))
            }
        };
        let mut after = json!({
            "format_from": from,
            "source": span(src, src),
            "styled_cells": patches.len(),
        });
        if !styled.is_empty() {
            after["cells"] = json!(styled);
        }
        if let Some(o) = extra.as_object() {
            for (k, v) in o {
                after[k] = v.clone();
            }
        }
        receipt.items.push(ItemChange {
            location: format!("{}!{}", quote_sheet(&sheet), span(at, at + count - 1)),
            what: "style".into(),
            before: None,
            after: Some(after),
            cause: Cause::SideEffect,
            op: Some(idx),
        });
        Ok(())
    }
}

fn ack_field(op: &Value) -> Result<()> {
    match op.get("acknowledge_protection") {
        None | Some(Value::Bool(_)) => Ok(()),
        Some(other) => Err(invalid(format!(
            "\"acknowledge_protection\" must be true or false, got {other}"
        ))
        .at("acknowledge_protection")),
    }
}

/// Validate `format_from` for insert_rows / insert_cols; returns the value.
pub(crate) fn format_from(op: &Value, axis: Axis) -> Result<String> {
    let (allowed, default): (&[&str], &str) = match axis {
        Axis::Row => (&["above", "below", "none"], "above"),
        Axis::Col => (&["left", "right", "none"], "left"),
    };
    match &op["format_from"] {
        Value::Null if op.get("format_from").is_none() => Ok(default.to_string()),
        Value::String(s) => {
            let l = s.trim().to_ascii_lowercase();
            if allowed.contains(&l.as_str()) {
                return Ok(l);
            }
            let swap = match (axis, l.as_str()) {
                (Axis::Row, "left") => Some("above"),
                (Axis::Row, "right") => Some("below"),
                (Axis::Col, "above") => Some("left"),
                (Axis::Col, "below") => Some("right"),
                _ => None,
            };
            let mut r = invalid(format!(
                "\"format_from\" for {} must be one of: {}",
                if axis == Axis::Row { "rows" } else { "columns" },
                allowed.join(", ")
            ))
            .at("format_from");
            let cands: Vec<String> = match swap {
                Some(s) => vec![s.to_string()],
                None => closest(&l, allowed.iter().copied(), 2),
            };
            for c in cands {
                r.options.push(FixOption::ops(
                    format!("Use format_from '{c}'"),
                    vec![with(op, "format_from", json!(c))],
                ));
            }
            Err(r)
        }
        other => Err(invalid(format!(
            "\"format_from\" must be one of {}; got {other}",
            allowed.join(", ")
        ))
        .at("format_from")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_and_codes() {
        assert_eq!(parse_what(&json!({"what": "all"})).unwrap(), None);
        assert_eq!(
            parse_what(&json!({"what": ["fonts", "number_format"]})).unwrap(),
            Some(vec!["font", "number_format"])
        );
        let r = parse_what(&json!({"op":"copy_format","what": ["colour"]})).unwrap_err();
        assert_eq!(r.kind, RefusalKind::InvalidOp);
        assert!(format_code_problem("0.00%").is_none());
        assert!(format_code_problem("$#,##0;[Red]($#,##0)").is_none());
        assert!(format_code_problem("\"abc").is_some());
        assert!(format_code_problem("0;0;0;0;0").is_some());
        assert_eq!(format_from(&json!({}), Axis::Row).unwrap(), "above");
        let r = format_from(&json!({"format_from":"left"}), Axis::Row).unwrap_err();
        assert_eq!(r.options[0].ops[0]["format_from"], "above");
        let ch = parse_change(&json!({"bold": true, "fill": "#fff2cc"}), "number_format").unwrap();
        assert_eq!(ch.fill, Some(Some("FFFFF2CC".into())));
        assert!(parse_change(&json!({"horizontal": "centre"}), "number_format").is_err());
    }
}
