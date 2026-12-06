//! Ops that edit what existing workbook objects cover: defined names
//! (`set_defined_name`, `delete_defined_name`) and the ranges of existing
//! data validations / conditional formats (`set_validation_range`,
//! `set_conditional_format_range`). Only the bytes that change are rewritten.

use crate::addr::{closest, fmt_sqref, parse_sqref, qcell, quote_sheet, Rect};
use crate::formula::{rewrite, syntax_problem, tokenize, translate, Area, Coord, TokKind};
use crate::ops::{invalid, with};
use crate::refmap::{same_sheet, split_qualified};
use crate::xml::{esc_attr, esc_text, open_of_empty, set_attr, Doc, Splicer, K};
use crate::XlsxEngine;
use lumeo_core::{Cause, FixOption, ItemChange, Receipt, Refusal, RefusalKind, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// workbook.xml children that come after `<definedNames>`.
const AFTER_NAMES: &[&str] = &[
    "calcPr",
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "webPublishObjects",
    "extLst",
];

/// Why `name` cannot be a defined name, if it cannot.
fn bad_name(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("a defined name cannot be empty".into());
    }
    if name.chars().count() > 255 {
        return Some("a defined name is limited to 255 characters".into());
    }
    if name.to_ascii_lowercase().starts_with("_xlnm.") {
        return Some(
            "names starting with _xlnm. are Excel's built-in names (print area, print titles); they cannot be created or changed with this op"
                .into(),
        );
    }
    let first = name.chars().next().unwrap();
    if !(first.is_alphabetic() || first == '_' || first == '\\') {
        return Some("a defined name must start with a letter, '_' or '\\'".into());
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\'))
    {
        return Some(
            "a defined name may only contain letters, digits, '_', '.' and '\\' (no spaces)".into(),
        );
    }
    if crate::addr::looks_like_cell_or_r1c1(name)
        || name.eq_ignore_ascii_case("TRUE")
        || name.eq_ignore_ascii_case("FALSE")
    {
        return Some(format!(
            "'{name}' looks like a cell reference, so Excel cannot use it as a name"
        ));
    }
    None
}

fn sanitize_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '.' | '\\') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !s
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '\\')
    {
        s.insert(0, '_');
    }
    if bad_name(&s).is_some() {
        s.push('_');
    }
    s.chars().take(255).collect()
}

/// The same formula with every reference made absolute ($A$1).
fn absolute(f: &str) -> String {
    let toks = tokenize(f);
    let abs = |c: &Coord| Coord {
        idx: c.idx,
        abs: true,
    };
    rewrite(f, &toks, |t| match &t.kind {
        TokKind::Ref {
            sheet,
            area: Some(area),
        } => {
            let na = match area {
                Area::Cell { row, col } => Area::Cell {
                    row: abs(row),
                    col: abs(col),
                },
                Area::Range { r1, c1, r2, c2 } => Area::Range {
                    r1: abs(r1),
                    c1: abs(c1),
                    r2: abs(r2),
                    c2: abs(c2),
                },
                Area::Rows { r1, r2 } => Area::Rows {
                    r1: abs(r1),
                    r2: abs(r2),
                },
                Area::Cols { c1, c2 } => Area::Cols {
                    c1: abs(c1),
                    c2: abs(c2),
                },
            };
            let prefix = sheet
                .as_ref()
                .map(|s| format!("{}!", s.raw))
                .unwrap_or_default();
            Some(format!("{prefix}{}", na.text()))
        }
        _ => None,
    })
}

/// Split "A1:B2, 'My Sheet'!C3 D4" into areas (separators outside quotes).
fn split_areas(raw: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    for ch in raw.chars() {
        if ch == '\'' {
            quoted = !quoted;
            cur.push(ch);
        } else if !quoted && (ch == ',' || ch.is_whitespace()) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Normalize a user sqref: commas or spaces between areas, optional sheet
/// prefix (must match `sheet`), `$` allowed. None when any part is not a range.
fn parse_user_sqref(raw: &str, sheet: &str) -> Option<Vec<Rect>> {
    let mut out = vec![];
    for part in split_areas(raw) {
        let a1 = match split_qualified(&part) {
            Some((s, a1)) => {
                if !same_sheet(&s, sheet) {
                    return None;
                }
                a1
            }
            None => part,
        };
        out.push(Rect::parse(&a1)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn same_areas(a: &[Rect], b: &[Rect]) -> bool {
    let x: BTreeSet<Rect> = a.iter().copied().collect();
    let y: BTreeSet<Rect> = b.iter().copied().collect();
    x == y
}

/// Sheet named by an optional `"sheet"` field or by a sheet prefix on `from`.
fn sheet_hint(op: &Value) -> Option<String> {
    if let Some(s) = op["sheet"].as_str() {
        return Some(s.to_string());
    }
    let from = op["from"].as_str()?;
    split_qualified(split_areas(from).first()?).map(|(s, _)| s)
}

#[derive(Clone, Copy, PartialEq)]
enum RangeKind {
    Validation,
    CondFmt,
}

impl RangeKind {
    fn op(self) -> &'static str {
        match self {
            RangeKind::Validation => "set_validation_range",
            RangeKind::CondFmt => "set_conditional_format_range",
        }
    }
    fn element(self) -> &'static str {
        match self {
            RangeKind::Validation => "dataValidation",
            RangeKind::CondFmt => "conditionalFormatting",
        }
    }
    fn label(self) -> &'static str {
        match self {
            RangeKind::Validation => "data validation",
            RangeKind::CondFmt => "conditional format",
        }
    }
    fn what(self) -> &'static str {
        match self {
            RangeKind::Validation => "validation_ref",
            RangeKind::CondFmt => "cf_ref",
        }
    }
    fn read_target(self) -> &'static str {
        match self {
            RangeKind::Validation => "validations",
            RangeKind::CondFmt => "conditional_formats",
        }
    }
}

impl XlsxEngine {
    fn scope_param(&self, op: &Value) -> Result<Option<usize>> {
        match &op["scope"] {
            Value::Null => Ok(None),
            Value::String(s) => {
                let s = s.trim().trim_matches('\'').replace("''", "'");
                self.wb.sheet_index(&s).map(Some).ok_or_else(|| {
                    let mut r = Refusal::new(
                        RefusalKind::TargetNotFound,
                        format!(
                            "\"scope\" names sheet '{s}', which does not exist. Sheets: {}; leave \"scope\" out for a workbook-wide name",
                            self.wb.sheet_names().join(", ")
                        ),
                    )
                    .at("scope");
                    for c in closest(&s, self.wb.sheet_names(), 3) {
                        r.options.push(FixOption::ops(
                            format!("Scope the name to sheet '{c}'"),
                            vec![with(op, "scope", json!(c))],
                        ));
                    }
                    let mut wide = op.clone();
                    wide.as_object_mut().unwrap().remove("scope");
                    r.options
                        .push(FixOption::ops("Make it a workbook-wide name", vec![wide]));
                    r
                })
            }
            _ => Err(invalid(
                "\"scope\" must be a sheet name (or left out for a workbook-wide name)",
            )
            .at("scope")),
        }
    }

    /// Validate `refers_to`; returns it without the leading '='.
    fn check_refers_to(&self, op: &Value, scope: Option<usize>) -> Result<String> {
        let raw = op["refers_to"].as_str().ok_or_else(|| {
            invalid(
                "\"refers_to\" must be a string such as \"'Revenue Plan'!$A$5:$D$7\" or \"=0.21\"",
            )
            .at("refers_to")
        })?;
        let f = raw.trim();
        let f = f.strip_prefix('=').unwrap_or(f).trim().to_string();
        let name = op["name"].as_str().unwrap_or_default();
        let loc = format!("name:{name}");
        if f.is_empty() {
            return Err(invalid("\"refers_to\" is empty").at(loc));
        }
        if let Some(p) = syntax_problem(&f) {
            return Err(invalid(format!("\"refers_to\" '{raw}' cannot be read: {p}")).at(loc));
        }
        let toks = tokenize(&f);
        let mut unqualified = false;
        let mut relative = false;
        for t in &toks {
            match &t.kind {
                TokKind::Ref { sheet, area } => {
                    if let Some(sr) = sheet {
                        if sr.book.is_none() {
                            for s in std::iter::once(&sr.first).chain(sr.last.iter()) {
                                if self.wb.sheet_index(s).is_none() {
                                    let mut rf = Refusal::new(
                                        RefusalKind::TargetNotFound,
                                        format!(
                                            "\"refers_to\" uses sheet '{s}', which does not exist. Sheets: {}",
                                            self.wb.sheet_names().join(", ")
                                        ),
                                    )
                                    .at(loc.clone());
                                    for cnd in closest(s, self.wb.sheet_names(), 3) {
                                        let txt = &f[t.start..t.end];
                                        let nf = format!(
                                            "{}{}{}{}",
                                            &f[..t.start],
                                            quote_sheet(&cnd),
                                            &txt[sr.raw.len()..],
                                            &f[t.end..]
                                        );
                                        rf.options.push(FixOption::ops(
                                            format!("Use sheet '{cnd}'"),
                                            vec![with(op, "refers_to", json!(nf))],
                                        ));
                                    }
                                    return Err(rf);
                                }
                            }
                        }
                    } else {
                        unqualified = true;
                    }
                    match area {
                        None => {
                            return Err(invalid(format!(
                                "\"refers_to\" '{raw}' contains #REF!; give a real range"
                            ))
                            .at(loc))
                        }
                        Some(Area::Cell { row, col }) => relative |= !row.abs || !col.abs,
                        Some(Area::Range { r1, c1, r2, c2 }) => {
                            relative |= !r1.abs || !c1.abs || !r2.abs || !c2.abs
                        }
                        Some(Area::Rows { r1, r2 }) => relative |= !r1.abs || !r2.abs,
                        Some(Area::Cols { c1, c2 }) => relative |= !c1.abs || !c2.abs,
                    }
                }
                TokKind::Func(n) => {
                    if !crate::formula::known_function(n) && self.wb.name(n, scope).is_none() {
                        return Err(invalid(format!(
                            "\"refers_to\" calls '{n}', which is not an Excel function"
                        ))
                        .at(loc));
                    }
                }
                TokKind::Name {
                    sheet: None,
                    name: n,
                } => {
                    if n.eq_ignore_ascii_case(name) {
                        return Err(invalid(format!(
                            "\"refers_to\" uses the name '{n}' itself, which Excel cannot evaluate"
                        ))
                        .at(loc));
                    }
                    if self.wb.name(n, scope).is_none() && self.wb.table(n).is_none() {
                        return Err(invalid(format!(
                            "\"refers_to\" uses '{n}', which is not a defined name, table or cell reference"
                        ))
                        .at(loc));
                    }
                }
                _ => {}
            }
        }
        if unqualified {
            let mut rf = invalid(format!(
                "\"refers_to\" '{raw}' has a reference without a sheet name; a defined name must say which sheet it points at"
            ))
            .at(loc);
            let cands: Vec<usize> = match scope {
                Some(s) => vec![s],
                None => (0..self.wb.sheets.len()).take(3).collect(),
            };
            for si in cands {
                let sn = quote_sheet(&self.wb.sheets[si].name);
                let nf = rewrite(&f, &toks, |t| match &t.kind {
                    TokKind::Ref { sheet: None, .. } => {
                        Some(format!("{sn}!{}", &f[t.start..t.end]))
                    }
                    _ => None,
                });
                rf.options.push(FixOption::ops(
                    format!("Point it at sheet '{}'", self.wb.sheets[si].name),
                    vec![with(op, "refers_to", json!(absolute(&nf)))],
                ));
            }
            return Err(rf);
        }
        if relative {
            let fixed = absolute(&f);
            return Err(invalid(format!(
                "\"refers_to\" '{raw}' uses relative references; in a defined name Excel shifts those with the cell that uses the name. Use absolute references such as {fixed}"
            ))
            .at(loc)
            .with_option(FixOption::ops(
                format!("Use {fixed}"),
                vec![with(op, "refers_to", json!(fixed))],
            )));
        }
        Ok(f)
    }

    /// Formula cells that use defined name `name` (as resolved from their sheet).
    fn cells_using_name(&self, name: &str, scope: Option<usize>) -> Vec<(usize, u32, u32)> {
        let mut out = vec![];
        for (si, s) in self.wb.sheets.iter().enumerate() {
            if scope.is_some_and(|k| k != si) {
                continue;
            }
            for (&(r, c), cell) in &s.data.cells {
                let Some(f) = &cell.formula else { continue };
                if !f.to_ascii_lowercase().contains(&name.to_ascii_lowercase()) {
                    continue;
                }
                let hit = tokenize(f).iter().any(|t| match &t.kind {
                    TokKind::Name { sheet, name: n } => {
                        n.eq_ignore_ascii_case(name)
                            && match (sheet, scope) {
                                (None, _) => true,
                                (Some(sr), Some(k)) => {
                                    same_sheet(&sr.first, &self.wb.sheets[k].name)
                                }
                                (Some(_), None) => false,
                            }
                    }
                    TokKind::Func(n) => n.eq_ignore_ascii_case(name),
                    _ => false,
                });
                if hit {
                    out.push((si, r, c));
                }
            }
        }
        out
    }

    /// `<definedName>` element index in workbook.xml for (name, scope).
    fn find_name_elem(doc: &Doc, name: &str, scope: Option<usize>) -> Option<usize> {
        doc.find_all("definedName").into_iter().find(|&i| {
            doc.attr(i, "name")
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
                && doc
                    .attr(i, "localSheetId")
                    .and_then(|v| v.parse::<usize>().ok())
                    == scope
        })
    }

    pub(crate) fn op_set_defined_name(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let name = op["name"]
            .as_str()
            .ok_or_else(|| {
                invalid("\"name\" must be the defined name, e.g. \"RevenuePlanRows\"").at("name")
            })?
            .trim()
            .to_string();
        if let Some(why) = bad_name(&name) {
            let mut r = invalid(why).at(format!("name:{name}"));
            if !name.to_ascii_lowercase().starts_with("_xlnm.") && !name.is_empty() {
                let s = sanitize_name(&name);
                r.options.push(FixOption::ops(
                    format!("Use the name '{s}'"),
                    vec![with(op, "name", json!(s))],
                ));
            }
            return Err(r);
        }
        if self.wb.workbook_protected {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                "the workbook structure is protected, so its names cannot be changed; ask the user to unprotect it",
            )
            .at(format!("name:{name}")));
        }
        let scope = self.scope_param(op)?;
        let text = self.check_refers_to(op, scope)?;
        let part = self.wb.part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let mut sp = Splicer::new(&xml);
        let loc = match scope {
            Some(k) => format!("name:{name} (scope {})", self.wb.sheets[k].name),
            None => format!("name:{name}"),
        };
        let before = match Self::find_name_elem(&doc, &name, scope) {
            Some(i) => {
                let old = doc.text(i);
                if old == text {
                    receipt
                        .warnings
                        .push(format!("{loc} already refers to {text}; nothing changed"));
                    return Ok(());
                }
                if doc.evs[i].kind == K::Empty {
                    let open = open_of_empty(doc.raw(i));
                    sp.replace(
                        doc.evs[i].start,
                        doc.evs[i].end,
                        &format!("{open}{}</{}>", esc_text(&text), doc.name(i)),
                    );
                } else {
                    let (a, b) = doc.inner_range(i);
                    sp.replace(a, b, &esc_text(&text));
                }
                Some(old)
            }
            None => {
                let root = doc.root().ok_or_else(|| {
                    Refusal::new(
                        RefusalKind::CorruptPart,
                        "workbook part has no root element",
                    )
                    .at(part.clone())
                })?;
                let p = doc.prefix(root).to_string();
                let mut el = format!("<{p}definedName name=\"{}\"", esc_attr(&name));
                if let Some(k) = scope {
                    el.push_str(&format!(" localSheetId=\"{k}\""));
                }
                el.push_str(&format!(">{}</{p}definedName>", esc_text(&text)));
                match doc.child(root, "definedNames") {
                    Some(d) if doc.evs[d].kind == K::Start => {
                        sp.insert(doc.evs[doc.evs[d].close].start, &el);
                    }
                    Some(d) => {
                        let open = open_of_empty(doc.raw(d));
                        sp.replace(
                            doc.evs[d].start,
                            doc.evs[d].end,
                            &format!("{open}{el}</{}>", doc.name(d)),
                        );
                    }
                    None => {
                        let at = doc
                            .children(root)
                            .into_iter()
                            .find(|&c| AFTER_NAMES.contains(&doc.local(c)))
                            .map(|c| doc.evs[c].start)
                            .unwrap_or_else(|| doc.evs[doc.evs[root].close].start);
                        sp.insert(at, &format!("<{p}definedNames>{el}</{p}definedNames>"));
                    }
                }
                None
            }
        };
        let users = self.cells_using_name(&name, scope);
        self.commit_parts(vec![(part, sp.finish())])?;
        receipt.items.push(ItemChange {
            location: loc,
            what: "defined_name".into(),
            before: before.clone().map(Value::from),
            after: Some(Value::from(text)),
            cause: Cause::Requested,
            op: Some(idx),
        });
        if before.is_none() && scope.is_none() {
            if let Some(local) = self
                .wb
                .names
                .iter()
                .find(|n| n.local_sheet.is_some() && n.name.eq_ignore_ascii_case(&name))
            {
                let s = &self.wb.sheets[local.local_sheet.unwrap()].name;
                receipt.warnings.push(format!(
                    "created a workbook-wide name {name}; a sheet-scoped name with the same spelling already exists on '{s}' and still wins on that sheet (pass \"scope\": \"{s}\" to edit that one)"
                ));
            }
        }
        let seeds: Vec<(usize, Rect)> = users
            .iter()
            .map(|&(s, r, c)| (s, Rect::cell(r, c)))
            .collect();
        self.invalidate(&seeds, &users, receipt, idx)
    }

    pub(crate) fn op_delete_defined_name(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        let name = op["name"]
            .as_str()
            .ok_or_else(|| invalid("\"name\" must be the defined name to delete").at("name"))?
            .trim()
            .to_string();
        if self.wb.workbook_protected {
            return Err(Refusal::new(
                RefusalKind::ProtectedContent,
                "the workbook structure is protected, so its names cannot be changed; ask the user to unprotect it",
            )
            .at(format!("name:{name}")));
        }
        let scope = self.scope_param(op)?;
        let allow = match &op["allow_ref_errors"] {
            Value::Null => false,
            Value::Bool(b) => *b,
            _ => return Err(invalid("\"allow_ref_errors\" must be true or false")),
        };
        let part = self.wb.part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let Some(i) = Self::find_name_elem(&doc, &name, scope) else {
            let pool: Vec<&str> = self.wb.names.iter().map(|n| n.name.as_str()).collect();
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                format!(
                    "there is no defined name '{name}'{}. Names: {}",
                    scope
                        .map(|k| format!(" scoped to '{}'", self.wb.sheets[k].name))
                        .unwrap_or_default(),
                    if pool.is_empty() {
                        "(none)".to_string()
                    } else {
                        pool.join(", ")
                    }
                ),
            )
            .at(format!("name:{name}"));
            for n in self
                .wb
                .names
                .iter()
                .filter(|n| n.name.eq_ignore_ascii_case(&name))
            {
                let mut o = op.clone();
                match n.local_sheet {
                    Some(k) => o["scope"] = json!(self.wb.sheets[k].name),
                    None => {
                        o.as_object_mut().unwrap().remove("scope");
                    }
                }
                r.options.push(FixOption::ops(
                    format!(
                        "Delete the {} name",
                        n.local_sheet
                            .map(|k| format!("'{}'-scoped", self.wb.sheets[k].name))
                            .unwrap_or_else(|| "workbook-wide".into())
                    ),
                    vec![o],
                ));
            }
            for c in closest(&name, pool, 3) {
                if !c.eq_ignore_ascii_case(&name) {
                    r.options.push(FixOption::ops(
                        format!("Delete '{c}'"),
                        vec![with(op, "name", json!(c))],
                    ));
                }
            }
            return Err(r);
        };
        let users = self.cells_using_name(&name, scope);
        if !users.is_empty() && !allow {
            let shown: Vec<String> = users
                .iter()
                .take(20)
                .map(|&(s, r, c)| qcell(&self.wb.sheets[s].name, r, c))
                .collect();
            return Err(Refusal::new(
                RefusalKind::WouldBreakReferences,
                format!(
                    "{} formula(s) use the name {name} and would show #NAME?: {}{}",
                    users.len(),
                    shown.join(", "),
                    if users.len() > 20 { ", ..." } else { "" }
                ),
            )
            .at(format!("name:{name}"))
            .with_option(FixOption::ops(
                "Delete anyway; those formulas show #NAME?",
                vec![with(op, "allow_ref_errors", json!(true))],
            )));
        }
        let old = doc.text(i);
        let real_name = doc.attr(i, "name").unwrap_or(name.clone());
        let mut sp = Splicer::new(&xml);
        let parent = doc.find_all("definedNames").into_iter().find(|&d| {
            doc.evs[d].start < doc.evs[i].start && doc.evs[doc.evs[d].close].end > doc.evs[i].start
        });
        match parent {
            Some(d) if doc.children(d).len() == 1 => {
                let (a, b) = doc.span(d);
                sp.replace(a, b, "");
            }
            _ => {
                let (a, b) = doc.span(i);
                sp.replace(a, b, "");
            }
        }
        self.commit_parts(vec![(part, sp.finish())])?;
        receipt.items.push(ItemChange {
            location: format!("name:{real_name}"),
            what: "defined_name".into(),
            before: Some(Value::from(old)),
            after: None,
            cause: Cause::Requested,
            op: Some(idx),
        });
        if !users.is_empty() {
            receipt.warnings.push(format!(
                "{} formula(s) used {real_name} and now show #NAME? (allow_ref_errors was set)",
                users.len()
            ));
        }
        let seeds: Vec<(usize, Rect)> = users
            .iter()
            .map(|&(s, r, c)| (s, Rect::cell(r, c)))
            .collect();
        self.invalidate(&seeds, &users, receipt, idx)
    }

    pub(crate) fn op_set_validation_range(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        self.set_object_range(op, idx, receipt, RangeKind::Validation)
    }

    pub(crate) fn op_set_conditional_format_range(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
    ) -> Result<()> {
        self.set_object_range(op, idx, receipt, RangeKind::CondFmt)
    }

    fn set_object_range(
        &mut self,
        op: &Value,
        idx: usize,
        receipt: &mut Receipt,
        kind: RangeKind,
    ) -> Result<()> {
        let from_raw = op["from"].as_str().ok_or_else(|| {
            invalid(format!(
                "\"from\" must be the {}'s current range, e.g. \"B5:B6\"",
                kind.label()
            ))
            .at("from")
        })?;
        let to_raw = op["to"].as_str().ok_or_else(|| {
            invalid("\"to\" must be the new range, e.g. \"B5:B7\" (several areas: \"B5:B7 D5:D7\")")
                .at("to")
        })?;
        let si = match sheet_hint(op) {
            Some(s) => {
                let mut o = op.clone();
                o["sheet"] = json!(s);
                self.sheet_param(&o)?
            }
            None => {
                let mut r = invalid(format!(
                    "{} needs \"sheet\" (or a sheet-qualified \"from\")",
                    kind.op()
                ))
                .at("sheet");
                for (k, s) in self.wb.sheets.iter().enumerate() {
                    let has = match kind {
                        RangeKind::Validation => !s.data.validations.is_empty(),
                        RangeKind::CondFmt => !s.data.cond_fmts.is_empty(),
                    };
                    if has {
                        r.options.push(FixOption::ops(
                            format!("Use sheet '{}'", s.name),
                            vec![with(op, "sheet", json!(self.wb.sheets[k].name))],
                        ));
                    }
                }
                return Err(r);
            }
        };
        self.worksheet_only(si)?;
        let sheet = self.wb.sheets[si].name.clone();
        let from = parse_user_sqref(from_raw, &sheet).ok_or_else(|| {
            invalid(format!(
                "\"from\" '{from_raw}' is not a range on '{sheet}' (expected e.g. B5:B6)"
            ))
            .at("from")
        })?;
        let to = parse_user_sqref(to_raw, &sheet).ok_or_else(|| {
            invalid(format!(
                "\"to\" '{to_raw}' is not a range on '{sheet}' (expected e.g. B5:B7; a {} cannot move to another sheet)",
                kind.label()
            ))
            .at("to")
        })?;
        let sd = self.wb.data(si);
        let existing: Vec<Vec<Rect>> = match kind {
            RangeKind::Validation => sd.validations.iter().map(|v| v.sqref.clone()).collect(),
            RangeKind::CondFmt => sd.cond_fmts.iter().map(|v| v.sqref.clone()).collect(),
        };
        if !existing.iter().any(|e| same_areas(e, &from)) {
            let mut uniq: Vec<String> = vec![];
            for e in &existing {
                let s = fmt_sqref(e);
                if !uniq.contains(&s) {
                    uniq.push(s);
                }
            }
            // rules that overlap `from` first
            uniq.sort_by_key(|s| {
                !parse_sqref(s)
                    .iter()
                    .any(|r| from.iter().any(|f| f.intersects(r)))
            });
            let mut r = Refusal::new(
                RefusalKind::TargetNotFound,
                if uniq.is_empty() {
                    format!("'{sheet}' has no {}s", kind.label())
                } else {
                    format!(
                        "no {} on '{sheet}' applies to exactly {}; \"from\" must be a rule's whole current range. Ranges on this sheet: {}",
                        kind.label(),
                        fmt_sqref(&from),
                        uniq.join(", ")
                    )
                },
            )
            .at(format!("{}!{}", quote_sheet(&sheet), fmt_sqref(&from)));
            for s in uniq.iter().take(10) {
                let mut o = with(op, "from", json!(s));
                o["sheet"] = json!(sheet);
                r.options.push(FixOption::ops(
                    format!("Change the {} on {s}", kind.label()),
                    vec![o],
                ));
            }
            r.options.push(FixOption::call(
                format!("List the {}s", kind.label()),
                json!({"tool": "read", "target": format!("{}:{sheet}", kind.read_target())}),
            ));
            return Err(r);
        }
        if same_areas(&from, &to) {
            receipt.warnings.push(format!(
                "the {} on {}!{} already covers that range; nothing changed",
                kind.label(),
                quote_sheet(&sheet),
                fmt_sqref(&from)
            ));
            return Ok(());
        }
        if kind == RangeKind::Validation {
            let clash = sd.validations.iter().find(|v| {
                !same_areas(&v.sqref, &from)
                    && v.sqref.iter().any(|q| to.iter().any(|t| t.intersects(q)))
            });
            if let Some(v) = clash {
                return Err(Refusal::new(
                    RefusalKind::UnsupportedStructure,
                    format!(
                        "{} would overlap the other data validation on {}; Excel allows one rule per cell",
                        fmt_sqref(&to),
                        fmt_sqref(&v.sqref)
                    ),
                )
                .at(format!("{}!{}", quote_sheet(&sheet), fmt_sqref(&to))));
            }
        }
        let new_sqref = fmt_sqref(&to);
        // relative formulas are anchored on the first area's top-left cell
        let (dr, dc) = (
            to[0].r1 as i64 - from[0].r1 as i64,
            to[0].c1 as i64 - from[0].c1 as i64,
        );
        let part = self.wb.sheets[si].part.clone();
        let xml = self.pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let mut edits: Vec<(usize, usize, String)> = vec![];
        let mut items = vec![];
        let disp = quote_sheet(&sheet);
        for i in doc.find_all(kind.element()) {
            if doc.evs[i].kind != K::Start {
                continue;
            }
            // main: sqref attribute; x14 (extLst): <xm:sqref> child
            let (old, x14_child) = match doc.attr(i, "sqref") {
                Some(s) => (s, None),
                None => match doc.child(i, "sqref") {
                    Some(c) => (doc.text(c), Some(c)),
                    None => continue,
                },
            };
            if !same_areas(&parse_sqref(&old), &from) {
                continue;
            }
            if x14_child.is_none() {
                edits.push((
                    doc.evs[i].start,
                    doc.evs[i].end,
                    set_attr(doc.raw(i), "sqref", &new_sqref),
                ));
            }
            // formulas inside the rule
            if (dr, dc) != (0, 0) {
                for j in i + 1..doc.evs[i].close {
                    if doc.evs[j].kind != K::Start {
                        continue;
                    }
                    let l = doc.local(j);
                    let is_formula = match kind {
                        RangeKind::Validation => {
                            matches!(l, "formula1" | "formula2") && doc.child(j, "f").is_none()
                                || l == "f"
                        }
                        RangeKind::CondFmt => l == "formula" || l == "f",
                    };
                    if !is_formula {
                        continue;
                    }
                    let text = doc.text(j);
                    let nt = translate(&text, dr, dc);
                    if nt != text {
                        let (a, b) = doc.inner_range(j);
                        edits.push((a, b, esc_text(&nt)));
                        items.push(ItemChange {
                            location: format!("{disp}!{new_sqref} ({})", kind.label()),
                            what: kind.what().into(),
                            before: Some(json!(text)),
                            after: Some(json!(nt)),
                            cause: Cause::Repaired,
                            op: Some(idx),
                        });
                    }
                }
            }
            if let Some(c) = x14_child {
                let (a, b) = doc.inner_range(c);
                edits.push((a, b, esc_text(&new_sqref)));
            }
            items.insert(
                0,
                ItemChange {
                    location: format!("{disp}!{new_sqref}"),
                    what: kind.what().into(),
                    before: Some(json!(old)),
                    after: Some(json!(new_sqref)),
                    cause: Cause::Requested,
                    op: Some(idx),
                },
            );
        }
        if edits.is_empty() {
            return Err(Refusal::new(
                RefusalKind::Internal,
                format!(
                    "found the {} on {} in the model but not in {part}",
                    kind.label(),
                    fmt_sqref(&from)
                ),
            ));
        }
        edits.sort_by_key(|e| e.0);
        let mut sp = Splicer::new(&xml);
        for (a, b, t) in &edits {
            sp.replace(*a, *b, t);
        }
        self.commit_parts(vec![(part, sp.finish())])?;
        receipt.items.extend(items);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_refs() {
        assert!(bad_name("RevenuePlanRows").is_none());
        assert!(bad_name("Tax.Rate_2").is_none());
        assert!(bad_name("A1").is_some());
        assert!(bad_name("R1C1").is_some());
        assert!(bad_name("my name").is_some());
        assert!(bad_name("1abc").is_some());
        assert!(bad_name("_xlnm.Print_Area").is_some());
        assert_eq!(sanitize_name("my name"), "my_name");
        assert_eq!(absolute("'Q 3'!A5:D7"), "'Q 3'!$A$5:$D$7");
        assert_eq!(absolute("S!B2+1"), "S!$B$2+1");
        assert_eq!(
            parse_user_sqref("'Revenue Plan'!$B$5:$B$7, D5", "Revenue Plan"),
            Some(vec![Rect::new(5, 2, 7, 2), Rect::cell(5, 4)])
        );
        assert_eq!(parse_user_sqref("Other!B5", "Revenue Plan"), None);
        assert_eq!(parse_user_sqref("xyz", "S"), None);
    }
}
