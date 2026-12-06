//! Minimal valid packages per format, used to instantiate an engine when only
//! its op schema is wanted (`lumeo-xlsx schema xlsx`).

use lumeo_core::{Refusal, RefusalKind, Result};
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

const XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CT: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
const OD: &str = "application/vnd.openxmlformats-officedocument";

fn rels(entries: &[(&str, &str, &str)]) -> String {
    let mut s = format!(r#"{XML}<Relationships xmlns="{PKG_REL}">"#);
    for (id, ty, target) in entries {
        s.push_str(&format!(
            r#"<Relationship Id="{id}" Type="{REL}/{ty}" Target="{target}"/>"#
        ));
    }
    s.push_str("</Relationships>");
    s
}

fn content_types(overrides: &[(&str, &str)]) -> String {
    let mut s = format!(
        r#"{XML}<Types xmlns="{CT}"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#
    );
    for (part, ty) in overrides {
        s.push_str(&format!(
            r#"<Override PartName="/{part}" ContentType="{OD}.{ty}"/>"#
        ));
    }
    s.push_str("</Types>");
    s
}

fn parts_for(ext: &str) -> Option<Vec<(String, String)>> {
    let p = |a: &str, b: String| (a.to_string(), b);
    Some(match ext {
        "xlsx" | "xlsm" => vec![
            p(
                "[Content_Types].xml",
                content_types(&[
                    ("xl/workbook.xml", "spreadsheetml.sheet.main+xml"),
                    ("xl/worksheets/sheet1.xml", "spreadsheetml.worksheet+xml"),
                ]),
            ),
            p(
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            p(
                "xl/workbook.xml",
                format!(
                    r#"{XML}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{REL}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                ),
            ),
            p(
                "xl/_rels/workbook.xml.rels",
                rels(&[("rId1", "worksheet", "worksheets/sheet1.xml")]),
            ),
            p(
                "xl/worksheets/sheet1.xml",
                format!(
                    r#"{XML}<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#
                ),
            ),
        ],
        "docx" | "docm" => vec![
            p(
                "[Content_Types].xml",
                content_types(&[("word/document.xml", "wordprocessingml.document.main+xml")]),
            ),
            p(
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "word/document.xml")]),
            ),
            p(
                "word/document.xml",
                format!(
                    r#"{XML}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#
                ),
            ),
        ],
        "pptx" | "pptm" => vec![
            p(
                "[Content_Types].xml",
                content_types(&[(
                    "ppt/presentation.xml",
                    "presentationml.presentation.main+xml",
                )]),
            ),
            p(
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "ppt/presentation.xml")]),
            ),
            p(
                "ppt/presentation.xml",
                format!(
                    r#"{XML}<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#
                ),
            ),
        ],
        _ => return None,
    })
}

/// Zip `(part name, xml)` pairs into a package; the same parts always give
/// the same bytes (no clock in the archive).
pub fn zip_parts(parts: Vec<(String, String)>) -> Result<Vec<u8>> {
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

/// Bytes of a minimal valid package for `ext`.
pub fn blank_package(ext: &str) -> Result<Vec<u8>> {
    let parts = parts_for(ext).ok_or_else(|| {
        Refusal::new(
            RefusalKind::UnsupportedStructure,
            format!("no blank template for '{ext}'"),
        )
    })?;
    zip_parts(parts)
}
