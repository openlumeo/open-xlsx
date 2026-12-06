//! New, empty workbooks: a minimal package Excel opens without repairs.
//!
//! The package is deterministic: zip entries carry a fixed timestamp and
//! `docProps/core.xml` has no dates unless a creation time is passed, so the
//! same sheet names always give the same bytes.
//!
//! `xl/styles.xml` ships a small default set so the common formats need no new
//! style records (cellXfs indices):
//!
//! | xf | meaning | numFmt |
//! |---|---|---|
//! | 0 | default (Calibri 11) | General |
//! | 1 | bold header | General |
//! | 2 | integer | `#,##0` (builtin 3) |
//! | 3 | 2 decimals | `#,##0.00` (builtin 4) |
//! | 4 | currency | `"$"#,##0.00` (164) |
//! | 5 | currency, no decimals | `"$"#,##0` (165) |
//! | 6 | percent | `0%` (builtin 9) |
//! | 7 | percent, 2 decimals | `0.00%` (builtin 10) |
//! | 8 | date | `yyyy-mm-dd` (166) |
//!
//! There is no theme part: fonts use explicit names and no theme colors.

use crate::xml::{esc_attr, esc_text};
use crate::XlsxEngine;
use lumeo_core::{FixOption, Package, Refusal, RefusalKind, Result};
use serde_json::json;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

pub(crate) const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
pub(crate) const NS_MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
pub(crate) const NS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const NS_PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const CT_WORKSHEET: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";

/// Number-format presets accepted by `set_number_format` (and baked into the
/// blank styles part).
pub const NUMBER_FORMAT_PRESETS: &[(&str, &str)] = &[
    ("general", "General"),
    ("integer", "#,##0"),
    ("decimal2", "#,##0.00"),
    ("currency", "\"$\"#,##0.00"),
    ("currency0", "\"$\"#,##0"),
    ("percent", "0%"),
    ("percent2", "0.00%"),
    ("date", "yyyy-mm-dd"),
    ("text", "@"),
];

/// A worksheet with no cells (`first` = selected tab).
pub(crate) fn blank_sheet_xml(first: bool) -> String {
    let sel = if first { r#" tabSelected="1""# } else { "" };
    format!(
        r#"{XML_DECL}<worksheet xmlns="{NS_MAIN}" xmlns:r="{NS_REL}"><dimension ref="A1"/><sheetViews><sheetView{sel} workbookViewId="0"/></sheetViews><sheetFormatPr defaultRowHeight="15"/><sheetData/><pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/></worksheet>"#
    )
}

fn styles_xml() -> String {
    let font = |b: &str| {
        format!(r#"<font>{b}<sz val="11"/><name val="Calibri"/><family val="2"/></font>"#)
    };
    let xf = |num: u32, font: u32| {
        let mut s =
            format!(r#"<xf numFmtId="{num}" fontId="{font}" fillId="0" borderId="0" xfId="0""#);
        if num != 0 {
            s.push_str(r#" applyNumberFormat="1""#);
        }
        if font != 0 {
            s.push_str(r#" applyFont="1""#);
        }
        s.push_str("/>");
        s
    };
    let xfs = [
        xf(0, 0),
        xf(0, 1),
        xf(3, 0),
        xf(4, 0),
        xf(164, 0),
        xf(165, 0),
        xf(9, 0),
        xf(10, 0),
        xf(166, 0),
    ];
    format!(
        concat!(
            "{decl}<styleSheet xmlns=\"{ns}\">",
            "<numFmts count=\"3\"><numFmt numFmtId=\"164\" formatCode=\"{c164}\"/><numFmt numFmtId=\"165\" formatCode=\"{c165}\"/><numFmt numFmtId=\"166\" formatCode=\"yyyy-mm-dd\"/></numFmts>",
            "<fonts count=\"2\">{f0}{f1}</fonts>",
            "<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>",
            "<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>",
            "<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>",
            "<cellXfs count=\"{n}\">{xfs}</cellXfs>",
            "<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>",
            "<dxfs count=\"0\"/>",
            "<tableStyles count=\"0\" defaultTableStyle=\"TableStyleMedium2\" defaultPivotStyle=\"PivotStyleLight16\"/>",
            "</styleSheet>"
        ),
        decl = XML_DECL,
        ns = NS_MAIN,
        c164 = esc_attr("\"$\"#,##0.00"),
        c165 = esc_attr("\"$\"#,##0"),
        f0 = font(""),
        f1 = font("<b/>"),
        n = xfs.len(),
        xfs = xfs.concat(),
    )
}

/// Why `name` cannot be a sheet name, if it cannot (ignores duplicates).
pub(crate) fn sheet_name_problem(name: &str) -> Option<String> {
    let bad: Vec<char> = name
        .chars()
        .filter(|c| matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']'))
        .collect();
    if name.trim().is_empty() {
        Some("a sheet name cannot be empty".to_string())
    } else if name.chars().count() > 31 {
        Some(format!(
            "'{name}' is {} characters; Excel allows 31",
            name.chars().count()
        ))
    } else if !bad.is_empty() {
        Some(format!(
            "sheet names cannot contain {}",
            bad.iter()
                .map(|c| format!("'{c}'"))
                .collect::<Vec<_>>()
                .join(" ")
        ))
    } else if name.starts_with('\'') || name.ends_with('\'') {
        Some("sheet names cannot start or end with an apostrophe".into())
    } else if name.eq_ignore_ascii_case("History") {
        Some("'History' is reserved by Excel".into())
    } else if name.chars().any(|c| c.is_control()) {
        Some("sheet names cannot contain control characters".into())
    } else {
        None
    }
}

/// A cleaned-up version of a rejected sheet name.
pub(crate) fn clean_sheet_name(name: &str, fallback: &str) -> String {
    let mut clean: String = name
        .chars()
        .filter(|c| !matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']') && !c.is_control())
        .collect();
    clean = clean.trim_matches('\'').trim().chars().take(31).collect();
    if clean.eq_ignore_ascii_case("History") || clean.is_empty() {
        clean = fallback.chars().take(31).collect();
    }
    clean
}

/// `2026-11-20T09:30:00Z` (seconds optional fraction, UTC only).
fn valid_w3cdtf(s: &str) -> bool {
    regex::Regex::new(
        r"^\d{4}-(0[1-9]|1[0-2])-(0[1-9]|[12]\d|3[01])T([01]\d|2[0-3]):[0-5]\d:[0-5]\d(\.\d+)?Z$",
    )
    .map(|r| r.is_match(s))
    .unwrap_or(false)
}

fn validate_sheet_names(sheets: &[&str]) -> Result<()> {
    for (i, s) in sheets.iter().enumerate() {
        if let Some(p) = sheet_name_problem(s) {
            let mut fixed: Vec<String> = sheets.iter().map(|x| x.to_string()).collect();
            fixed[i] = clean_sheet_name(s, &format!("Sheet{}", i + 1));
            return Err(Refusal::new(RefusalKind::InvalidOp, p)
                .at(format!("sheets[{i}]"))
                .with_option(FixOption::call(
                    format!("Use '{}'", fixed[i]),
                    json!({"tool": "create", "sheets": fixed}),
                )));
        }
        if let Some(j) = sheets[..i]
            .iter()
            .position(|o| o.to_lowercase() == s.to_lowercase())
        {
            let mut fixed: Vec<String> = sheets.iter().map(|x| x.to_string()).collect();
            let mut n = 2;
            let alt = loop {
                let cand: String = format!("{s} ({n})").chars().take(31).collect();
                if !fixed
                    .iter()
                    .any(|f| f.to_lowercase() == cand.to_lowercase())
                {
                    break cand;
                }
                n += 1;
            };
            fixed[i] = alt.clone();
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!(
                    "sheet names must be unique (ignoring case); '{s}' repeats sheets[{j}] '{}'",
                    sheets[j]
                ),
            )
            .at(format!("sheets[{i}]"))
            .with_option(FixOption::call(
                format!("Use '{alt}'"),
                json!({"tool": "create", "sheets": fixed}),
            )));
        }
    }
    Ok(())
}

/// Parts of a blank workbook, in zip order.
pub fn blank_parts(sheets: &[&str], created: Option<&str>) -> Result<Vec<(String, String)>> {
    let default = ["Sheet1"];
    let sheets: &[&str] = if sheets.is_empty() { &default } else { sheets };
    validate_sheet_names(sheets)?;
    if sheets.len() > 255 {
        return Err(Refusal::new(
            RefusalKind::InvalidOp,
            format!("{} sheets requested; create at most 255", sheets.len()),
        ));
    }
    if let Some(c) = created {
        if !valid_w3cdtf(c) {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!("created time '{c}' must be UTC ISO 8601 like 2026-11-20T09:30:00Z"),
            )
            .at("created"));
        }
    }
    let n = sheets.len();
    let mut ct = format!(
        r#"{XML_DECL}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#
    );
    for i in 1..=n {
        ct.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="{CT_WORKSHEET}"/>"#
        ));
    }
    ct.push_str(r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/><Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/><Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/></Types>"#);

    let root_rels = format!(
        r#"{XML_DECL}<Relationships xmlns="{NS_PKG_REL}"><Relationship Id="rId1" Type="{NS_REL}/officeDocument" Target="xl/workbook.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/><Relationship Id="rId3" Type="{NS_REL}/extended-properties" Target="docProps/app.xml"/></Relationships>"#
    );

    let mut app = String::from(
        r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><Application>Lumeo Office</Application><DocSecurity>0</DocSecurity><ScaleCrop>false</ScaleCrop>"#,
    );
    app.push_str(&format!(
        r#"<HeadingPairs><vt:vector size="2" baseType="variant"><vt:variant><vt:lpstr>Worksheets</vt:lpstr></vt:variant><vt:variant><vt:i4>{n}</vt:i4></vt:variant></vt:vector></HeadingPairs><TitlesOfParts><vt:vector size="{n}" baseType="lpstr">"#
    ));
    for s in sheets {
        app.push_str(&format!("<vt:lpstr>{}</vt:lpstr>", esc_text(s)));
    }
    app.push_str("</vt:vector></TitlesOfParts><LinksUpToDate>false</LinksUpToDate><SharedDoc>false</SharedDoc><HyperlinksChanged>false</HyperlinksChanged></Properties>");
    let app = format!("{XML_DECL}{app}");

    let dates = match created {
        Some(c) => format!(
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">{c}</dcterms:created><dcterms:modified xsi:type="dcterms:W3CDTF">{c}</dcterms:modified>"#
        ),
        None => String::new(),
    };
    let core = format!(
        r#"{XML_DECL}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dcterms="http://purl.org/dc/terms/" xmlns:dcmitype="http://purl.org/dc/dcmitype/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">{dates}</cp:coreProperties>"#
    );

    let mut wb = format!(
        r#"{XML_DECL}<workbook xmlns="{NS_MAIN}" xmlns:r="{NS_REL}"><workbookPr/><bookViews><workbookView activeTab="0"/></bookViews><sheets>"#
    );
    for (i, s) in sheets.iter().enumerate() {
        wb.push_str(&format!(
            r#"<sheet name="{}" sheetId="{}" r:id="rId{}"/>"#,
            esc_attr(s),
            i + 1,
            i + 1
        ));
    }
    wb.push_str(r#"</sheets><calcPr calcId="191029"/></workbook>"#);

    let mut wb_rels = format!(r#"{XML_DECL}<Relationships xmlns="{NS_PKG_REL}">"#);
    for i in 1..=n {
        wb_rels.push_str(&format!(
            r#"<Relationship Id="rId{i}" Type="{NS_REL}/worksheet" Target="worksheets/sheet{i}.xml"/>"#
        ));
    }
    wb_rels.push_str(&format!(
        r#"<Relationship Id="rId{}" Type="{NS_REL}/styles" Target="styles.xml"/></Relationships>"#,
        n + 1
    ));

    let mut parts = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), root_rels),
        ("docProps/app.xml".to_string(), app),
        ("docProps/core.xml".to_string(), core),
        ("xl/workbook.xml".to_string(), wb),
        ("xl/_rels/workbook.xml.rels".to_string(), wb_rels),
        ("xl/styles.xml".to_string(), styles_xml()),
    ];
    for i in 1..=n {
        parts.push((
            format!("xl/worksheets/sheet{i}.xml"),
            blank_sheet_xml(i == 1),
        ));
    }
    Ok(parts)
}

/// Bytes of a blank workbook (deterministic for the same arguments).
pub fn blank_workbook_bytes(sheets: &[&str], created: Option<&str>) -> Result<Vec<u8>> {
    let parts = blank_parts(sheets, created)?;
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default());
    let internal = |e: zip::result::ZipError| Refusal::new(RefusalKind::Internal, e.to_string());
    for (name, body) in parts {
        w.start_file(name.as_str(), opts).map_err(internal)?;
        w.write_all(body.as_bytes())?;
    }
    Ok(w.finish().map_err(internal)?.into_inner())
}

impl XlsxEngine {
    /// A new, empty workbook with these sheets (in order; empty = one
    /// "Sheet1"). Opened through the same intake as any file.
    pub fn new_blank(sheets: &[&str]) -> Result<XlsxEngine> {
        Self::new_blank_with(sheets, None)
    }

    /// Like [`XlsxEngine::new_blank`], recording `created` (UTC ISO 8601) as
    /// the creation and modification time in docProps/core.xml.
    pub fn new_blank_with(sheets: &[&str], created: Option<&str>) -> Result<XlsxEngine> {
        let bytes = blank_workbook_bytes(sheets, created)?;
        XlsxEngine::from_package(Package::open_bytes(bytes)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumeo_core::FormatEngine;

    #[test]
    fn blank_is_deterministic_and_verifies() {
        let a = blank_workbook_bytes(&["Summary", "Data"], None).unwrap();
        let b = blank_workbook_bytes(&["Summary", "Data"], None).unwrap();
        assert_eq!(a, b);
        let e = XlsxEngine::new_blank(&["Summary", "Data"]).unwrap();
        assert_eq!(e.workbook().sheet_names(), vec!["Summary", "Data"]);
        let mut checks = lumeo_core::agent::core_checks(e.package());
        checks.extend(e.verify().unwrap());
        for c in &checks {
            assert_ne!(c.status, lumeo_core::CheckStatus::Fail, "{c:?}");
        }
        assert_eq!(
            e.workbook().styles.xf_numfmt,
            vec![0, 0, 3, 4, 164, 165, 9, 10, 166]
        );
    }

    #[test]
    fn blank_refuses_bad_names() {
        let r = blank_workbook_bytes(&["A", "a"], None).unwrap_err();
        assert_eq!(r.kind, RefusalKind::InvalidOp);
        assert!(!r.options.is_empty());
        let r = blank_workbook_bytes(&["x/y"], None).unwrap_err();
        assert!(r.why.contains("'/'"), "{}", r.why);
        assert!(blank_workbook_bytes(&[], Some("yesterday")).is_err());
        let ok = blank_workbook_bytes(&[], Some("2026-11-20T09:30:00Z")).unwrap();
        let e = XlsxEngine::from_package(Package::open_bytes(ok).unwrap()).unwrap();
        assert_eq!(e.workbook().sheet_names(), vec!["Sheet1"]);
        let core = e.package().part_str("docProps/core.xml").unwrap();
        assert!(core.contains("2026-11-20T09:30:00Z"));
    }
}
