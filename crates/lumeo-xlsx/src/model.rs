//! Parsed, read-only view of a workbook. Small and shared via `Arc`; rebuilt
//! from the package after every edit (only the parts that changed are reparsed).

use crate::addr::{parse_cell, parse_sqref, Rect};
use crate::formula::translate;
use crate::xml::{Doc, K};
use lumeo_core::rels::{relationships, Relationship};
use lumeo_core::{Package, Refusal, RefusalKind, Result};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Empty,
    Num(f64),
    Str(String),
    Bool(bool),
    Err(String),
}

impl Val {
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Val::Empty => serde_json::Value::Null,
            Val::Num(n) => num_json(*n),
            Val::Str(s) => serde_json::Value::String(s.clone()),
            Val::Bool(b) => serde_json::Value::Bool(*b),
            Val::Err(e) => serde_json::json!({ "error": e }),
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Val::Empty => "empty",
            Val::Num(_) => "number",
            Val::Str(_) => "string",
            Val::Bool(_) => "bool",
            Val::Err(_) => "error",
        }
    }
    pub fn display(&self) -> String {
        match self {
            Val::Empty => String::new(),
            Val::Num(n) => fmt_num(*n),
            Val::Str(s) => s.clone(),
            Val::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            Val::Err(e) => e.clone(),
        }
    }
    pub fn as_num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            _ => None,
        }
    }
}

pub fn num_json(n: f64) -> serde_json::Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        serde_json::Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)
    }
}

pub fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FType {
    Normal,
    Shared {
        si: String,
        master: bool,
        rect: Option<Rect>,
    },
    Array(Rect),
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub value: Val,
    /// Formula text (shared children are expanded).
    pub formula: Option<String>,
    pub ftype: FType,
    pub style: u32,
    /// A cached `<v>` is present.
    pub cached: bool,
}

#[derive(Debug, Clone)]
pub struct Validation {
    pub sqref: Vec<Rect>,
    pub kind: String,
    pub operator: Option<String>,
    pub formula1: Option<String>,
    pub formula2: Option<String>,
    pub x14: bool,
}

#[derive(Debug, Clone)]
pub struct CondFmt {
    pub sqref: Vec<Rect>,
    pub rule_types: Vec<String>,
    pub formulas: Vec<String>,
    pub x14: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SheetData {
    pub cells: BTreeMap<(u32, u32), Cell>,
    pub merged: Vec<Rect>,
    pub validations: Vec<Validation>,
    pub cond_fmts: Vec<CondFmt>,
    pub hyperlinks: Vec<(String, Option<String>)>,
    /// sheetProtection attributes when `sheet="1"`.
    pub protection: Option<HashMap<String, String>>,
    pub dimension: Option<String>,
    pub autofilter: Option<String>,
    /// (anchor row, anchor col, range) of multi-cell array formulas.
    pub arrays: Vec<(u32, u32, Rect)>,
}

impl SheetData {
    pub fn used(&self) -> Option<Rect> {
        let mut r: Option<Rect> = None;
        for (&(row, col), c) in &self.cells {
            if c.value == Val::Empty && c.formula.is_none() {
                continue;
            }
            let x = Rect::cell(row, col);
            r = Some(match r {
                Some(a) => a.union(&x),
                None => x,
            });
        }
        r
    }
    pub fn get(&self, r: u32, c: u32) -> Option<&Cell> {
        self.cells.get(&(r, c))
    }
    pub fn val(&self, r: u32, c: u32) -> &Val {
        static EMPTY: Val = Val::Empty;
        self.cells.get(&(r, c)).map(|c| &c.value).unwrap_or(&EMPTY)
    }
    pub fn is_blank(&self, r: u32, c: u32) -> bool {
        match self.cells.get(&(r, c)) {
            None => true,
            Some(c) => c.formula.is_none() && c.value == Val::Empty,
        }
    }
    /// The protected-sheet action attribute (e.g. "insertRows") is prohibited.
    pub fn prohibits(&self, action: &str) -> bool {
        match &self.protection {
            None => false,
            Some(p) => {
                // In OOXML these flags are "locked" flags: absent = locked for
                // insert/delete actions.
                match p.get(action) {
                    Some(v) => v == "1" || v == "true",
                    None => true,
                }
            }
        }
    }
    pub fn merged_at(&self, r: u32, c: u32) -> Option<Rect> {
        self.merged.iter().find(|m| m.contains(r, c)).copied()
    }
}

#[derive(Debug, Clone)]
pub struct SheetInfo {
    pub name: String,
    pub sheet_id: u32,
    pub rid: String,
    pub part: String,
    pub state: String,
    pub is_worksheet: bool,
    pub rels: Vec<Relationship>,
    pub data: Arc<SheetData>,
}

#[derive(Debug, Clone)]
pub struct DefinedName {
    pub name: String,
    pub local_sheet: Option<usize>,
    pub hidden: bool,
    pub formula: String,
}

#[derive(Debug, Clone)]
pub struct TableColumn {
    pub name: String,
    pub calc: Option<String>,
    pub totals: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub part: String,
    pub name: String,
    pub display_name: String,
    pub sheet: usize,
    pub rect: Rect,
    pub header_rows: u32,
    pub totals_rows: u32,
    pub columns: Vec<TableColumn>,
}

impl TableInfo {
    pub fn data_rect(&self) -> Option<Rect> {
        let r1 = self.rect.r1 + self.header_rows;
        let r2 = self.rect.r2.checked_sub(self.totals_rows)?;
        if r2 < r1 {
            None
        } else {
            Some(Rect::new(r1, self.rect.c1, r2, self.rect.c2))
        }
    }
    pub fn col_index(&self, name: &str) -> Option<usize> {
        self.columns
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(name.trim()))
    }
}

#[derive(Debug, Clone)]
pub struct ChartSeries {
    pub index: usize,
    /// (role, formula) e.g. ("val", "'Model'!$B$2:$E$2")
    pub refs: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct ChartInfo {
    pub part: String,
    pub sheet: Option<usize>,
    pub title: Option<String>,
    pub series: Vec<ChartSeries>,
}

#[derive(Debug, Clone)]
pub struct PivotSource {
    pub part: String,
    pub sheet: Option<String>,
    pub reference: Option<String>,
    pub name: Option<String>,
    /// Names of the cache fields (the source's column headers), in order.
    pub fields: Vec<String>,
    /// The cache is rebuilt from the source when the file is opened.
    pub refresh_on_load: bool,
}

/// One pivot table: where it sits and what it shows.
#[derive(Debug, Clone)]
pub struct PivotTable {
    pub part: String,
    pub name: String,
    pub sheet: usize,
    /// The cells the pivot table writes (`<location ref>`).
    pub rect: Rect,
    /// Its cache definition part (see [`Workbook::pivots`]).
    pub cache: Option<String>,
    pub rows: Vec<String>,
    pub cols: Vec<String>,
    pub values: Vec<String>,
    pub filters: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Styles {
    pub xf_numfmt: Vec<u32>,
    pub xf_locked: Vec<bool>,
    pub custom: HashMap<u32, String>,
}

impl Styles {
    pub fn format_code(&self, style: u32) -> Option<String> {
        let id = *self.xf_numfmt.get(style as usize)?;
        if id == 0 {
            return None;
        }
        if let Some(c) = self.custom.get(&id) {
            return Some(c.clone());
        }
        builtin_format(id).map(|s| s.to_string())
    }
    pub fn is_date(&self, style: u32) -> bool {
        let id = match self.xf_numfmt.get(style as usize) {
            Some(i) => *i,
            None => return false,
        };
        if (14..=22).contains(&id)
            || (27..=36).contains(&id)
            || (45..=47).contains(&id)
            || (50..=58).contains(&id)
        {
            return true;
        }
        match self.custom.get(&id) {
            Some(code) => is_date_code(code),
            None => false,
        }
    }
    pub fn locked(&self, style: u32) -> bool {
        self.xf_locked.get(style as usize).copied().unwrap_or(true)
    }
}

pub fn builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "mm-dd-yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yy h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

pub fn is_date_code(code: &str) -> bool {
    let mut s = String::new();
    let mut chars = code.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for n in chars.by_ref() {
                    if n == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            '[' => {
                let mut inner = String::new();
                for n in chars.by_ref() {
                    if n == ']' {
                        break;
                    }
                    inner.push(n);
                }
                let l = inner.to_ascii_lowercase();
                if !l.is_empty() && l.chars().all(|x| matches!(x, 'h' | 'm' | 's')) {
                    s.push('h');
                }
            }
            c => s.push(c.to_ascii_lowercase()),
        }
    }
    let s = s.replace("general", "");
    s.contains('d') || s.contains('m') || s.contains('y') || s.contains('h') || s.contains('s')
}

/// Excel serial -> ISO 8601 date / datetime.
pub fn serial_to_iso(serial: f64, date1904: bool) -> Option<String> {
    if !serial.is_finite() || serial < 0.0 || serial > 2_958_465.0 {
        return None;
    }
    let days = serial.floor() as i64;
    let frac = serial - serial.floor();
    let base_days = if date1904 {
        days_from_civil(1904, 1, 1) + days
    } else if days >= 61 {
        days_from_civil(1899, 12, 30) + days
    } else if days == 60 {
        return Some("1900-02-29".into());
    } else {
        days_from_civil(1899, 12, 31) + days
    };
    let (y, m, d) = civil_from_days(base_days);
    let secs = (frac * 86400.0).round() as i64;
    if secs == 0 {
        Some(format!("{y:04}-{m:02}-{d:02}"))
    } else {
        let secs = secs.min(86399);
        Some(format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
            secs / 3600,
            (secs / 60) % 60,
            secs % 60
        ))
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Debug, Clone)]
pub struct Workbook {
    pub part: String,
    pub rels: Vec<Relationship>,
    pub sheets: Vec<SheetInfo>,
    pub names: Vec<DefinedName>,
    pub tables: Vec<TableInfo>,
    pub charts: Vec<ChartInfo>,
    pub pivots: Vec<PivotSource>,
    /// (sheet index, location rect) of pivot tables.
    pub pivot_tables: Vec<(usize, Rect)>,
    /// Every pivot table with its fields, in sheet order.
    pub pivot_list: Vec<PivotTable>,
    pub sst: Arc<Vec<String>>,
    pub styles: Arc<Styles>,
    pub date1904: bool,
    pub calc_pr: Option<HashMap<String, String>>,
    pub calc_chain: Option<String>,
    pub workbook_protected: bool,
}

fn corrupt(part: &str, why: impl Into<String>) -> Refusal {
    Refusal::new(RefusalKind::CorruptPart, why).at(part)
}

impl Workbook {
    pub fn load(pkg: &Package, prev: Option<&Workbook>, touched: &[String]) -> Result<Workbook> {
        let root = relationships(pkg, "")?;
        let part = root
            .iter()
            .find(|r| r.short_type() == "officeDocument" && !r.external)
            .and_then(|r| r.target_part.clone())
            .or_else(|| {
                if pkg.has_part("xl/workbook.xml") {
                    Some("xl/workbook.xml".into())
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                Refusal::new(
                    RefusalKind::MissingPart,
                    "this package has no workbook part; is it really an .xlsx file?",
                )
            })?;
        let part = pkg.resolve(&part).map(|s| s.to_string()).ok_or_else(|| {
            Refusal::new(RefusalKind::MissingPart, "the workbook part is missing").at(&part)
        })?;
        let rels = relationships(pkg, &part)?;
        let xml = pkg.part_str(&part)?;
        let doc = Doc::parse(&xml, &part)?;
        let reused = |p: &str| -> Option<Arc<SheetData>> {
            let prev = prev?;
            if touched.iter().any(|t| t.eq_ignore_ascii_case(p)) {
                return None;
            }
            prev.sheets
                .iter()
                .find(|s| s.part == p)
                .map(|s| s.data.clone())
        };

        let rel_target = |id: &str| -> Option<&Relationship> { rels.iter().find(|r| r.id == id) };
        let mut date1904 = false;
        if let Some(i) = doc.find_first("workbookPr") {
            date1904 = matches!(doc.attr(i, "date1904").as_deref(), Some("1") | Some("true"));
        }
        let workbook_protected = doc.find_first("workbookProtection").is_some_and(|i| {
            matches!(
                doc.attr(i, "lockStructure").as_deref(),
                Some("1") | Some("true")
            )
        });
        let calc_pr = doc.find_first("calcPr").map(|i| {
            crate::xml::attr_list(doc.raw(i))
                .into_iter()
                .collect::<HashMap<_, _>>()
        });

        // shared strings + styles
        let sst_part = rels
            .iter()
            .find(|r| r.short_type() == "sharedStrings")
            .and_then(|r| r.target_part.clone())
            .filter(|p| pkg.has_part(p));
        let sst = match (&sst_part, prev) {
            (Some(p), Some(pv)) if !touched.iter().any(|t| t == p) => pv.sst.clone(),
            (Some(p), _) => Arc::new(load_sst(pkg, p)?),
            (None, _) => Arc::new(vec![]),
        };
        let styles_part = rels
            .iter()
            .find(|r| r.short_type() == "styles")
            .and_then(|r| r.target_part.clone())
            .filter(|p| pkg.has_part(p));
        let styles = match (&styles_part, prev) {
            (Some(p), Some(pv)) if !touched.iter().any(|t| t == p) => pv.styles.clone(),
            (Some(p), _) => Arc::new(load_styles(pkg, p)?),
            (None, _) => Arc::new(Styles::default()),
        };
        let calc_chain = rels
            .iter()
            .find(|r| r.short_type() == "calcChain")
            .and_then(|r| r.target_part.clone())
            .filter(|p| pkg.has_part(p));

        let mut sheets = vec![];
        for i in doc.find_all("sheet") {
            let name = doc.attr(i, "name").unwrap_or_default();
            let sheet_id = doc
                .attr(i, "sheetId")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let rid = crate::xml::attr_list(doc.raw(i))
                .into_iter()
                .find(|(k, _)| k == "r:id" || k.ends_with(":id"))
                .map(|(_, v)| v)
                .unwrap_or_default();
            let state = doc.attr(i, "state").unwrap_or_else(|| "visible".into());
            let rel = rel_target(&rid).ok_or_else(|| {
                corrupt(
                    &part,
                    format!("sheet '{name}' points at missing relationship {rid}"),
                )
            })?;
            let target = rel.target_part.clone().unwrap_or_default();
            let target = pkg
                .resolve(&target)
                .map(|s| s.to_string())
                .unwrap_or(target);
            let is_ws = rel.short_type() == "worksheet" && pkg.has_part(&target);
            let srels = relationships(pkg, &target).unwrap_or_default();
            let data = if is_ws {
                match reused(&target) {
                    Some(d) => d,
                    None => Arc::new(load_sheet(pkg, &target, &sst)?),
                }
            } else {
                Arc::new(SheetData::default())
            };
            sheets.push(SheetInfo {
                name,
                sheet_id,
                rid,
                part: target,
                state,
                is_worksheet: is_ws,
                rels: srels,
                data,
            });
        }

        let mut names = vec![];
        for i in doc.find_all("definedName") {
            names.push(DefinedName {
                name: doc.attr(i, "name").unwrap_or_default(),
                local_sheet: doc.attr(i, "localSheetId").and_then(|s| s.parse().ok()),
                hidden: matches!(doc.attr(i, "hidden").as_deref(), Some("1") | Some("true")),
                formula: doc.text(i),
            });
        }

        let mut tables = vec![];
        let mut charts = vec![];
        let mut pivot_tables = vec![];
        // (table without field names, field indexes by axis)
        let mut pivot_raw: Vec<(PivotTable, [Vec<i64>; 3])> = vec![];
        let mut seen_charts = std::collections::HashSet::new();
        for (si, s) in sheets.iter().enumerate() {
            for r in &s.rels {
                let Some(t) = r.target_part.as_ref() else {
                    continue;
                };
                if !pkg.has_part(t) {
                    continue;
                }
                match r.short_type() {
                    "table" => tables.push(load_table(pkg, t, si)?),
                    "drawing" => {
                        for dr in relationships(pkg, t).unwrap_or_default() {
                            if dr.short_type() == "chart" || dr.short_type() == "chartEx" {
                                if let Some(cp) = dr.target_part.as_ref() {
                                    if pkg.has_part(cp) && seen_charts.insert(cp.clone()) {
                                        charts.push(load_chart(pkg, cp, Some(si))?);
                                    }
                                }
                            }
                        }
                    }
                    "pivotTable" => {
                        let x = pkg.part_str(t)?;
                        let d = Doc::parse(&x, t)?;
                        if let Some(l) = d.find_first("location") {
                            if let Some(rr) = d.attr(l, "ref").and_then(|v| Rect::parse(&v)) {
                                pivot_tables.push((si, rr));
                                let idx = |list: &str, item: &str, key: &str| -> Vec<i64> {
                                    d.find_first(list)
                                        .map(|p| {
                                            d.children(p)
                                                .into_iter()
                                                .filter(|&c| d.local(c) == item)
                                                .filter_map(|c| d.attr(c, key)?.parse().ok())
                                                .collect()
                                        })
                                        .unwrap_or_default()
                                };
                                let cache = relationships(pkg, t)
                                    .unwrap_or_default()
                                    .into_iter()
                                    .find(|x| x.short_type() == "pivotCacheDefinition")
                                    .and_then(|x| x.target_part);
                                let values = d
                                    .find_first("dataFields")
                                    .map(|p| {
                                        d.children(p)
                                            .into_iter()
                                            .filter(|&c| d.local(c) == "dataField")
                                            .map(|c| d.attr(c, "name").unwrap_or_default())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                pivot_raw.push((
                                    PivotTable {
                                        part: t.clone(),
                                        name: d
                                            .root()
                                            .and_then(|r| d.attr(r, "name"))
                                            .unwrap_or_default(),
                                        sheet: si,
                                        rect: rr,
                                        cache,
                                        rows: vec![],
                                        cols: vec![],
                                        values,
                                        filters: vec![],
                                    },
                                    [
                                        idx("rowFields", "field", "x"),
                                        idx("colFields", "field", "x"),
                                        idx("pageFields", "pageField", "fld"),
                                    ],
                                ));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for p in pkg.part_names() {
            let l = p.to_ascii_lowercase();
            if l.starts_with("xl/charts/chart")
                && l.ends_with(".xml")
                && seen_charts.insert(p.clone())
            {
                charts.push(load_chart(pkg, &p, None)?);
            }
        }
        let mut pivots = vec![];
        for r in &rels {
            if r.short_type() == "pivotCacheDefinition" {
                if let Some(t) = r.target_part.as_ref().filter(|t| pkg.has_part(t)) {
                    let x = pkg.part_str(t)?;
                    let d = Doc::parse(&x, t)?;
                    if let Some(w) = d.find_first("worksheetSource") {
                        pivots.push(PivotSource {
                            part: t.clone(),
                            sheet: d.attr(w, "sheet"),
                            reference: d.attr(w, "ref"),
                            name: d.attr(w, "name"),
                            fields: d
                                .find_all("cacheField")
                                .into_iter()
                                .map(|c| d.attr(c, "name").unwrap_or_default())
                                .collect(),
                            refresh_on_load: d.root().is_some_and(|r| {
                                matches!(
                                    d.attr(r, "refreshOnLoad").as_deref(),
                                    Some("1") | Some("true")
                                )
                            }),
                        });
                    }
                }
            }
        }
        let pivot_list = pivot_raw
            .into_iter()
            .map(|(mut t, [rows, cols, filters])| {
                let fields = t
                    .cache
                    .as_ref()
                    .and_then(|c| pivots.iter().find(|p| &p.part == c))
                    .map(|p| p.fields.as_slice())
                    .unwrap_or(&[]);
                // -2 is the "Values" pseudo-field
                let names = |ix: Vec<i64>| -> Vec<String> {
                    ix.into_iter()
                        .filter(|i| *i >= 0)
                        .map(|i| match fields.get(i as usize) {
                            Some(n) => n.clone(),
                            None => format!("field {i}"),
                        })
                        .collect()
                };
                t.rows = names(rows);
                t.cols = names(cols);
                t.filters = names(filters);
                t
            })
            .collect();

        Ok(Workbook {
            part,
            rels,
            sheets,
            names,
            tables,
            charts,
            pivots,
            pivot_tables,
            pivot_list,
            sst,
            styles,
            date1904,
            calc_pr,
            calc_chain,
            workbook_protected,
        })
    }

    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        let n = name.trim();
        self.sheets
            .iter()
            .position(|s| s.name.to_lowercase() == n.to_lowercase())
    }
    pub fn sheet_names(&self) -> Vec<&str> {
        self.sheets.iter().map(|s| s.name.as_str()).collect()
    }
    pub fn table(&self, name: &str) -> Option<&TableInfo> {
        self.tables.iter().find(|t| {
            t.name.eq_ignore_ascii_case(name.trim())
                || t.display_name.eq_ignore_ascii_case(name.trim())
        })
    }
    pub fn table_at(&self, sheet: usize, r: u32, c: u32) -> Option<&TableInfo> {
        self.tables
            .iter()
            .find(|t| t.sheet == sheet && t.rect.contains(r, c))
    }
    /// Defined name visible from `ctx` sheet (local scope wins).
    pub fn name(&self, name: &str, ctx: Option<usize>) -> Option<&DefinedName> {
        let n = name.trim();
        if let Some(c) = ctx {
            if let Some(d) = self
                .names
                .iter()
                .find(|d| d.local_sheet == Some(c) && d.name.eq_ignore_ascii_case(n))
            {
                return Some(d);
            }
        }
        self.names
            .iter()
            .find(|d| d.local_sheet.is_none() && d.name.eq_ignore_ascii_case(n))
            .or_else(|| {
                if ctx.is_none() {
                    self.names.iter().find(|d| d.name.eq_ignore_ascii_case(n))
                } else {
                    None
                }
            })
    }
    pub fn data(&self, sheet: usize) -> &SheetData {
        &self.sheets[sheet].data
    }
    pub fn is_date_cell(&self, c: &Cell) -> bool {
        matches!(c.value, Val::Num(_)) && self.styles.is_date(c.style)
    }
}

fn load_sst(pkg: &Package, part: &str) -> Result<Vec<String>> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    Ok(doc
        .find_all("si")
        .into_iter()
        .map(|i| rich_text(&doc, i))
        .collect())
}

/// Text of an `<si>` / `<is>` element: all `<t>` outside phonetic runs.
pub fn rich_text(doc: &Doc, i: usize) -> String {
    let e = &doc.evs[i];
    if e.kind != K::Start {
        return String::new();
    }
    let mut s = String::new();
    let mut j = i + 1;
    while j < e.close {
        let ev = &doc.evs[j];
        if ev.is_open() {
            let l = doc.local(j);
            if l == "rPh" || l == "phoneticPr" {
                j = ev.close + 1;
                continue;
            }
            if l == "t" {
                s.push_str(&doc.text(j));
                j = ev.close + 1;
                continue;
            }
        }
        j += 1;
    }
    s
}

fn load_styles(pkg: &Package, part: &str) -> Result<Styles> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let mut st = Styles::default();
    for i in doc.find_all("numFmt") {
        if let (Some(id), Some(code)) = (
            doc.attr(i, "numFmtId").and_then(|v| v.parse().ok()),
            doc.attr(i, "formatCode"),
        ) {
            st.custom.insert(id, code);
        }
    }
    if let Some(cx) = doc.find_first("cellXfs") {
        for x in doc.children(cx) {
            if doc.local(x) != "xf" {
                continue;
            }
            st.xf_numfmt.push(
                doc.attr(x, "numFmtId")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            );
            let locked = doc
                .child(x, "protection")
                .and_then(|p| doc.attr(p, "locked"))
                .map(|v| !(v == "0" || v == "false"))
                .unwrap_or(true);
            st.xf_locked.push(locked);
        }
    }
    Ok(st)
}

fn load_table(pkg: &Package, part: &str, sheet: usize) -> Result<TableInfo> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let root = doc
        .root()
        .ok_or_else(|| corrupt(part, "empty table part"))?;
    let rect = doc
        .attr(root, "ref")
        .and_then(|r| Rect::parse(&r))
        .ok_or_else(|| corrupt(part, "table has no valid ref"))?;
    let mut columns = vec![];
    for c in doc.find_all("tableColumn") {
        columns.push(TableColumn {
            name: doc.attr(c, "name").unwrap_or_default(),
            calc: doc.child(c, "calculatedColumnFormula").map(|f| doc.text(f)),
            totals: doc.child(c, "totalsRowFormula").map(|f| doc.text(f)),
        });
    }
    Ok(TableInfo {
        part: part.to_string(),
        name: doc.attr(root, "name").unwrap_or_default(),
        display_name: doc
            .attr(root, "displayName")
            .or_else(|| doc.attr(root, "name"))
            .unwrap_or_default(),
        sheet,
        rect,
        header_rows: doc
            .attr(root, "headerRowCount")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1),
        totals_rows: doc
            .attr(root, "totalsRowCount")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        columns,
    })
}

fn load_chart(pkg: &Package, part: &str, sheet: Option<usize>) -> Result<ChartInfo> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let title = doc.find_first("title").map(|t| {
        let e = &doc.evs[t];
        let mut s = String::new();
        for j in t + 1..e.close {
            if doc.evs[j].is_open() && doc.local(j) == "t" {
                s.push_str(&doc.text(j));
            }
        }
        s
    });
    let mut series = vec![];
    for (n, s) in doc.find_all("ser").into_iter().enumerate() {
        let mut refs = vec![];
        for ch in doc.children(s) {
            let role = doc.local(ch).to_string();
            let e = &doc.evs[ch];
            for j in ch..=e.close {
                if doc.evs[j].is_open() && doc.local(j) == "f" {
                    refs.push((role.clone(), doc.text(j)));
                }
            }
        }
        series.push(ChartSeries { index: n, refs });
    }
    Ok(ChartInfo {
        part: part.to_string(),
        sheet,
        title: title.filter(|t| !t.is_empty()),
        series,
    })
}

pub fn load_sheet(pkg: &Package, part: &str, sst: &[String]) -> Result<SheetData> {
    let xml = pkg.part_str(part)?;
    let doc = Doc::parse(&xml, part)?;
    let mut sd = SheetData::default();
    let mut masters: HashMap<String, (u32, u32, String)> = HashMap::new();
    let mut children: Vec<((u32, u32), String)> = vec![];
    if let Some(dim) = doc.find_first("dimension") {
        sd.dimension = doc.attr(dim, "ref");
    }
    if let Some(sdi) = doc.find_first("sheetData") {
        let mut row_n: u32 = 0;
        for r in doc.children(sdi) {
            if doc.local(r) != "row" {
                continue;
            }
            row_n = doc
                .attr(r, "r")
                .and_then(|v| v.parse().ok())
                .unwrap_or(row_n + 1);
            let mut col_n: u32 = 0;
            for c in doc.children(r) {
                if doc.local(c) != "c" {
                    continue;
                }
                let (rr, cc) = match doc.attr(c, "r").and_then(|v| parse_cell(&v)) {
                    Some(p) => p,
                    None => (row_n, col_n + 1),
                };
                col_n = cc;
                let t = doc.attr(c, "t").unwrap_or_default();
                let style = doc.attr(c, "s").and_then(|v| v.parse().ok()).unwrap_or(0);
                let mut formula = None;
                let mut ftype = FType::Normal;
                let mut vtext: Option<String> = None;
                let mut inline: Option<String> = None;
                for ch in doc.children(c) {
                    match doc.local(ch) {
                        "f" => {
                            let text = doc.text(ch);
                            let ft = doc.attr(ch, "t").unwrap_or_default();
                            let rref = doc.attr(ch, "ref").and_then(|v| Rect::parse(&v));
                            match ft.as_str() {
                                "shared" => {
                                    let si = doc.attr(ch, "si").unwrap_or_default();
                                    let master = !text.is_empty();
                                    if master {
                                        masters.insert(si.clone(), (rr, cc, text.clone()));
                                        formula = Some(text);
                                    } else {
                                        children.push(((rr, cc), si.clone()));
                                    }
                                    ftype = FType::Shared {
                                        si,
                                        master,
                                        rect: rref,
                                    };
                                }
                                "array" => {
                                    formula = Some(text);
                                    ftype = FType::Array(rref.unwrap_or(Rect::cell(rr, cc)));
                                }
                                "" | "normal" => formula = Some(text),
                                other => {
                                    formula = Some(text);
                                    ftype = FType::Other(other.to_string());
                                }
                            }
                        }
                        "v" => vtext = Some(doc.text(ch)),
                        "is" => inline = Some(rich_text(&doc, ch)),
                        _ => {}
                    }
                }
                let cached = vtext.is_some();
                let value = match t.as_str() {
                    "s" => vtext
                        .as_deref()
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .and_then(|i| sst.get(i).cloned())
                        .map(Val::Str)
                        .unwrap_or(Val::Empty),
                    "inlineStr" => inline.map(Val::Str).unwrap_or(Val::Empty),
                    "b" => match vtext.as_deref().map(str::trim) {
                        Some("1") | Some("true") => Val::Bool(true),
                        Some("0") | Some("false") => Val::Bool(false),
                        _ => Val::Empty,
                    },
                    "e" => vtext
                        .filter(|v| !v.is_empty())
                        .map(Val::Err)
                        .unwrap_or(Val::Empty),
                    "str" | "d" => vtext.map(Val::Str).unwrap_or(Val::Empty),
                    _ => match vtext.as_deref().map(str::trim) {
                        Some(v) if !v.is_empty() => {
                            v.parse::<f64>().map(Val::Num).unwrap_or(Val::Str(v.into()))
                        }
                        _ => Val::Empty,
                    },
                };
                if let FType::Array(ar) = &ftype {
                    if !ar.is_cell() {
                        sd.arrays.push((rr, cc, *ar));
                    }
                }
                sd.cells.insert(
                    (rr, cc),
                    Cell {
                        value,
                        formula,
                        ftype,
                        style,
                        cached: cached && vtext_nonempty(&doc, c),
                    },
                );
            }
        }
    }
    for ((r, c), si) in children {
        if let Some((mr, mc, f)) = masters.get(&si) {
            let ex = translate(f, r as i64 - *mr as i64, c as i64 - *mc as i64);
            if let Some(cell) = sd.cells.get_mut(&(r, c)) {
                cell.formula = Some(ex);
            }
        }
    }
    for m in doc.find_all("mergeCell") {
        if let Some(r) = doc.attr(m, "ref").and_then(|v| Rect::parse(&v)) {
            sd.merged.push(r);
        }
    }
    let ext_spans: Vec<(usize, usize)> = doc
        .find_all("extLst")
        .into_iter()
        .map(|e| doc.span(e))
        .collect();
    let in_ext = |i: usize| -> bool {
        let p = doc.evs[i].start;
        ext_spans.iter().any(|(a, b)| p > *a && p < *b)
    };
    for i in doc.find_all("conditionalFormatting") {
        let x14 = in_ext(i);
        let sqref = if x14 {
            doc.children(i)
                .into_iter()
                .find(|&c| doc.local(c) == "sqref")
                .map(|c| parse_sqref(&doc.text(c)))
                .unwrap_or_default()
        } else {
            parse_sqref(&doc.attr(i, "sqref").unwrap_or_default())
        };
        let mut rule_types = vec![];
        let mut formulas = vec![];
        let e = &doc.evs[i];
        for j in i..=e.close {
            if !doc.evs[j].is_open() {
                continue;
            }
            match doc.local(j) {
                "cfRule" => rule_types.push(doc.attr(j, "type").unwrap_or_default()),
                "formula" => formulas.push(doc.text(j)),
                "f" if x14 => formulas.push(doc.text(j)),
                _ => {}
            }
        }
        sd.cond_fmts.push(CondFmt {
            sqref,
            rule_types,
            formulas,
            x14,
        });
    }
    for i in doc.find_all("dataValidation") {
        let x14 = in_ext(i);
        let (sqref, f1, f2) = if x14 {
            let sq = doc
                .children(i)
                .into_iter()
                .find(|&c| doc.local(c) == "sqref")
                .map(|c| parse_sqref(&doc.text(c)))
                .unwrap_or_default();
            let f = |n: &str| doc.child(i, n).map(|c| doc.text(c));
            (sq, f("formula1"), f("formula2"))
        } else {
            let f = |n: &str| doc.child(i, n).map(|c| doc.text(c));
            (
                parse_sqref(&doc.attr(i, "sqref").unwrap_or_default()),
                f("formula1"),
                f("formula2"),
            )
        };
        sd.validations.push(Validation {
            sqref,
            kind: doc.attr(i, "type").unwrap_or_else(|| "any".into()),
            operator: doc.attr(i, "operator"),
            formula1: f1,
            formula2: f2,
            x14,
        });
    }
    for h in doc.find_all("hyperlink") {
        if let Some(r) = doc.attr(h, "ref") {
            sd.hyperlinks.push((r, doc.attr(h, "location")));
        }
    }
    if let Some(p) = doc.find_first("sheetProtection") {
        let attrs: HashMap<String, String> =
            crate::xml::attr_list(doc.raw(p)).into_iter().collect();
        if matches!(
            attrs.get("sheet").map(|s| s.as_str()),
            Some("1") | Some("true")
        ) {
            sd.protection = Some(attrs);
        }
    }
    if let Some(a) = doc.find_first("autoFilter") {
        sd.autofilter = doc.attr(a, "ref");
    }
    Ok(sd)
}

fn vtext_nonempty(doc: &Doc, c: usize) -> bool {
    doc.children(c)
        .into_iter()
        .any(|ch| doc.local(ch) == "v" && doc.evs[ch].kind == K::Start && !doc.text(ch).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates() {
        assert_eq!(serial_to_iso(45000.0, false).unwrap(), "2023-03-15");
        assert_eq!(serial_to_iso(1.0, false).unwrap(), "1900-01-01");
        assert_eq!(serial_to_iso(61.0, false).unwrap(), "1900-03-01");
        assert_eq!(
            serial_to_iso(45000.5, false).unwrap(),
            "2023-03-15T12:00:00"
        );
        assert_eq!(serial_to_iso(0.0, true).unwrap(), "1904-01-01");
        assert!(is_date_code("yyyy-mm-dd"));
        assert!(is_date_code("[$-409]d-mmm-yy;@"));
        assert!(!is_date_code("$#,##0"));
        assert!(!is_date_code("0.00%"));
        assert!(!is_date_code("[Red]#,##0"));
        assert!(!is_date_code("\"days\" 0"));
    }
}
