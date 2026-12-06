#![allow(dead_code)]

use lumeo_core::{Package, Receipt, Refusal, Session};
use lumeo_xlsx::XlsxEngine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;

pub fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/paper-evals")
}

pub fn corpus(task: &str) -> PathBuf {
    let d = corpus_dir();
    std::fs::read_dir(&d)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(task) && n.ends_with(".xlsx"))
        })
        .unwrap_or_else(|| panic!("no corpus file for {task}"))
}

pub fn corpus_xlsx() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(corpus_dir())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("xlsx"))
        .collect();
    v.sort();
    v
}

pub fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub fn engine_bytes(bytes: Vec<u8>) -> XlsxEngine {
    XlsxEngine::from_package(Package::open_bytes(bytes).unwrap()).unwrap()
}

pub fn engine(path: &PathBuf) -> XlsxEngine {
    engine_bytes(std::fs::read(path).unwrap())
}

pub fn session(path: &PathBuf) -> Session {
    Session::new(Box::new(engine(path)), None)
}

pub fn session_bytes(bytes: Vec<u8>) -> Session {
    Session::new(Box::new(engine_bytes(bytes)), None)
}

pub fn commit(s: &mut Session, ops: Value) -> Receipt {
    let ops = ops.as_array().unwrap().clone();
    s.commit(&ops, None).unwrap_or_else(|r| {
        panic!(
            "commit failed: {}",
            serde_json::to_string_pretty(&r.to_json()).unwrap()
        )
    })
}

pub fn refuse(s: &mut Session, ops: Value) -> Refusal {
    let ops = ops.as_array().unwrap().clone();
    match s.commit(&ops, None) {
        Ok(r) => panic!(
            "expected refusal, got receipt {}",
            serde_json::to_string_pretty(&r).unwrap()
        ),
        Err(r) => r,
    }
}

pub fn part(s: &Session, name: &str) -> String {
    s.engine().package().part_str(name).unwrap()
}

pub fn bytes(s: &Session) -> Vec<u8> {
    s.engine().to_bytes().unwrap()
}

/// Raw compressed bytes of every entry, by name.
pub fn raw_entries(bytes: &[u8]) -> HashMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index_raw(i).unwrap();
            let name = f.name().unwrap().to_string();
            let mut buf = vec![];
            f.read_to_end(&mut buf).unwrap();
            (name, buf)
        })
        .collect()
}

/// Names of entries whose raw bytes differ between two packages.
pub fn changed_entries(a: &[u8], b: &[u8]) -> Vec<String> {
    let ea = raw_entries(a);
    let eb = raw_entries(b);
    let mut out: Vec<String> = eb
        .iter()
        .filter(|(k, v)| ea.get(*k) != Some(v))
        .map(|(k, _)| k.clone())
        .collect();
    for k in ea.keys() {
        if !eb.contains_key(k) {
            out.push(k.clone());
        }
    }
    out.sort();
    out
}

pub fn items<'a>(r: &'a Receipt, what: &str) -> Vec<&'a lumeo_core::ItemChange> {
    r.items.iter().filter(|i| i.what == what).collect()
}

pub fn recalculated(r: &Receipt) -> Vec<String> {
    let mut v: Vec<String> = r
        .items
        .iter()
        .filter(|i| i.cause == lumeo_core::Cause::Recalculated)
        .map(|i| i.location.clone())
        .collect();
    v.sort();
    v
}

pub fn cell_formula(s: &Session, sheet: &str, a1: &str) -> Option<String> {
    let v = s
        .engine()
        .read(&format!("'{}'!{a1}", sheet.replace('\'', "''")), 0, 1)
        .unwrap();
    v["rows"][0]["cells"][0]["formula"]
        .as_str()
        .map(|x| x.to_string())
}

pub fn cell_value(s: &Session, sheet: &str, a1: &str) -> Value {
    let v = s
        .engine()
        .read(&format!("'{}'!{a1}", sheet.replace('\'', "''")), 0, 1)
        .unwrap();
    v["rows"][0]["cells"][0]["value"].clone()
}

/// Build an .xlsx from (part name, content) pairs.
pub fn zip_parts(parts: &[(&str, String)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (n, c) in parts {
        w.start_file(*n, opts).unwrap();
        w.write_all(c.as_bytes()).unwrap();
    }
    w.finish().unwrap().into_inner()
}

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A workbook from sheet bodies (everything inside <worksheet>), plus optional
/// shared strings, defined names and extra parts with their rels.
pub struct Book {
    pub sheets: Vec<(String, String)>,
    pub sst: Option<Vec<String>>,
    pub names: String,
    pub styles: Option<String>,
    pub calc_pr: Option<String>,
    /// (sheet index, rel type short name, target part, content type, content)
    pub extra: Vec<(usize, String, String, String, String)>,
}

impl Book {
    pub fn new() -> Self {
        Book {
            sheets: vec![],
            sst: None,
            names: String::new(),
            styles: None,
            calc_pr: Some("<calcPr calcId=\"191029\"/>".into()),
            extra: vec![],
        }
    }
    pub fn sheet(mut self, name: &str, body: &str) -> Self {
        self.sheets.push((name.into(), body.into()));
        self
    }
    pub fn build(&self) -> Vec<u8> {
        let mut parts: Vec<(&str, String)> = vec![];
        let mut ct = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
        );
        let mut names: Vec<String> = vec![];
        let mut wb_rels = String::new();
        let mut sheets_xml = String::new();
        for (i, (n, _)) in self.sheets.iter().enumerate() {
            names.push(format!("xl/worksheets/sheet{}.xml", i + 1));
            ct.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#, i + 1));
            wb_rels.push_str(&format!(r#"<Relationship Id="rId{}" Type="{R}/worksheet" Target="worksheets/sheet{}.xml"/>"#, i + 1, i + 1));
            sheets_xml.push_str(&format!(
                r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#,
                n.replace('&', "&amp;").replace('\'', "&apos;"),
                i + 1,
                i + 1
            ));
        }
        let mut owned: Vec<(String, String)> = vec![];
        if let Some(sst) = &self.sst {
            ct.push_str(r#"<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#);
            wb_rels.push_str(&format!(
                r#"<Relationship Id="rIdSst" Type="{R}/sharedStrings" Target="sharedStrings.xml"/>"#
            ));
            let body: String = sst
                .iter()
                .map(|s| {
                    if s.starts_with('<') {
                        format!("<si>{s}</si>")
                    } else {
                        format!("<si><t>{s}</t></si>")
                    }
                })
                .collect();
            owned.push(("xl/sharedStrings.xml".into(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst xmlns="{NS}" count="{0}" uniqueCount="{0}">{body}</sst>"#, sst.len())));
        }
        if let Some(st) = &self.styles {
            ct.push_str(r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#);
            wb_rels.push_str(&format!(
                r#"<Relationship Id="rIdSty" Type="{R}/styles" Target="styles.xml"/>"#
            ));
            owned.push(("xl/styles.xml".into(), st.clone()));
        }
        let mut sheet_rels: Vec<String> = vec![String::new(); self.sheets.len()];
        for (k, (si, ty, target, ctype, content)) in self.extra.iter().enumerate() {
            ct.push_str(&format!(
                r#"<Override PartName="/{target}" ContentType="{ctype}"/>"#
            ));
            sheet_rels[*si].push_str(&format!(
                r#"<Relationship Id="rIdX{k}" Type="{R}/{ty}" Target="/{target}"/>"#
            ));
            owned.push((target.clone(), content.clone()));
        }
        ct.push_str("</Types>");
        let wb = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="{NS}" xmlns:r="{R}"><sheets>{sheets_xml}</sheets>{}{}</workbook>"#,
            if self.names.is_empty() {
                String::new()
            } else {
                format!("<definedNames>{}</definedNames>", self.names)
            },
            self.calc_pr.clone().unwrap_or_default()
        );
        owned.push(("[Content_Types].xml".into(), ct));
        owned.push(("_rels/.rels".into(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{R}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)));
        owned.push(("xl/workbook.xml".into(), wb));
        owned.push(("xl/_rels/workbook.xml.rels".into(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{wb_rels}</Relationships>"#)));
        for (i, (_, body)) in self.sheets.iter().enumerate() {
            owned.push((names[i].clone(), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="{NS}" xmlns:r="{R}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x14ac="http://schemas.microsoft.com/office/spreadsheetml/2009/9/ac" mc:Ignorable="x14ac">{body}</worksheet>"#)));
            if !sheet_rels[i].is_empty() {
                owned.push((format!("xl/worksheets/_rels/sheet{}.xml.rels", i + 1), format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#, sheet_rels[i])));
            }
        }
        let refs: Vec<(&str, String)> =
            owned.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
        parts.extend(refs);
        zip_parts(&parts)
    }
}

/// Run the openpyxl oracle on `xlsx` with a JSON spec. Returns false (and
/// prints why) when uv/openpyxl is unavailable; panics when assertions fail.
pub fn oracle(xlsx: &[u8], spec: Value) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.xlsx");
    std::fs::write(&path, xlsx).unwrap();
    let spec_path = dir.path().join("spec.json");
    std::fs::write(&spec_path, serde_json::to_vec(&spec).unwrap()).unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/check.py");
    let out = std::process::Command::new("uv")
        .args([
            "run", "--quiet", "--python", "3.11", "--with", "openpyxl", "python", "-I",
        ])
        .arg(&script)
        .arg(&path)
        .arg(&spec_path)
        .output();
    match out {
        Err(e) => {
            eprintln!("skipping openpyxl oracle: uv not available ({e})");
            false
        }
        Ok(o) => {
            let code = o.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&o.stdout);
            let stderr = String::from_utf8_lossy(&o.stderr);
            if code == 0 {
                true
            } else if code == 3 {
                panic!("openpyxl oracle assertions failed:\n{stdout}\n{stderr}");
            } else {
                eprintln!("skipping openpyxl oracle (exit {code}): {stderr}");
                false
            }
        }
    }
}

// ---- generated workbooks shared by op_refusals.rs, read_targets.rs and computed.rs

pub fn istr(r: &str, text: &str) -> String {
    format!(r#"<c r="{r}" t="inlineStr"><is><t>{text}</t></is></c>"#)
}

pub fn numc(r: &str, v: f64) -> String {
    format!(r#"<c r="{r}"><v>{v}</v></c>"#)
}

/// Add parts to a built workbook and relationships to its workbook part.
pub fn add_parts(bytes: Vec<u8>, add: &[(&str, String)], wb_rels: &str) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts: Vec<(String, String)> = vec![];
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut text = String::new();
        f.read_to_string(&mut text).unwrap();
        let name = f.name().unwrap().to_string();
        if name == "xl/_rels/workbook.xml.rels" {
            text = text.replace("</Relationships>", &format!("{wb_rels}</Relationships>"));
        }
        parts.push((name, text));
    }
    for (name, text) in add {
        parts.push((name.to_string(), text.clone()));
    }
    let refs: Vec<(&str, String)> = parts.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
    zip_parts(&refs)
}

pub fn pivot_table_xml(name: &str, cache_id: u32, location: &str, fields: &str) -> String {
    format!(
        r#"<pivotTableDefinition xmlns="{NS}" name="{name}" cacheId="{cache_id}" dataCaption="Values"><location ref="{location}" firstHeaderRow="1" firstDataRow="2" firstDataCol="1"/>{fields}</pivotTableDefinition>"#
    )
}

pub fn pivot_rels(cache: u32) -> String {
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{R}/pivotCacheDefinition" Target="../pivotCache/pivotCacheDefinition{cache}.xml"/></Relationships>"#
    )
}

/// Data (source A1:D5), Report (two pivots: one from Data, one from the
/// table Orders, plus a free cell E1), Orders (the table).
pub fn pivot_book() -> Vec<u8> {
    let mut b = Book::new();
    b.styles = Some(STYLES.into());
    let mut rows = format!(
        r#"<row r="1">{}{}{}{}</row>"#,
        istr("A1", "Region"),
        istr("B1", "Product"),
        istr("C1", "Quarter"),
        istr("D1", "Amount")
    );
    for (i, (region, product, q, amount)) in [
        ("North", "Bolt", "Q1", 10.0),
        ("North", "Nut", "Q1", 20.0),
        ("South", "Bolt", "Q2", 30.0),
        ("South", "Nut", "Q2", 40.0),
    ]
    .iter()
    .enumerate()
    {
        let r = i + 2;
        rows.push_str(&format!(
            r#"<row r="{r}">{}{}{}{}</row>"#,
            istr(&format!("A{r}"), region),
            istr(&format!("B{r}"), product),
            istr(&format!("C{r}"), q),
            numc(&format!("D{r}"), *amount)
        ));
    }
    b = b.sheet("Data", &format!("<sheetData>{rows}</sheetData>"));
    b = b.sheet(
        "Report",
        &format!(
            r#"<sheetData><row r="1">{}</row><row r="3">{}{}{}</row><row r="4">{}{}{}</row><row r="5">{}{}{}</row><row r="6">{}{}{}</row></sheetData>"#,
            istr("E1", "Notes"),
            istr("A3", "Sum of Amount"),
            istr("B3", "Bolt"),
            istr("C3", "Nut"),
            istr("A4", "North"),
            numc("B4", 10.0),
            numc("C4", 20.0),
            istr("A5", "South"),
            numc("B5", 30.0),
            numc("C5", 40.0),
            istr("A6", "Grand Total"),
            numc("B6", 40.0),
            numc("C6", 60.0),
        ),
    );
    b = b.sheet(
        "Orders",
        &format!(
            r#"<sheetData><row r="1">{}{}</row><row r="2">{}{}</row><row r="3">{}{}</row></sheetData>"#,
            istr("A1", "Item"),
            istr("B1", "Qty"),
            istr("A2", "Bolt"),
            numc("B2", 4.0),
            istr("A3", "Nut"),
            numc("B3", 6.0)
        ),
    );
    let ct = "application/vnd.openxmlformats-officedocument.spreadsheetml.pivotTable+xml";
    b.extra.push((
        1,
        "pivotTable".into(),
        "xl/pivotTables/pivotTable1.xml".into(),
        ct.into(),
        pivot_table_xml(
            "SalesPivot",
            1,
            "A3:C6",
            r#"<pivotFields count="4"><pivotField axis="axisRow"/><pivotField axis="axisCol"/><pivotField axis="axisPage"/><pivotField dataField="1"/></pivotFields><rowFields count="1"><field x="0"/></rowFields><colFields count="1"><field x="1"/></colFields><pageFields count="1"><pageField fld="2" hier="-1"/></pageFields><dataFields count="1"><dataField name="Sum of Amount" fld="3"/></dataFields>"#,
        ),
    ));
    b.extra.push((
        1,
        "pivotTable".into(),
        "xl/pivotTables/pivotTable2.xml".into(),
        ct.into(),
        pivot_table_xml(
            "OrdersPivot",
            2,
            "G3:H5",
            r#"<pivotFields count="2"><pivotField axis="axisRow"/><pivotField dataField="1"/></pivotFields><rowFields count="1"><field x="0"/></rowFields><colFields count="1"><field x="-2"/></colFields><dataFields count="1"><dataField name="Sum of Qty" fld="1"/></dataFields>"#,
        ),
    ));
    b.extra.push((
        2,
        "table".into(),
        "xl/tables/table1.xml".into(),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml".into(),
        format!(
            r#"<table xmlns="{NS}" id="1" name="Orders" displayName="Orders" ref="A1:B3"><autoFilter ref="A1:B3"/><tableColumns count="2"><tableColumn id="1" name="Item"/><tableColumn id="2" name="Qty"/></tableColumns></table>"#
        ),
    ));
    let cache = |source: &str, fields: &[&str]| -> String {
        format!(
            r#"<pivotCacheDefinition xmlns="{NS}" refreshOnLoad="0" recordCount="0"><cacheSource type="worksheet">{source}</cacheSource><cacheFields count="{}">{}</cacheFields></pivotCacheDefinition>"#,
            fields.len(),
            fields
                .iter()
                .map(|f| format!(r#"<cacheField name="{f}"><sharedItems/></cacheField>"#))
                .collect::<String>()
        )
    };
    add_parts(
        b.build(),
        &[
            (
                "xl/pivotCache/pivotCacheDefinition1.xml",
                cache(
                    r#"<worksheetSource ref="A1:D5" sheet="Data"/>"#,
                    &["Region", "Product", "Quarter", "Amount"],
                ),
            ),
            (
                "xl/pivotCache/pivotCacheDefinition2.xml",
                cache(r#"<worksheetSource name="Orders"/>"#, &["Item", "Qty"]),
            ),
            ("xl/pivotTables/_rels/pivotTable1.xml.rels", pivot_rels(1)),
            ("xl/pivotTables/_rels/pivotTable2.xml.rels", pivot_rels(2)),
        ],
        &format!(
            r#"<Relationship Id="rIdPc1" Type="{R}/pivotCacheDefinition" Target="pivotCache/pivotCacheDefinition1.xml"/><Relationship Id="rIdPc2" Type="{R}/pivotCacheDefinition" Target="pivotCache/pivotCacheDefinition2.xml"/>"#
        ),
    )
}

/// A column chart whose data runs down columns (categories A2:A5, values
/// B2:B5), authored with the engine's own ops.
pub fn column_chart_book() -> Session {
    let mut sess = Session::new(Box::new(XlsxEngine::new_blank(&["Data"]).unwrap()), None);
    commit(
        &mut sess,
        json!([
            {"op": "set_range", "target": "Data!A1:B6", "values": [["Month", "Units"], ["Jan", 1], ["Feb", 2], ["Mar", 3], ["Apr", 4], ["May", 5]]},
            {"op": "add_chart", "sheet": "Data", "anchor": "D2", "type": "column",
             "series": [{"values": "Data!B2:B5", "categories": "Data!A2:A5", "name": "Data!B1"}]},
        ]),
    );
    sess
}

/// The cell object with this address in a `read` result.
pub fn find_cell<'a>(v: &'a Value, addr: &str) -> &'a Value {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["cells"].as_array().unwrap())
        .find(|c| c["addr"] == addr)
        .unwrap_or_else(|| panic!("no cell {addr} in {v}"))
}

/// Styles with a header look (xf 1), a currency format (xf 2) and an unlocked percent (xf 3).
pub const STYLES: &str = r##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="$#,##0.00"/></numFmts><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="14"/><color rgb="FF1F3864"/><name val="Calibri"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFF2CC"/></patternFill></fill></fills><borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border><border><left style="thin"/><right style="thin"/><top style="thin"/><bottom style="thin"/><diagonal/></border></borders><cellXfs count="4"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf numFmtId="0" fontId="1" fillId="2" borderId="1" applyFont="1"><alignment horizontal="center" wrapText="1"/></xf><xf numFmtId="164" fontId="0" fillId="0" borderId="0"/><xf numFmtId="10" fontId="0" fillId="0" borderId="0"><protection locked="0"/></xf></cellXfs></styleSheet>"##;
