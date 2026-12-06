//! Build the in-memory copy of the package that is handed to IronCalc.
//!
//! The copy exists only to work around IronCalc import quirks; it is never
//! written anywhere and never returned to callers. Each change is neutral for
//! formula results:
//!
//! - Formula cells without a `t` attribute get the spec default `t="n"`. When
//!   such a cell also lacks `<v>` (what editors that blank cached values leave
//!   behind), IronCalc otherwise reads it as an unknown "empty" type and
//!   prints a line to **stdout** per cell, which would corrupt a stdio
//!   protocol such as MCP. The value is recomputed anyway.
//! - Comment relationships are dropped from worksheet `.rels`. IronCalc
//!   resolves comment targets by overwriting their first two characters, so an
//!   absolute target (`/xl/comments/comment1.xml`) makes the whole load fail.
//!   Comments never affect values.
//! - A minimal `xl/styles.xml` is added when the package has none, because
//!   IronCalc requires that exact part.

use crate::cached::CachedBook;
use lumeo_core::rels;
use lumeo_core::xml::escape_attr;
use lumeo_core::{Package, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

const MIN_STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="1"><font><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;

pub(crate) fn compute_copy(pkg: &Package, book: &CachedBook, original: &[u8]) -> Result<Vec<u8>> {
    let mut copy = pkg.clone();
    for sheet in &book.sheets {
        let Some(part) = sheet.part.as_deref() else {
            continue;
        };
        if !sheet.is_worksheet || !copy.has_part(part) {
            continue;
        }
        let xml = copy.part_str(part)?;
        if let Some(fixed) = type_untyped_formula_cells(&xml) {
            copy.set_part(part, fixed.into_bytes())?;
        }
        let rels_part = rels::rels_part_for(part);
        if copy.has_part(&rels_part) {
            let list = rels::relationships(&copy, part)?;
            if list.iter().any(|r| r.short_type() == "comments") {
                let kept: Vec<_> = list
                    .iter()
                    .filter(|r| r.short_type() != "comments")
                    .collect();
                let mut out = String::from(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
                );
                for r in kept {
                    out.push_str(&format!(
                        r#"<Relationship Id="{}" Type="{}" Target="{}"{}/>"#,
                        escape_attr(&r.id),
                        escape_attr(&r.rel_type),
                        escape_attr(&r.target),
                        if r.external {
                            r#" TargetMode="External""#
                        } else {
                            ""
                        }
                    ));
                }
                out.push_str("</Relationships>");
                copy.set_part(&rels_part, out.into_bytes())?;
            }
        }
    }
    if !copy.has_part("xl/styles.xml") {
        copy.add_part("xl/styles.xml", MIN_STYLES.as_bytes().to_vec())?;
    }
    if !copy.is_dirty() {
        return Ok(original.to_vec());
    }
    copy.to_bytes()
}

/// Insert ` t="n"` (the spec default) into `<c>` start tags that hold an `<f>`
/// but no `t` attribute. Returns None when nothing needs changing.
fn type_untyped_formula_cells(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut inserts: Vec<usize> = vec![];
    // (offset of the start tag's '>', has t, saw f)
    let mut cur: Option<(usize, bool, bool)> = None;
    loop {
        let before = reader.buffer_position() as usize;
        let ev = match reader.read_event() {
            Ok(ev) => ev,
            Err(_) => return None, // leave malformed XML for IronCalc to report
        };
        let after = reader.buffer_position() as usize;
        match ev {
            Event::Start(e) if e.local_name().as_ref() == "c" => {
                let has_t = e.attributes().flatten().any(|a| a.key.as_ref() == "t");
                // The tag ends with '>' at after-1; find it from the end of the event.
                let gt = xml[before..after].rfind('>').map(|i| before + i)?;
                cur = Some((gt, has_t, false));
            }
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "f" => {
                if let Some(c) = cur.as_mut() {
                    c.2 = true;
                }
            }
            Event::End(e) if e.local_name().as_ref() == "c" => {
                if let Some((gt, has_t, f)) = cur.take() {
                    if f && !has_t {
                        inserts.push(gt);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if inserts.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(xml.len() + inserts.len() * 6);
    let mut last = 0;
    for at in inserts {
        out.push_str(&xml[last..at]);
        out.push_str(r#" t="n""#);
        last = at;
    }
    out.push_str(&xml[last..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_only_untyped_formula_cells() {
        let xml = r#"<sheetData><row r="1"><c r="A1"><f>1+1</f></c><c r="B1" s="2"><f>2</f><v>2</v></c><c r="C1" t="str"><f>"a"</f></c><c r="D1" s="1"></c><c r="E1"/></row></sheetData>"#;
        let out = type_untyped_formula_cells(xml).unwrap();
        assert_eq!(
            out,
            r#"<sheetData><row r="1"><c r="A1" t="n"><f>1+1</f></c><c r="B1" s="2" t="n"><f>2</f><v>2</v></c><c r="C1" t="str"><f>"a"</f></c><c r="D1" s="1"></c><c r="E1"/></row></sheetData>"#
        );
        assert!(type_untyped_formula_cells("<c r=\"A1\"><v>1</v></c>").is_none());
    }
}
