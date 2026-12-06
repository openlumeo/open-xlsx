//! Authoring ops for building workbooks: add / delete sheets, column widths,
//! frozen panes, data validation lists and new charts.
//!
//! Like every op, each one validates everything it can before touching the
//! package, records what it changed in the receipt, and refuses with
//! ready-to-run options when a fix is knowable.

use crate::addr::{
    cell_name, closest, col_letters, letters_col, parse_cell, qcell, qualified, quote_sheet, Rect,
    MAX_COL,
};
use crate::blank::{blank_sheet_xml, clean_sheet_name, sheet_name_problem, CT_WORKSHEET, NS_REL};
use crate::cells::Patch;
use crate::formula::{rewrite, tokenize, TokKind};
use crate::model::{FType, Val};
use crate::refmap::{same_sheet, split_qualified};
use crate::target::resolve;
use crate::xml::{
    esc_attr, esc_text, get_attr, open_of_empty, remove_attr, set_attr, Doc, Splicer, K,
};
use crate::XlsxEngine;
use lumeo_core::rels::{add_relationship, part_graph, rels_part_for};
use lumeo_core::{Cause, FixOption, ItemChange, Package, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const REL_WORKSHEET: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const REL_DRAWING: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing";
const REL_CHART: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart";
const CT_DRAWING: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";
const CT_CHART: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const NS_XDR: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

/// Child order of `<worksheet>` (CT_Worksheet).
const WS_ORDER: &[&str] = &[
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "drawingHF",
    "picture",
    "oleObjects",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

/// Most data points one chart series may reference.
const MAX_SERIES_POINTS: u64 = 100_000;

fn invalid(why: impl Into<String>) -> Refusal {
    Refusal::new(RefusalKind::InvalidOp, why)
}

fn with(base: &Value, key: &str, v: Value) -> Value {
    let mut o = base.clone();
    o[key] = v;
    o
}

/// Byte offset where a new `<name>` child of the worksheet root belongs.
fn ws_insert_at(doc: &Doc, root: usize, name: &str) -> usize {
    let k = WS_ORDER.iter().position(|n| *n == name).unwrap_or(0);
    let later = &WS_ORDER[k + 1..];
    doc.children(root)
        .into_iter()
        .find(|&c| later.contains(&doc.local(c)))
        .map(|c| doc.evs[c].start)
        .unwrap_or_else(|| doc.evs[doc.evs[root].close].start)
}

/// Relative relationship target from `from` part to `to` part.
pub(crate) fn rel_target(from: &str, to: &str) -> String {
    let from_dir: Vec<&str> = match from.rfind('/') {
        Some(i) => from[..i].split('/').collect(),
        None => vec![],
    };
    let to_segs: Vec<&str> = to.split('/').collect();
    let mut common = 0;
    while common < from_dir.len()
        && common + 1 < to_segs.len()
        && from_dir[common] == to_segs[common]
    {
        common += 1;
    }
    let mut out: Vec<String> = vec!["..".to_string(); from_dir.len() - common];
    out.extend(to_segs[common..].iter().map(|s| s.to_string()));
    out.join("/")
}

/// First `{prefix}{n}{suffix}` part name not in the package.
fn unused_part(pkg: &Package, prefix: &str, suffix: &str) -> String {
    let mut n = 1;
    loop {
        let cand = format!("{prefix}{n}{suffix}");
        if !pkg.has_part(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// Remove `<Override PartName="/part">` from [Content_Types].xml.
fn remove_override(pkg: &mut Package, part: &str) -> Result<()> {
    let name = lumeo_core::content_types::PART;
    let xml = pkg.part_str(name)?;
    let doc = Doc::parse(&xml, name)?;
    let mut sp = Splicer::new(&xml);
    let want = format!("/{}", part.trim_start_matches('/')).to_ascii_lowercase();
    for i in doc.find_all("Override") {
        if doc
            .attr(i, "PartName")
            .is_some_and(|p| p.to_ascii_lowercase() == want)
        {
            let (a, b) = doc.span(i);
            sp.replace(a, b, "");
        }
    }
    if sp.changed {
        pkg.set_part(name, sp.finish().into_bytes())?;
    }
    Ok(())
}

/// Remove the relationship `id` from `source`'s .rels part.
fn remove_relationship(pkg: &mut Package, source: &str, id: &str) -> Result<()> {
    let rels = rels_part_for(source);
    if !pkg.has_part(&rels) {
        return Ok(());
    }
    let xml = pkg.part_str(&rels)?;
    let doc = Doc::parse(&xml, &rels)?;
    let mut sp = Splicer::new(&xml);
    for i in doc.find_all("Relationship") {
        if doc.attr(i, "Id").as_deref() == Some(id) {
            let (a, b) = doc.span(i);
            sp.replace(a, b, "");
        }
    }
    if sp.changed {
        pkg.set_part(&rels, sp.finish().into_bytes())?;
    }
    Ok(())
}

/// Parse a column spec: "B", "B:D", 2, "2".
fn parse_cols(v: &Value) -> Option<(u32, u32)> {
    let one = |s: &str| -> Option<u32> {
        let s = s.trim().trim_start_matches('$');
        letters_col(s).or_else(|| s.parse().ok())
    };
    let (a, b) = match v {
        Value::Number(n) => {
            let c = n.as_u64()? as u32;
            (c, c)
        }
        Value::String(s) => match s.split_once(':') {
            Some((x, y)) => (one(x)?, one(y)?),
            None => {
                let c = one(s)?;
                (c, c)
            }
        },
        _ => return None,
    };
    let (a, b) = (a.min(b), a.max(b));
    (a >= 1 && b <= MAX_COL).then_some((a, b))
}

/// "Sheet!A1:B4" / "A1:B4" / "=$A$1:$A$4" -> (sheet name or default, rect).
fn parse_ref(s: &str, default_sheet: &str) -> Option<(String, Rect)> {
    let s = s.trim().trim_start_matches('=');
    let (sheet, a1) = if s.contains('!') {
        split_qualified(s)?
    } else {
        (default_sheet.to_string(), s.to_string())
    };
    let clean: String = a1.chars().filter(|&c| c != '$').collect();
    Some((sheet, Rect::parse(&clean)?))
}

fn abs_range(r: &Rect) -> String {
    let c = |row: u32, col: u32| format!("${}${}", col_letters(col), row);
    if r.is_cell() {
        c(r.r1, r.c1)
    } else {
        format!("{}:{}", c(r.r1, r.c1), c(r.r2, r.c2))
    }
}

impl XlsxEngine {
    fn sheet_by_field(&self, op: &Value, key: &str) -> Result<usize> {
        let name = op[key].as_str().ok_or_else(|| {
            invalid(format!("\"{key}\" must be a sheet name")).at(key.to_string())
        })?;
        self.wb.sheet_index(name).ok_or_else(|| {
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no sheet named '{name}'. Sheets: {}",
                    self.wb.sheet_names().join(", ")
                ),
            )
            .at(name.to_string());
            for c in closest(name, self.wb.sheet_names(), 3) {
                r.options.push(FixOption::ops(
                    format!("Use sheet '{c}'"),
                    vec![with(op, key, json!(c))],
                ));
            }
            r
        })
    }

    pub(crate) fn worksheet_only(&self, si: usize) -> Result<()> {
        if self.wb.sheets[si].is_worksheet {
            Ok(())
        } else {
            let n = &self.wb.sheets[si].name;
            Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!("'{n}' is a chart sheet, not a worksheet"),
            )
            .at(n.clone()))
        }
    }

    /// Keep the pre-edit error baseline aligned with sheet positions.
    fn remap_baseline(&mut self, f: impl Fn(usize) -> Option<usize>) {
        if let Some(b) = self.baseline_errors.get() {
            let nb = b.remap_sheets(f);
            let cell = std::sync::OnceLock::new();
            let _ = cell.set(nb);
            self.baseline_errors = std::sync::Arc::new(cell);
        }
    }

    /// Update docProps/app.xml sheet titles: insert `name` at sheet position
    /// `pos`, or remove `name`. Returns the new XML, or None if the part is
    /// absent or not in the usual shape (then it is left untouched).
    fn app_titles_edit(
        &self,
        insert: Option<usize>,
        name: &str,
    ) -> Result<Option<(String, String)>> {
        let root = lumeo_core::rels::relationships(&self.pkg, "")?;
        let Some(app) = root
            .iter()
            .find(|r| r.short_type() == "extended-properties")
            .and_then(|r| r.target_part.clone())
            .filter(|p| self.pkg.has_part(p))
        else {
            return Ok(None);
        };
        let xml = self.pkg.part_str(&app)?;
        let Ok(doc) = Doc::parse(&xml, &app) else {
            return Ok(None);
        };
        // HeadingPairs: <variant><lpstr>Worksheets</lpstr></variant><variant><i4>N</i4></variant>
        let Some(hp) = doc.find_first("HeadingPairs") else {
            return Ok(None);
        };
        let Some(tp) = doc.find_first("TitlesOfParts") else {
            return Ok(None);
        };
        let hp_vec = doc.child(hp, "vector");
        let tp_vec = doc.child(tp, "vector");
        let (Some(hv), Some(tv)) = (hp_vec, tp_vec) else {
            return Ok(None);
        };
        let variants = doc.children(hv);
        let mut before = 0usize; // titles listed before the worksheet group
        let mut count_el = None;
        let mut k = 0;
        while k + 1 < variants.len() {
            let label = doc
                .child(variants[k], "lpstr")
                .map(|l| doc.text(l))
                .unwrap_or_default();
            let n_el = doc.child(variants[k + 1], "i4");
            let n: usize = n_el
                .map(|e| doc.text(e))
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0);
            if label == "Worksheets" || label == "Arbeitsblätter" {
                count_el = n_el.map(|e| (e, n));
                break;
            }
            before += n;
            k += 2;
        }
        let Some((cnt, n)) = count_el else {
            return Ok(None);
        };
        let titles = doc.children(tv);
        let p = doc.prefix(tv).to_string();
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let new_count = match insert {
            Some(pos) => {
                let at = if pos < n && before + pos < titles.len() {
                    doc.evs[titles[before + pos]].start
                } else if before + n <= titles.len() && before + n > 0 {
                    doc.span(titles[before + n - 1]).1
                } else {
                    doc.evs[doc.evs[tv].close].start
                };
                edits.push((
                    doc.evs[tv].start,
                    doc.evs[tv].end,
                    set_attr(doc.raw(tv), "size", &(titles.len() + 1).to_string()),
                ));
                edits.push((at, at, format!("<{p}lpstr>{}</{p}lpstr>", esc_text(name))));
                n + 1
            }
            None => {
                let hit = titles
                    .iter()
                    .skip(before)
                    .take(n)
                    .find(|&&t| same_sheet(&doc.text(t), name));
                let Some(&t) = hit else {
                    return Ok(None);
                };
                edits.push((
                    doc.evs[tv].start,
                    doc.evs[tv].end,
                    set_attr(doc.raw(tv), "size", &(titles.len() - 1).to_string()),
                ));
                let (a, b) = doc.span(t);
                edits.push((a, b, String::new()));
                n.saturating_sub(1)
            }
        };
        let (a, b) = doc.inner_range(cnt);
        edits.push((a, b, new_count.to_string()));
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = Splicer::new(&xml);
        for (a, b, t) in edits {
            if a == b {
                sp.insert(a, &t);
            } else {
                sp.replace(a, b, &t);
            }
        }
        Ok(Some((app, sp.finish())))
    }

    // ---- add_sheet ---------------------------------------------------------

    pub(crate) fn op_add_sheet(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let name = op["name"]
            .as_str()
            .ok_or_else(|| invalid("\"name\" must be the new sheet's name").at("name"))?
            .to_string();
        if self.wb.workbook_protected {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                "the workbook structure is protected, so sheets cannot be added; ask the user to unprotect it",
            ));
        }
        if let Some(p) = sheet_name_problem(&name) {
            let n = self.wb.sheets.len() + 1;
            let clean = clean_sheet_name(&name, &format!("Sheet{n}"));
            return Err(invalid(p).at("name").with_option(FixOption::ops(
                format!("Use '{clean}'"),
                vec![with(op, "name", json!(clean))],
            )));
        }
        if let Some(other) = self.wb.sheet_index(&name) {
            let mut n = 2;
            let alt = loop {
                let cand: String = format!("{name} ({n})").chars().take(31).collect();
                if self.wb.sheet_index(&cand).is_none() {
                    break cand;
                }
                n += 1;
            };
            return Err(invalid(format!(
                "a sheet named '{}' already exists",
                self.wb.sheets[other].name
            ))
            .at("name")
            .with_option(FixOption::ops(
                format!("Use '{alt}'"),
                vec![with(op, "name", json!(alt))],
            )));
        }
        let pos = match &op["after"] {
            Value::Null => self.wb.sheets.len(),
            _ => self.sheet_by_field(op, "after")? + 1,
        };
        let wb_part = self.wb.part.clone();
        let wb_xml = self.pkg.part_str(&wb_part)?;
        let doc = Doc::parse(&wb_xml, &wb_part)?;
        let sheets_el = doc.find_first("sheets").ok_or_else(|| {
            Refusal::new(
                RefusalKind::CorruptPart,
                "the workbook part has no <sheets> list",
            )
            .at(wb_part.clone())
        })?;
        let sheet_els: Vec<usize> = doc
            .children(sheets_el)
            .into_iter()
            .filter(|&c| doc.local(c) == "sheet")
            .collect();
        let p = doc.prefix(sheets_el).to_string();
        let rprefix = sheet_els
            .first()
            .and_then(|&s| {
                crate::xml::attr_list(doc.raw(s))
                    .into_iter()
                    .find(|(k, _)| k.ends_with(":id"))
                    .map(|(k, _)| k[..k.len() - 3].to_string())
            })
            .unwrap_or_else(|| "r".to_string());
        let declares_r = wb_xml.contains(&format!("xmlns:{rprefix}=\"{NS_REL}\""))
            || wb_xml.contains(&format!("xmlns:{rprefix}='{NS_REL}'"));
        let sheet_id = self.wb.sheets.iter().map(|s| s.sheet_id).max().unwrap_or(0) + 1;

        // package: part, content type, relationship
        let part = unused_part(&self.pkg, "xl/worksheets/sheet", ".xml");
        self.pkg
            .add_part(&part, blank_sheet_xml(false).into_bytes())?;
        lumeo_core::content_types::set_override(&mut self.pkg, &part, CT_WORKSHEET)?;
        let rid = add_relationship(
            &mut self.pkg,
            &wb_part,
            REL_WORKSHEET,
            &rel_target(&wb_part, &part),
        )?;

        // workbook.xml: <sheet>, localSheetId and view indices at/after pos
        let ns_decl = if declares_r {
            String::new()
        } else {
            format!(" xmlns:{rprefix}=\"{NS_REL}\"")
        };
        let entry = format!(
            r#"<{p}sheet name="{}" sheetId="{sheet_id}"{ns_decl} {rprefix}:id="{rid}"/>"#,
            esc_attr(&name)
        );
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let at = if pos < sheet_els.len() {
            doc.evs[sheet_els[pos]].start
        } else if let Some(&last) = sheet_els.last() {
            doc.span(last).1
        } else {
            doc.evs[doc.evs[sheets_el].close].start
        };
        edits.push((at, at, entry));
        for d in doc.find_all("definedName") {
            if let Some(l) = doc
                .attr(d, "localSheetId")
                .and_then(|v| v.parse::<usize>().ok())
            {
                if l >= pos {
                    edits.push((
                        doc.evs[d].start,
                        doc.evs[d].end,
                        set_attr(doc.raw(d), "localSheetId", &(l + 1).to_string()),
                    ));
                }
            }
        }
        for v in doc.find_all("workbookView") {
            let mut tag = doc.raw(v).to_string();
            for a in ["activeTab", "firstSheet"] {
                if let Some(t) = get_attr(&tag, a).and_then(|x| x.parse::<usize>().ok()) {
                    if t >= pos && pos < self.wb.sheets.len() {
                        tag = set_attr(&tag, a, &(t + 1).to_string());
                    }
                }
            }
            if tag != doc.raw(v) {
                edits.push((doc.evs[v].start, doc.evs[v].end, tag));
            }
        }
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = Splicer::new(&wb_xml);
        for (a, b, t) in edits {
            if a == b {
                sp.insert(a, &t);
            } else {
                sp.replace(a, b, &t);
            }
        }
        let mut parts = vec![(wb_part, sp.finish())];
        if let Some(app) = self.app_titles_edit(Some(pos), &name)? {
            parts.push(app);
        }
        self.commit_parts(parts)?;
        if pos < self.wb.sheets.len() - 1 {
            self.remap_baseline(|i| Some(if i >= pos { i + 1 } else { i }));
        }
        receipt.items.push(ItemChange {
            location: format!("sheet:{name}"),
            what: "sheet".into(),
            before: None,
            after: Some(json!({"name": name, "position": pos + 1, "part": part})),
            cause: Cause::Requested,
            op: Some(idx),
        });
        Ok(())
    }

    // ---- delete_sheet ------------------------------------------------------

    pub(crate) fn op_delete_sheet(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let si = self.sheet_by_field(op, "sheet")?;
        let allow = match &op["allow_ref_errors"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err(invalid("\"allow_ref_errors\" must be true or false")),
        };
        let name = self.wb.sheets[si].name.clone();
        let wb = self.wb.clone();
        if wb.workbook_protected {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                "the workbook structure is protected, so sheets cannot be deleted; ask the user to unprotect it",
            )
            .at(name));
        }
        let visible_others = wb
            .sheets
            .iter()
            .enumerate()
            .filter(|(i, s)| *i != si && s.state == "visible")
            .count();
        if visible_others == 0 {
            return Err(invalid(format!(
                "'{name}' is the only visible sheet; a workbook must keep at least one"
            ))
            .at(name.clone())
            .with_option(FixOption::ops(
                "Add a new sheet first, then delete this one",
                vec![
                    json!({"op": "add_sheet", "name": format!("{name} (new)").chars().take(31).collect::<String>()}),
                    op.clone(),
                ],
            )));
        }
        // Structures we cannot repair: refuse even with allow_ref_errors.
        let mut blockers = vec![];
        for p in &wb.pivots {
            if p.sheet.as_deref().is_some_and(|s| same_sheet(s, &name))
                || p.name
                    .as_deref()
                    .is_some_and(|n| wb.table(n).is_some_and(|t| t.sheet == si))
            {
                blockers.push(format!(
                    "pivot cache {} reads its data from '{name}'",
                    p.part
                ));
            }
        }
        if wb.pivot_tables.iter().any(|(s, _)| *s == si) {
            blockers.push(format!("'{name}' holds a pivot table"));
        }
        let hits_sheet = |f: &str| -> bool {
            tokenize(f).iter().any(|t| match &t.kind {
                TokKind::Ref {
                    sheet: Some(sr), ..
                }
                | TokKind::Name {
                    sheet: Some(sr), ..
                } => {
                    sr.book.is_none()
                        && (same_sheet(&sr.first, &name)
                            || sr.last.as_deref().is_some_and(|l| same_sheet(l, &name)))
                }
                TokKind::Struct {
                    table: Some(tn), ..
                } => wb.table(tn).is_some_and(|t| t.sheet == si),
                _ => false,
            })
        };
        for ch in &wb.charts {
            if ch.sheet == Some(si) {
                continue;
            }
            if ch
                .series
                .iter()
                .any(|s| s.refs.iter().any(|(_, f)| hits_sheet(f)))
            {
                blockers.push(format!("chart {} plots data from '{name}'", ch.part));
            }
        }
        for (oi, s) in wb.sheets.iter().enumerate() {
            if oi == si {
                continue;
            }
            for v in &s.data.validations {
                if v.formula1
                    .iter()
                    .chain(v.formula2.iter())
                    .any(|f| hits_sheet(f))
                {
                    blockers.push(format!("a data validation on '{}' uses '{name}'", s.name));
                }
            }
            for c in &s.data.cond_fmts {
                if c.formulas.iter().any(|f| hits_sheet(f)) {
                    blockers.push(format!(
                        "a conditional format on '{}' uses '{name}'",
                        s.name
                    ));
                }
            }
        }
        if !blockers.is_empty() {
            blockers.dedup();
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "'{name}' cannot be deleted safely: {}. Change or remove those first",
                    blockers.join("; ")
                ),
            )
            .at(name));
        }
        // Formulas and names that would turn into #REF!.
        let mut cell_hits: Vec<(usize, u32, u32)> = vec![];
        for (oi, s) in wb.sheets.iter().enumerate() {
            if oi == si {
                continue;
            }
            for (&(r, c), cell) in &s.data.cells {
                if let Some(f) = &cell.formula {
                    if hits_sheet(f) {
                        if matches!(cell.ftype, FType::Array(_)) {
                            return Err(Refusal::new(
                                RefusalKind::UnsupportedStructure,
                                format!(
                                    "the array formula at {} uses '{name}'; change it before deleting the sheet",
                                    qcell(&s.name, r, c)
                                ),
                            )
                            .at(qcell(&s.name, r, c)));
                        }
                        cell_hits.push((oi, r, c));
                    }
                }
            }
        }
        let name_hits: Vec<String> = wb
            .names
            .iter()
            .filter(|n| n.local_sheet != Some(si) && hits_sheet(&n.formula))
            .map(|n| n.name.clone())
            .collect();
        if !allow && (!cell_hits.is_empty() || !name_hits.is_empty()) {
            let mut locs: Vec<String> = cell_hits
                .iter()
                .map(|(s, r, c)| qcell(&wb.sheets[*s].name, *r, *c))
                .collect();
            locs.extend(name_hits.iter().map(|n| format!("name:{n}")));
            let shown: Vec<String> = locs.iter().take(10).cloned().collect();
            return Err(Refusal::new(
                RefusalKind::WouldBreakReferences,
                format!(
                    "{} formula(s)/name(s) refer to '{name}' and would become #REF!: {}{}",
                    locs.len(),
                    shown.join(", "),
                    if locs.len() > shown.len() {
                        ", ..."
                    } else {
                        ""
                    }
                ),
            )
            .at(name)
            .with_option(FixOption::ops(
                "Delete anyway and let those references become #REF!",
                vec![with(op, "allow_ref_errors", json!(true))],
            )));
        }

        // 1. rewrite formulas on other sheets
        let rewrite_f = |f: &str| -> String {
            let toks = tokenize(f);
            rewrite(f, &toks, |t| match &t.kind {
                TokKind::Ref {
                    sheet: Some(sr), ..
                }
                | TokKind::Name {
                    sheet: Some(sr), ..
                } if sr.book.is_none()
                    && (same_sheet(&sr.first, &name)
                        || sr.last.as_deref().is_some_and(|l| same_sheet(l, &name))) =>
                {
                    Some("#REF!".to_string())
                }
                TokKind::Struct {
                    table: Some(tn), ..
                } if wb.table(tn).is_some_and(|t| t.sheet == si) => Some("#REF!".to_string()),
                _ => None,
            })
        };
        let mut by_sheet: BTreeMap<usize, BTreeMap<(u32, u32), Patch>> = BTreeMap::new();
        let mut changed: Vec<(usize, u32, u32)> = vec![];
        for &(oi, r, c) in &cell_hits {
            let sd = &wb.sheets[oi].data;
            let cell = sd.get(r, c).expect("hit cell exists");
            let f = cell.formula.clone().unwrap_or_default();
            let nf = rewrite_f(&f);
            // a shared group is made explicit as a whole so no member loses its master
            if let FType::Shared { si: gid, .. } = &cell.ftype {
                for (&(rr, cc), other) in &sd.cells {
                    if let FType::Shared { si: g2, .. } = &other.ftype {
                        if g2 == gid {
                            let of = other.formula.clone().unwrap_or_default();
                            by_sheet
                                .entry(oi)
                                .or_default()
                                .entry((rr, cc))
                                .or_insert_with(|| Patch::Explicit(rewrite_f(&of)));
                        }
                    }
                }
            }
            by_sheet
                .entry(oi)
                .or_default()
                .insert((r, c), Patch::Explicit(nf.clone()));
            receipt.items.push(ItemChange {
                location: qcell(&wb.sheets[oi].name, r, c),
                what: "formula".into(),
                before: Some(json!(format!("={f}"))),
                after: Some(json!(format!("={nf}"))),
                cause: Cause::SideEffect,
                op: Some(idx),
            });
            changed.push((oi, r, c));
        }
        if !by_sheet.is_empty() {
            self.patch_cells(by_sheet)?;
            let seeds: Vec<(usize, Rect)> = changed
                .iter()
                .map(|&(s, r, c)| (s, Rect::cell(r, c)))
                .collect();
            self.invalidate(&seeds, &changed, receipt, idx)?;
        }

        // 2. workbook.xml: drop the sheet, fix names and view indices
        let wb_part = self.wb.part.clone();
        let wb_xml = self.pkg.part_str(&wb_part)?;
        let doc = Doc::parse(&wb_xml, &wb_part)?;
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let sheet_els: Vec<usize> = doc.find_all("sheet");
        if let Some(&el) = sheet_els.get(si) {
            let (a, b) = doc.span(el);
            edits.push((a, b, String::new()));
        }
        let visible_after: Vec<usize> = self
            .wb
            .sheets
            .iter()
            .enumerate()
            .filter(|(i, s)| *i != si && s.state == "visible")
            .map(|(i, _)| if i > si { i - 1 } else { i })
            .collect();
        for d in doc.find_all("definedName") {
            let local = doc
                .attr(d, "localSheetId")
                .and_then(|v| v.parse::<usize>().ok());
            let (a, b) = doc.span(d);
            if local == Some(si) {
                edits.push((a, b, String::new()));
                receipt.items.push(ItemChange {
                    location: format!("name:{}", doc.attr(d, "name").unwrap_or_default()),
                    what: "defined_name".into(),
                    before: Some(json!(doc.text(d))),
                    after: None,
                    cause: Cause::SideEffect,
                    op: Some(idx),
                });
                continue;
            }
            let text = doc.text(d);
            let new_text = if hits_sheet(&text) {
                Some(rewrite_f(&text))
            } else {
                None
            };
            let mut tag = doc.raw(d).to_string();
            if let Some(l) = local {
                if l > si {
                    tag = set_attr(&tag, "localSheetId", &(l - 1).to_string());
                }
            }
            if new_text.is_none() && tag == doc.raw(d) {
                continue;
            }
            let inner = match &new_text {
                Some(t) => {
                    receipt.items.push(ItemChange {
                        location: format!("name:{}", doc.attr(d, "name").unwrap_or_default()),
                        what: "defined_name".into(),
                        before: Some(json!(text)),
                        after: Some(json!(t)),
                        cause: Cause::SideEffect,
                        op: Some(idx),
                    });
                    esc_text(t)
                }
                None => doc.inner_raw(d).to_string(),
            };
            if doc.evs[d].kind == K::Empty {
                edits.push((a, b, tag));
            } else {
                edits.push((a, b, format!("{tag}{inner}{}", doc.raw(doc.evs[d].close))));
            }
        }
        for v in doc.find_all("workbookView") {
            let mut tag = doc.raw(v).to_string();
            for attr in ["activeTab", "firstSheet"] {
                if let Some(t) = get_attr(&tag, attr).and_then(|x| x.parse::<usize>().ok()) {
                    let nt = if t > si {
                        t - 1
                    } else if t == si {
                        // the nearest visible sheet takes over
                        visible_after
                            .iter()
                            .copied()
                            .find(|&i| i >= si)
                            .or_else(|| visible_after.last().copied())
                            .unwrap_or(0)
                    } else {
                        t
                    };
                    if nt != t {
                        tag = if nt == 0 {
                            remove_attr(&tag, attr)
                        } else {
                            set_attr(&tag, attr, &nt.to_string())
                        };
                    }
                }
            }
            if tag != doc.raw(v) {
                edits.push((doc.evs[v].start, doc.evs[v].end, tag));
            }
        }
        edits.sort_by_key(|e| (e.0, e.1));
        let mut sp = Splicer::new(&wb_xml);
        for (a, b, t) in edits {
            sp.replace(a, b, &t);
        }
        let new_wb_xml = sp.finish();

        // 3. parts reachable only through the sheet
        let sheet_part = self.wb.sheets[si].part.clone();
        let rid = self.wb.sheets[si].rid.clone();
        let sheet_id = self.wb.sheets[si].sheet_id;
        let edges = part_graph(&self.pkg)?;
        let reach = |start: &str, skip: Option<(&str, &str)>| -> BTreeSet<String> {
            let mut seen = BTreeSet::new();
            let mut q = VecDeque::from([start.to_string()]);
            while let Some(p) = q.pop_front() {
                for e in edges.iter().filter(|e| e.source == p) {
                    let Some(t) = &e.rel.target_part else {
                        continue;
                    };
                    if skip.is_some_and(|(s, d)| s == e.source && d == t) {
                        continue;
                    }
                    if seen.insert(t.clone()) {
                        q.push_back(t.clone());
                    }
                }
            }
            seen
        };
        let keep = reach("", Some((wb_part.as_str(), sheet_part.as_str())));
        let mut doomed: BTreeSet<String> = reach(&sheet_part, None);
        doomed.insert(sheet_part.clone());
        doomed.retain(|p| !keep.contains(p) && self.pkg.has_part(p));
        let app_edit = self.app_titles_edit(None, &name)?;
        let calc_chain = self.wb.calc_chain.clone();

        remove_relationship(&mut self.pkg, &wb_part, &rid)?;
        for p in &doomed {
            self.pkg.remove_part(p)?;
            remove_override(&mut self.pkg, p)?;
            let rels = rels_part_for(p);
            if self.pkg.has_part(&rels) {
                self.pkg.remove_part(&rels)?;
            }
        }
        let mut parts = vec![(wb_part.clone(), new_wb_xml)];
        if let Some(app) = app_edit {
            parts.push(app);
        }
        if let Some(cc) = calc_chain {
            if let Some(new) =
                crate::structural::rewrite_calc_chain(&self.pkg, &cc, |sid, r, c| {
                    (sid != sheet_id).then_some((r, c))
                })?
            {
                if new.contains("<c ") || new.contains(":c ") {
                    parts.push((cc, new));
                } else {
                    // an empty calcChain is invalid; Excel rebuilds it
                    let rid = self
                        .wb
                        .rels
                        .iter()
                        .find(|r| r.target_part.as_deref() == Some(cc.as_str()))
                        .map(|r| r.id.clone());
                    if let Some(rid) = rid {
                        remove_relationship(&mut self.pkg, &wb_part, &rid)?;
                    }
                    self.pkg.remove_part(&cc)?;
                    remove_override(&mut self.pkg, &cc)?;
                }
            }
        }
        self.commit_parts(parts)?;
        let prefix = format!("{}!", quote_sheet(&name));
        self.stale.retain(|s| !s.starts_with(&prefix));
        self.remap_baseline(|i| match i.cmp(&si) {
            std::cmp::Ordering::Less => Some(i),
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(i - 1),
        });
        receipt.items.push(ItemChange {
            location: format!("sheet:{name}"),
            what: "sheet".into(),
            before: Some(json!({"name": name, "position": si + 1, "part": sheet_part})),
            after: None,
            cause: Cause::Requested,
            op: Some(idx),
        });
        if doomed.len() > 1 {
            receipt.warnings.push(format!(
                "deleting '{name}' also removed the parts only it used: {}",
                doomed
                    .iter()
                    .filter(|p| **p != sheet_part)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        Ok(())
    }

    // ---- set_column_width --------------------------------------------------

    pub(crate) fn op_set_column_width(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let si = self.sheet_by_field(op, "sheet")?;
        self.worksheet_only(si)?;
        let sheet = self.wb.sheets[si].name.clone();
        let (c1, c2) = parse_cols(&op["col"]).ok_or_else(|| {
            invalid("\"col\" must be a column letter (\"B\"), a span (\"B:D\") or a column number")
                .at("col")
        })?;
        let width = op["width"]
            .as_f64()
            .filter(|w| w.is_finite())
            .ok_or_else(|| {
                invalid("\"width\" must be a number of characters, e.g. 12").at("width")
            })?;
        if width <= 0.0 || width > 255.0 {
            let fixed = width.clamp(1.0, 255.0);
            return Err(invalid(format!(
                "column width {width} is out of range; Excel allows more than 0 and up to 255 characters"
            ))
            .at("width")
            .with_option(FixOption::ops(
                format!("Use width {fixed}"),
                vec![with(op, "width", json!(fixed))],
            )));
        }
        let part = self.wb.sheets[si].part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let root = doc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "empty worksheet").at(part.clone())
        })?;
        let p = doc.prefix(root).to_string();
        let w = crate::model::fmt_num(width);
        let cols_el = doc.child(root, "cols");
        // existing <col> pieces: (min, max, raw tag)
        let mut pieces: Vec<(u32, u32, String)> = vec![];
        if let Some(ce) = cols_el {
            for c in doc.children(ce) {
                if doc.local(c) != "col" {
                    continue;
                }
                let lo = doc.attr(c, "min").and_then(|v| v.parse().ok()).unwrap_or(0);
                let hi = doc
                    .attr(c, "max")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(lo);
                let raw = if doc.evs[c].kind == K::Empty {
                    doc.raw(c).to_string()
                } else {
                    let (a, b) = doc.span(c);
                    doc.src[a..b].to_string()
                };
                pieces.push((lo, hi, raw));
            }
        }
        let set_span = |raw: &str, lo: u32, hi: u32| -> String {
            let t = set_attr(raw, "min", &lo.to_string());
            set_attr(&t, "max", &hi.to_string())
        };
        let mut before_w: BTreeSet<String> = BTreeSet::new();
        let mut out: Vec<(u32, u32, String)> = vec![];
        let mut covered: Vec<(u32, u32)> = vec![];
        for (lo, hi, raw) in &pieces {
            if *hi < c1 || *lo > c2 {
                out.push((*lo, *hi, raw.clone()));
                continue;
            }
            if *lo < c1 {
                out.push((*lo, c1 - 1, set_span(raw, *lo, c1 - 1)));
            }
            let (a, b) = ((*lo).max(c1), (*hi).min(c2));
            before_w.insert(get_attr(raw, "width").unwrap_or_else(|| "default".into()));
            let t = set_span(raw, a, b);
            let t = set_attr(&set_attr(&t, "width", &w), "customWidth", "1");
            out.push((a, b, t));
            covered.push((a, b));
            if *hi > c2 {
                out.push((c2 + 1, *hi, set_span(raw, c2 + 1, *hi)));
            }
        }
        // gaps inside the target not covered by an existing <col>
        covered.sort();
        let mut next = c1;
        let mut gaps = vec![];
        for (a, b) in &covered {
            if *a > next {
                gaps.push((next, a - 1));
            }
            next = next.max(b + 1);
        }
        if next <= c2 {
            gaps.push((next, c2));
        }
        if !gaps.is_empty() {
            before_w.insert("default".into());
        }
        for (a, b) in gaps {
            out.push((
                a,
                b,
                format!(r#"<{p}col min="{a}" max="{b}" width="{w}" customWidth="1"/>"#),
            ));
        }
        out.sort_by_key(|x| x.0);
        let body: String = out.into_iter().map(|x| x.2).collect();
        let mut sp = Splicer::new(&xml);
        match cols_el {
            Some(ce) => {
                let (a, b) = doc.span(ce);
                let open = if doc.evs[ce].kind == K::Empty {
                    open_of_empty(doc.raw(ce))
                } else {
                    doc.raw(ce).to_string()
                };
                sp.replace(a, b, &format!("{open}{body}</{}>", doc.name(ce)));
            }
            None => {
                let at = ws_insert_at(&doc, root, "cols");
                sp.insert(at, &format!("<{p}cols>{body}</{p}cols>"));
            }
        }
        let new = sp.finish();
        self.commit_parts(vec![(part, new)])?;
        let span = format!("{}:{}", col_letters(c1), col_letters(c2));
        receipt.items.push(ItemChange {
            location: format!("{}!{span}", quote_sheet(&sheet)),
            what: "column_width".into(),
            before: Some(if before_w.len() == 1 {
                let b = before_w.into_iter().next().unwrap();
                b.parse::<f64>()
                    .map(crate::model::num_json)
                    .unwrap_or(json!(b))
            } else {
                json!("mixed")
            }),
            after: Some(crate::model::num_json(width)),
            cause: Cause::Requested,
            op: Some(idx),
        });
        Ok(())
    }

    // ---- freeze_panes ------------------------------------------------------

    pub(crate) fn op_freeze_panes(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let si = self.sheet_by_field(op, "sheet")?;
        self.worksheet_only(si)?;
        let sheet = self.wb.sheets[si].name.clone();
        let cell_s = op["cell"].as_str().unwrap_or_default();
        let (r, c) = parse_cell(&cell_s.replace('$', "")).ok_or_else(|| {
            invalid("\"cell\" must be the first unfrozen cell, e.g. \"B2\" (freeze row 1 and column A) or \"A1\" (unfreeze)")
                .at("cell")
        })?;
        let (xs, ys) = (c - 1, r - 1);
        let part = self.wb.sheets[si].part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let root = doc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "empty worksheet").at(part.clone())
        })?;
        let p = doc.prefix(root).to_string();
        let tl = cell_name(r, c);
        let pane = if xs == 0 && ys == 0 {
            String::new()
        } else {
            let active = match (xs > 0, ys > 0) {
                (true, true) => "bottomRight",
                (true, false) => "topRight",
                _ => "bottomLeft",
            };
            let mut s = format!("<{p}pane");
            if xs > 0 {
                s.push_str(&format!(r#" xSplit="{xs}""#));
            }
            if ys > 0 {
                s.push_str(&format!(r#" ySplit="{ys}""#));
            }
            s.push_str(&format!(
                r#" topLeftCell="{tl}" activePane="{active}" state="frozen"/><{p}selection pane="{active}" activeCell="{tl}" sqref="{tl}"/>"#
            ));
            s
        };
        let mut before = Value::Null;
        let mut sp = Splicer::new(&xml);
        let svs = doc.child(root, "sheetViews");
        let sv = svs.and_then(|s| doc.child(s, "sheetView"));
        match (svs, sv) {
            (_, Some(v)) => {
                let kids = doc.children(v);
                if let Some(&pn) = kids.iter().find(|&&k| doc.local(k) == "pane") {
                    if doc.attr(pn, "state").as_deref() == Some("frozen") {
                        before = json!(doc.attr(pn, "topLeftCell"));
                    }
                }
                if doc.evs[v].kind == K::Empty {
                    if !pane.is_empty() {
                        let open = open_of_empty(doc.raw(v));
                        sp.replace(
                            doc.evs[v].start,
                            doc.evs[v].end,
                            &format!("{open}{pane}</{}>", doc.name(v)),
                        );
                    }
                } else {
                    sp.insert(doc.evs[v].end, &pane);
                    for k in kids {
                        if matches!(doc.local(k), "pane" | "selection") {
                            let (a, b) = doc.span(k);
                            sp.replace(a, b, "");
                        }
                    }
                }
            }
            (Some(s), None) => {
                let view = format!(r#"<{p}sheetView workbookViewId="0">{pane}</{p}sheetView>"#);
                if doc.evs[s].kind == K::Empty {
                    let open = open_of_empty(doc.raw(s));
                    sp.replace(
                        doc.evs[s].start,
                        doc.evs[s].end,
                        &format!("{open}{view}</{}>", doc.name(s)),
                    );
                } else {
                    sp.insert(doc.evs[doc.evs[s].close].start, &view);
                }
            }
            (None, None) => {
                let at = ws_insert_at(&doc, root, "sheetViews");
                sp.insert(
                    at,
                    &format!(r#"<{p}sheetViews><{p}sheetView workbookViewId="0">{pane}</{p}sheetView></{p}sheetViews>"#),
                );
            }
        }
        let new = sp.finish();
        if new != xml {
            self.commit_parts(vec![(part, new)])?;
        }
        receipt.items.push(ItemChange {
            location: format!("sheet:{sheet}"),
            what: "frozen_panes".into(),
            before: Some(before).filter(|b| !b.is_null()),
            after: if pane.is_empty() {
                None
            } else {
                Some(json!(tl))
            },
            cause: Cause::Requested,
            op: Some(idx),
        });
        Ok(())
    }

    // ---- add_data_validation -----------------------------------------------

    pub(crate) fn op_add_validation(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let base = op.clone();
        let retarget = move |t: &str| -> Option<FixOption> {
            Some(FixOption::ops(
                format!("Use {t}"),
                vec![with(&base, "target", json!(t))],
            ))
        };
        let res = resolve(&self.wb, &op["target"], &retarget)?;
        let si = res.sheet;
        self.worksheet_only(si)?;
        let sheet = self.wb.sheets[si].name.clone();
        let rect = res.rect;
        let loc = qualified(&sheet, &rect);
        let kind = op["type"].as_str().unwrap_or_default();
        const TYPES: &[&str] = &[
            "list",
            "whole",
            "decimal",
            "date",
            "time",
            "textLength",
            "custom",
        ];
        if !TYPES.contains(&kind) {
            let mut r = invalid(format!("\"type\" must be one of {}", TYPES.join(", "))).at("type");
            for c in closest(kind, TYPES.iter().copied(), 2) {
                r.options.push(FixOption::ops(
                    format!("Use type '{c}'"),
                    vec![with(op, "type", json!(c))],
                ));
            }
            return Err(r);
        }
        let flag = |k: &str, default: bool| -> Result<bool> {
            match &op[k] {
                Value::Null => Ok(default),
                Value::Bool(b) => Ok(*b),
                _ => Err(invalid(format!("\"{k}\" must be true or false")).at(k.to_string())),
            }
        };
        let allow_blank = flag("allow_blank", true)?;
        let dropdown = flag("in_cell_dropdown", true)?;
        let show_input = flag("show_input", true)?;
        let show_error = flag("show_error", true)?;
        let text = |k: &str, max: usize| -> Result<Option<String>> {
            match &op[k] {
                Value::Null => Ok(None),
                Value::String(s) if s.chars().count() <= max => Ok(Some(s.clone())),
                Value::String(_) => Err(invalid(format!(
                    "\"{k}\" is longer than Excel's {max} characters"
                ))
                .at(k.to_string())),
                _ => Err(invalid(format!("\"{k}\" must be a string")).at(k.to_string())),
            }
        };
        let error_title = text("error_title", 32)?;
        let error = text("error", 255)?;
        let prompt_title = text("prompt_title", 32)?;
        let prompt = text("prompt", 255)?;
        let error_style = match op["error_style"].as_str() {
            None if op["error_style"].is_null() => None,
            Some(s @ ("stop" | "warning" | "information")) => Some(s.to_string()),
            _ => {
                return Err(
                    invalid("\"error_style\" must be stop, warning or information")
                        .at("error_style"),
                )
            }
        };
        let formula_value = |v: &Value, k: &str| -> Result<String> {
            match v {
                Value::Number(n) => Ok(crate::model::fmt_num(n.as_f64().unwrap_or(0.0))),
                Value::String(s) if !s.trim().is_empty() => {
                    Ok(s.trim().trim_start_matches('=').to_string())
                }
                _ => Err(
                    invalid(format!("\"{k}\" must be a number or a formula string"))
                        .at(k.to_string()),
                ),
            }
        };
        let mut operator = None;
        let (f1, f2) = if kind == "list" {
            match (&op["values"], &op["source"]) {
                (Value::Array(vals), Value::Null) => {
                    if vals.is_empty() {
                        return Err(invalid("\"values\" is empty; give the allowed entries, e.g. [\"Low\", \"High\"]").at("values"));
                    }
                    let mut items = vec![];
                    for v in vals {
                        let s = match v {
                            Value::String(s) => s.clone(),
                            Value::Number(n) => crate::model::fmt_num(n.as_f64().unwrap_or(0.0)),
                            Value::Bool(b) => if *b { "TRUE".into() } else { "FALSE".into() },
                            _ => return Err(invalid("each list value must be a string or number").at("values")),
                        };
                        if s.contains(',') || s.contains('"') {
                            return Err(invalid(format!(
                                "the list entry '{s}' contains a comma or quote, which an inline Excel list cannot hold; put the entries in cells and pass \"source\": \"Lists!$A$1:$A$3\""
                            ))
                            .at("values"));
                        }
                        items.push(s);
                    }
                    let f = format!("\"{}\"", items.join(","));
                    if f.chars().count() > 257 {
                        return Err(invalid(
                            "an inline list is limited to 255 characters; put the entries in cells and pass \"source\" instead",
                        )
                        .at("values"));
                    }
                    (f, None)
                }
                (Value::Null, Value::String(s)) => {
                    let (ss, sr) = parse_ref(s, &sheet).ok_or_else(|| {
                        invalid("\"source\" must be a range like \"Lists!$A$1:$A$3\"").at("source")
                    })?;
                    let Some(src_i) = self.wb.sheet_index(&ss) else {
                        return Err(Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!("\"source\" names sheet '{ss}', which does not exist"),
                        )
                        .at("source"));
                    };
                    if sr.rows() > 1 && sr.cols() > 1 {
                        return Err(invalid("a list source must be one row or one column").at("source"));
                    }
                    let f = if src_i == si && !s.contains('!') {
                        abs_range(&sr)
                    } else {
                        format!("{}!{}", quote_sheet(&self.wb.sheets[src_i].name), abs_range(&sr))
                    };
                    (f, None)
                }
                _ => {
                    return Err(invalid("a list validation needs exactly one of \"values\" (an array) or \"source\" (a range)")
                        .with_option(FixOption::ops(
                            "Give the allowed values inline",
                            vec![with(op, "values", json!(["Yes", "No"]))],
                        )))
                }
            }
        } else {
            if !op["values"].is_null() || !op["source"].is_null() {
                return Err(invalid(format!(
                    "\"values\"/\"source\" only apply to list validations, not '{kind}'"
                )));
            }
            let f1 = formula_value(&op["formula1"], "formula1")?;
            if kind == "custom" {
                (f1, None)
            } else {
                const OPS: &[&str] = &[
                    "between",
                    "notBetween",
                    "equal",
                    "notEqual",
                    "greaterThan",
                    "lessThan",
                    "greaterThanOrEqual",
                    "lessThanOrEqual",
                ];
                let o = op["operator"].as_str().unwrap_or("between");
                if !OPS.contains(&o) {
                    return Err(
                        invalid(format!("\"operator\" must be one of {}", OPS.join(", ")))
                            .at("operator"),
                    );
                }
                let f2 = if matches!(o, "between" | "notBetween") {
                    Some(formula_value(&op["formula2"], "formula2")?)
                } else {
                    None
                };
                if o != "between" {
                    operator = Some(o.to_string());
                }
                (f1, f2)
            }
        };
        // Overlapping validations: Excel keeps one rule per cell.
        let sd = self.wb.data(si);
        if let Some(v) = sd
            .validations
            .iter()
            .find(|v| v.sqref.iter().any(|q| q.intersects(&rect)))
        {
            let existing: Vec<String> = v.sqref.iter().map(|q| q.a1()).collect();
            return Err(Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "{loc} overlaps the existing data validation on {}; Excel allows one rule per cell",
                    existing.join(" ")
                ),
            )
            .at(loc));
        }
        let part = self.wb.sheets[si].part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let root = doc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "empty worksheet").at(part.clone())
        })?;
        let p = doc.prefix(root).to_string();
        let mut el = format!(r#"<{p}dataValidation type="{kind}""#);
        if let Some(o) = &operator {
            el.push_str(&format!(r#" operator="{o}""#));
        }
        if let Some(s) = &error_style {
            if s != "stop" {
                el.push_str(&format!(r#" errorStyle="{s}""#));
            }
        }
        if allow_blank {
            el.push_str(r#" allowBlank="1""#);
        }
        if kind == "list" && !dropdown {
            // OOXML's showDropDown="1" means "hide the in-cell dropdown"
            el.push_str(r#" showDropDown="1""#);
        }
        if show_input {
            el.push_str(r#" showInputMessage="1""#);
        }
        if show_error {
            el.push_str(r#" showErrorMessage="1""#);
        }
        for (k, v) in [
            ("errorTitle", &error_title),
            ("error", &error),
            ("promptTitle", &prompt_title),
            ("prompt", &prompt),
        ] {
            if let Some(v) = v {
                el.push_str(&format!(r#" {k}="{}""#, esc_attr(v)));
            }
        }
        el.push_str(&format!(
            r#" sqref="{}"><{p}formula1>{}</{p}formula1>"#,
            rect.a1(),
            esc_text(&f1)
        ));
        if let Some(f2) = &f2 {
            el.push_str(&format!("<{p}formula2>{}</{p}formula2>", esc_text(f2)));
        }
        el.push_str(&format!("</{p}dataValidation>"));
        let mut sp = Splicer::new(&xml);
        let dvs = doc.child(root, "dataValidations");
        match dvs {
            Some(d) => {
                let n = doc
                    .children(d)
                    .iter()
                    .filter(|&&c| doc.local(c) == "dataValidation")
                    .count()
                    + 1;
                if doc.evs[d].kind == K::Empty {
                    let open = set_attr(&open_of_empty(doc.raw(d)), "count", &n.to_string());
                    sp.replace(
                        doc.evs[d].start,
                        doc.evs[d].end,
                        &format!("{open}{el}</{}>", doc.name(d)),
                    );
                } else {
                    sp.replace(
                        doc.evs[d].start,
                        doc.evs[d].end,
                        &set_attr(doc.raw(d), "count", &n.to_string()),
                    );
                    sp.insert(doc.evs[doc.evs[d].close].start, &el);
                }
            }
            None => {
                let at = ws_insert_at(&doc, root, "dataValidations");
                sp.insert(
                    at,
                    &format!(r#"<{p}dataValidations count="1">{el}</{p}dataValidations>"#),
                );
            }
        }
        self.commit_parts(vec![(part, sp.finish())])?;
        // cells that already break the new rule (list literals only)
        if kind == "list" && f1.starts_with('"') {
            let allowed: Vec<String> = f1
                .trim_matches('"')
                .split(',')
                .map(|s| s.to_lowercase())
                .collect();
            let sd = self.wb.data(si);
            let bad: Vec<String> = sd
                .cells
                .iter()
                .filter(|(&(r, c), _)| rect.contains(r, c))
                .filter(|(_, cell)| {
                    let shown = match &cell.value {
                        Val::Empty => return false,
                        Val::Str(s) => s.to_lowercase(),
                        v => v.display().to_lowercase(),
                    };
                    !allowed.contains(&shown)
                })
                .map(|(&(r, c), _)| cell_name(r, c))
                .collect();
            if !bad.is_empty() {
                receipt.warnings.push(format!(
                    "{} on '{sheet}' already hold values outside the new list; Excel keeps them until they are edited",
                    bad.join(", ")
                ));
            }
        }
        receipt.items.push(ItemChange {
            location: loc,
            what: "data_validation".into(),
            before: None,
            after: Some(json!({"type": kind, "formula1": f1, "formula2": f2})),
            cause: Cause::Requested,
            op: Some(idx),
        });
        Ok(())
    }

    // ---- add_chart ---------------------------------------------------------

    pub(crate) fn op_add_chart(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let si = self.sheet_by_field(op, "sheet")?;
        self.worksheet_only(si)?;
        let sheet = self.wb.sheets[si].name.clone();
        let anchor_s = op["anchor"].as_str().unwrap_or_default().replace('$', "");
        let (ar, ac) = parse_cell(&anchor_s).ok_or_else(|| {
            invalid("\"anchor\" must be the cell for the chart's top-left corner, e.g. \"F2\"")
                .at("anchor")
        })?;
        const KINDS: &[&str] = &["column", "bar", "line", "pie"];
        let kind = op["type"].as_str().unwrap_or_default();
        if !KINDS.contains(&kind) {
            let mut r = invalid(format!(
                "\"type\" must be one of {} (column = vertical bars, bar = horizontal bars)",
                KINDS.join(", ")
            ))
            .at("type");
            for c in closest(kind, KINDS.iter().copied(), 2) {
                r.options.push(FixOption::ops(
                    format!("Use type '{c}'"),
                    vec![with(op, "type", json!(c))],
                ));
            }
            return Err(r);
        }
        let title = match &op["title"] {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return Err(invalid("\"title\" must be a string").at("title")),
        };
        let dim = |k: &str, default: f64| -> Result<f64> {
            match &op[k] {
                Value::Null => Ok(default),
                v => v
                    .as_f64()
                    .filter(|x| *x > 0.5 && *x <= 200.0)
                    .ok_or_else(|| {
                        invalid(format!("\"{k}\" must be a size in cm between 0.5 and 200"))
                            .at(k.to_string())
                    }),
            }
        };
        let width_cm = dim("width_cm", 15.0)?;
        let height_cm = dim("height_cm", 7.5)?;
        let series_in = op["series"].as_array().filter(|a| !a.is_empty()).ok_or_else(|| {
            invalid("\"series\" must be a non-empty array like [{\"values\": \"Sheet1!B2:B5\", \"categories\": \"Sheet1!A2:A5\"}]")
                .at("series")
        })?;
        if series_in.len() > 64 {
            return Err(invalid("a chart can have at most 64 series here").at("series"));
        }
        if kind == "pie" && series_in.len() > 1 {
            return Err(invalid("a pie chart shows one series").at("series"));
        }
        struct Ser {
            name: Option<(bool, String)>, // (is_ref, text)
            cat: Option<(bool, String)>,  // (numeric, formula)
            val: String,
        }
        let mut series = vec![];
        for (n, s) in series_in.iter().enumerate() {
            let at = format!("series[{n}]");
            let obj = s
                .as_object()
                .ok_or_else(|| invalid("each series must be an object").at(at.clone()))?;
            for k in obj.keys() {
                if !["values", "categories", "name"].contains(&k.as_str()) {
                    return Err(invalid(format!(
                        "a series does not take field '{k}'. Fields: values, categories, name"
                    ))
                    .at(at.clone()));
                }
            }
            let range = |key: &str| -> Result<Option<(usize, Rect)>> {
                let Some(v) = obj.get(key) else {
                    return Ok(None);
                };
                let txt = v.as_str().ok_or_else(|| {
                    invalid(format!("\"{key}\" must be a range string")).at(format!("{at}.{key}"))
                })?;
                let (sn, rect) = parse_ref(txt, &sheet).ok_or_else(|| {
                    invalid(format!("'{txt}' is not a range like \"Sheet1!B2:B5\""))
                        .at(format!("{at}.{key}"))
                })?;
                let Some(i) = self.wb.sheet_index(&sn) else {
                    let mut r = Refusal::new(
                        RefusalKind::TargetNotFound,
                        format!(
                            "'{txt}' names sheet '{sn}', which does not exist. Sheets: {}",
                            self.wb.sheet_names().join(", ")
                        ),
                    )
                    .at(format!("{at}.{key}"));
                    for c in closest(&sn, self.wb.sheet_names(), 2) {
                        let mut o = op.clone();
                        o["series"][n][key] = json!(format!("{}!{}", quote_sheet(&c), rect.a1()));
                        r.options
                            .push(FixOption::ops(format!("Use sheet '{c}'"), vec![o]));
                    }
                    return Err(r);
                };
                if !self.wb.sheets[i].is_worksheet {
                    return Err(
                        invalid(format!("'{sn}' is a chart sheet")).at(format!("{at}.{key}"))
                    );
                }
                if rect.rows() > 1 && rect.cols() > 1 {
                    return Err(invalid(format!(
                        "{} is {}x{}; a series reads one row or one column",
                        qualified(&sn, &rect),
                        rect.rows(),
                        rect.cols()
                    ))
                    .at(format!("{at}.{key}")));
                }
                if rect.cells() > MAX_SERIES_POINTS {
                    return Err(invalid(format!(
                        "{} has more than {MAX_SERIES_POINTS} points",
                        qualified(&sn, &rect)
                    ))
                    .at(format!("{at}.{key}")));
                }
                Ok(Some((i, rect)))
            };
            let (vi, vr) = range("values")?
                .ok_or_else(|| invalid("each series needs \"values\"").at(at.clone()))?;
            let fmla = |i: usize, r: &Rect| {
                format!("{}!{}", quote_sheet(&self.wb.sheets[i].name), abs_range(r))
            };
            let cat = match range("categories")? {
                None => None,
                Some((ci, cr)) => {
                    if cr.cells() != vr.cells() {
                        return Err(invalid(format!(
                            "categories have {} cells but values have {}",
                            cr.cells(),
                            vr.cells()
                        ))
                        .at(format!("{at}.categories")));
                    }
                    let sd = self.wb.data(ci);
                    let mut numeric = true;
                    for r in cr.r1..=cr.r2 {
                        for c in cr.c1..=cr.c2 {
                            match sd.val(r, c) {
                                Val::Num(_) | Val::Empty => {}
                                _ => numeric = false,
                            }
                        }
                    }
                    Some((numeric, fmla(ci, &cr)))
                }
            };
            let name = match obj.get("name") {
                None => None,
                Some(Value::String(s)) if s.contains('!') => {
                    let (sn, nr) = parse_ref(s, &sheet).filter(|(_, r)| r.is_cell()).ok_or_else(|| {
                        invalid(format!("series name '{s}' looks like a reference but is not one cell like \"Sheet1!B1\"")).at(format!("{at}.name"))
                    })?;
                    let i = self.wb.sheet_index(&sn).ok_or_else(|| {
                        Refusal::new(
                            RefusalKind::TargetNotFound,
                            format!("series name refers to missing sheet '{sn}'"),
                        )
                        .at(format!("{at}.name"))
                    })?;
                    Some((true, fmla(i, &nr)))
                }
                Some(Value::String(s)) => Some((false, s.clone())),
                Some(_) => {
                    return Err(
                        invalid("\"name\" must be text or a cell like \"Sheet1!B1\"")
                            .at(format!("{at}.name")),
                    )
                }
            };
            series.push(Ser {
                name,
                cat,
                val: fmla(vi, &vr),
            });
        }
        let legend = match &op["legend"] {
            Value::Null => series.len() > 1 || kind == "pie",
            Value::Bool(b) => *b,
            _ => return Err(invalid("\"legend\" must be true or false").at("legend")),
        };

        // chart XML
        let c = "c:";
        let mut ser_xml = String::new();
        for (i, s) in series.iter().enumerate() {
            ser_xml.push_str(&format!(
                r#"<{c}ser><{c}idx val="{i}"/><{c}order val="{i}"/>"#
            ));
            match &s.name {
                Some((true, f)) => ser_xml.push_str(&format!(
                    "<{c}tx><{c}strRef><{c}f>{}</{c}f></{c}strRef></{c}tx>",
                    esc_text(f)
                )),
                Some((false, t)) => {
                    ser_xml.push_str(&format!("<{c}tx><{c}v>{}</{c}v></{c}tx>", esc_text(t)))
                }
                None => {}
            }
            match kind {
                "column" | "bar" => ser_xml.push_str(&format!(r#"<{c}invertIfNegative val="0"/>"#)),
                "line" => ser_xml.push_str(&format!(
                    r#"<{c}marker><{c}symbol val="none"/></{c}marker>"#
                )),
                _ => {}
            }
            if let Some((numeric, f)) = &s.cat {
                let r = if *numeric { "numRef" } else { "strRef" };
                ser_xml.push_str(&format!(
                    "<{c}cat><{c}{r}><{c}f>{}</{c}f></{c}{r}></{c}cat>",
                    esc_text(f)
                ));
            }
            ser_xml.push_str(&format!(
                "<{c}val><{c}numRef><{c}f>{}</{c}f></{c}numRef></{c}val>",
                esc_text(&s.val)
            ));
            if kind == "line" {
                ser_xml.push_str(&format!(r#"<{c}smooth val="0"/>"#));
            }
            ser_xml.push_str(&format!("</{c}ser>"));
        }
        let (ax1, ax2) = (500000001u32, 500000002u32);
        let axes_ids = format!(r#"<{c}axId val="{ax1}"/><{c}axId val="{ax2}"/>"#);
        let plot = match kind {
            "column" | "bar" => format!(
                r#"<{c}barChart><{c}barDir val="{}"/><{c}grouping val="clustered"/><{c}varyColors val="0"/>{ser_xml}<{c}gapWidth val="150"/>{axes_ids}</{c}barChart>"#,
                if kind == "bar" { "bar" } else { "col" }
            ),
            "line" => format!(
                r#"<{c}lineChart><{c}grouping val="standard"/><{c}varyColors val="0"/>{ser_xml}<{c}marker val="1"/>{axes_ids}</{c}lineChart>"#
            ),
            _ => format!(
                r#"<{c}pieChart><{c}varyColors val="1"/>{ser_xml}<{c}firstSliceAng val="0"/></{c}pieChart>"#
            ),
        };
        let axes = if kind == "pie" {
            String::new()
        } else {
            let (cat_pos, val_pos) = if kind == "bar" {
                ("l", "b")
            } else {
                ("b", "l")
            };
            format!(
                concat!(
                    r#"<{c}catAx><{c}axId val="{a1}"/><{c}scaling><{c}orientation val="minMax"/></{c}scaling><{c}delete val="0"/><{c}axPos val="{cp}"/><{c}numFmt formatCode="General" sourceLinked="1"/><{c}majorTickMark val="out"/><{c}minorTickMark val="none"/><{c}tickLblPos val="nextTo"/><{c}crossAx val="{a2}"/><{c}crosses val="autoZero"/><{c}auto val="1"/><{c}lblAlgn val="ctr"/><{c}lblOffset val="100"/><{c}noMultiLvlLbl val="0"/></{c}catAx>"#,
                    r#"<{c}valAx><{c}axId val="{a2}"/><{c}scaling><{c}orientation val="minMax"/></{c}scaling><{c}delete val="0"/><{c}axPos val="{vp}"/><{c}majorGridlines/><{c}numFmt formatCode="General" sourceLinked="1"/><{c}majorTickMark val="out"/><{c}minorTickMark val="none"/><{c}tickLblPos val="nextTo"/><{c}crossAx val="{a1}"/><{c}crosses val="autoZero"/><{c}crossBetween val="between"/></{c}valAx>"#
                ),
                c = c,
                a1 = ax1,
                a2 = ax2,
                cp = cat_pos,
                vp = val_pos
            )
        };
        let title_xml = match &title {
            Some(t) => format!(
                r#"<{c}title><{c}tx><{c}rich><a:bodyPr/><a:lstStyle/><a:p><a:pPr><a:defRPr/></a:pPr><a:r><a:t>{}</a:t></a:r></a:p></{c}rich></{c}tx><{c}overlay val="0"/></{c}title><{c}autoTitleDeleted val="0"/>"#,
                esc_text(t)
            ),
            None => format!(r#"<{c}autoTitleDeleted val="1"/>"#),
        };
        let legend_xml = if legend {
            format!(r#"<{c}legend><{c}legendPos val="r"/><{c}overlay val="0"/></{c}legend>"#)
        } else {
            String::new()
        };
        let chart_xml = format!(
            r#"{}<c:chartSpace xmlns:c="{NS_C}" xmlns:a="{NS_A}" xmlns:r="{NS_REL}"><c:roundedCorners val="0"/><c:chart>{title_xml}<c:plotArea><c:layout/>{plot}{axes}</c:plotArea>{legend_xml}<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart></c:chartSpace>"#,
            crate::blank::XML_DECL
        );

        // drawing: reuse the sheet's drawing part or create one
        let sheet_part = self.wb.sheets[si].part.clone();
        let existing_drawing = self.wb.sheets[si]
            .rels
            .iter()
            .find(|r| r.short_type() == "drawing" && !r.external)
            .and_then(|r| r.target_part.clone())
            .filter(|p| self.pkg.has_part(p));
        let sheet_xml = self.pkg.part_str(&sheet_part)?;
        let sdoc = Doc::parse(&sheet_xml, &sheet_part)?;
        let sroot = sdoc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "empty worksheet").at(sheet_part.clone())
        })?;
        if existing_drawing.is_none() && sdoc.child(sroot, "drawing").is_some() {
            return Err(Refusal::new(
                RefusalKind::CorruptPart,
                format!("'{sheet}' has a <drawing> element whose relationship is missing"),
            )
            .at(sheet_part));
        }
        let chart_part = unused_part(&self.pkg, "xl/charts/chart", ".xml");
        self.pkg.add_part(&chart_part, chart_xml.into_bytes())?;
        lumeo_core::content_types::set_override(&mut self.pkg, &chart_part, CT_CHART)?;
        let mut parts = vec![];
        let drawing_part = match &existing_drawing {
            Some(d) => d.clone(),
            None => {
                let d = unused_part(&self.pkg, "xl/drawings/drawing", ".xml");
                self.pkg.add_part(
                    &d,
                    format!(
                        r#"{}<xdr:wsDr xmlns:xdr="{NS_XDR}" xmlns:a="{NS_A}"></xdr:wsDr>"#,
                        crate::blank::XML_DECL
                    )
                    .into_bytes(),
                )?;
                lumeo_core::content_types::set_override(&mut self.pkg, &d, CT_DRAWING)?;
                let rid = add_relationship(
                    &mut self.pkg,
                    &sheet_part,
                    REL_DRAWING,
                    &rel_target(&sheet_part, &d),
                )?;
                let sp_root = sdoc.prefix(sroot).to_string();
                let at = ws_insert_at(&sdoc, sroot, "drawing");
                let mut sp = Splicer::new(&sheet_xml);
                sp.insert(
                    at,
                    &format!(r#"<{sp_root}drawing xmlns:r="{NS_REL}" r:id="{rid}"/>"#),
                );
                parts.push((sheet_part.clone(), sp.finish()));
                d
            }
        };
        let chart_rid = add_relationship(
            &mut self.pkg,
            &drawing_part,
            REL_CHART,
            &rel_target(&drawing_part, &chart_part),
        )?;
        let dxml = self.pkg.part_str(&drawing_part)?;
        let ddoc = Doc::parse(&dxml, &drawing_part)?;
        let droot = ddoc.root().ok_or_else(|| {
            Refusal::new(RefusalKind::CorruptPart, "empty drawing part").at(drawing_part.clone())
        })?;
        let next_id = ddoc
            .find_all("cNvPr")
            .into_iter()
            .filter_map(|i| ddoc.attr(i, "id").and_then(|v| v.parse::<u32>().ok()))
            .max()
            .unwrap_or(1)
            + 1;
        let n_charts = ddoc.find_all("graphicFrame").len() + 1;
        let (cx, cy) = (
            (width_cm * 360_000.0).round() as u64,
            (height_cm * 360_000.0).round() as u64,
        );
        let anchor = format!(
            concat!(
                r#"<xdr:oneCellAnchor xmlns:xdr="{xdr}" xmlns:a="{a}"><xdr:from><xdr:col>{col}</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{row}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:ext cx="{cx}" cy="{cy}"/>"#,
                r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="Chart {n}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm>"#,
                r#"<a:graphic><a:graphicData uri="{c}"><c:chart xmlns:c="{c}" xmlns:r="{r}" r:id="{rid}"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:oneCellAnchor>"#
            ),
            xdr = NS_XDR,
            a = NS_A,
            c = NS_C,
            r = NS_REL,
            col = ac - 1,
            row = ar - 1,
            cx = cx,
            cy = cy,
            id = next_id,
            n = n_charts,
            rid = chart_rid
        );
        let mut dsp = Splicer::new(&dxml);
        if ddoc.evs[droot].kind == K::Empty {
            let open = open_of_empty(ddoc.raw(droot));
            dsp.replace(
                ddoc.evs[droot].start,
                ddoc.evs[droot].end,
                &format!("{open}{anchor}</{}>", ddoc.name(droot)),
            );
        } else {
            dsp.insert(ddoc.evs[ddoc.evs[droot].close].start, &anchor);
        }
        parts.push((drawing_part.clone(), dsp.finish()));
        self.commit_parts(parts)?;
        receipt.items.push(ItemChange {
            location: format!("chart:{chart_part}"),
            what: "chart".into(),
            before: None,
            after: Some(json!({
                "type": kind,
                "title": title,
                "anchor": qcell(&sheet, ar, ac),
                "series": series.iter().map(|s| json!({"values": s.val, "categories": s.cat.as_ref().map(|c| c.1.clone())})).collect::<Vec<_>>(),
            })),
            cause: Cause::Requested,
            op: Some(idx),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_targets() {
        assert_eq!(
            rel_target("xl/workbook.xml", "xl/worksheets/sheet2.xml"),
            "worksheets/sheet2.xml"
        );
        assert_eq!(
            rel_target("xl/worksheets/sheet1.xml", "xl/drawings/drawing1.xml"),
            "../drawings/drawing1.xml"
        );
        assert_eq!(
            rel_target("xl/drawings/drawing1.xml", "xl/charts/chart1.xml"),
            "../charts/chart1.xml"
        );
    }

    #[test]
    fn column_specs() {
        assert_eq!(parse_cols(&json!("B")), Some((2, 2)));
        assert_eq!(parse_cols(&json!("D:B")), Some((2, 4)));
        assert_eq!(parse_cols(&json!(3)), Some((3, 3)));
        assert_eq!(parse_cols(&json!("0")), None);
    }
}
