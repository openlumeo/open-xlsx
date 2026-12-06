//! Reads the workbook straight from the package: sheet list, shared strings,
//! and every formula cell with the value Excel (or whoever saved it) cached.
//!
//! This is deliberately independent of IronCalc so `certify` compares two
//! separate readings of the file.

use crate::value::CalcValue;
use lumeo_core::rels;
use lumeo_core::{Package, Refusal, RefusalKind, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone)]
pub(crate) struct SheetInfo {
    pub name: String,
    /// Part name of the worksheet XML, e.g. `xl/worksheets/sheet1.xml`.
    pub part: Option<String>,
    /// False for chartsheets, dialog sheets and macro sheets.
    pub is_worksheet: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FormulaCell {
    pub sheet: String,
    /// A1 reference, e.g. `B7`.
    pub cell: String,
    /// 1-based.
    pub row: i32,
    /// 1-based.
    pub col: i32,
    /// Formula text as written (for shared-formula children: the master's text).
    pub formula: String,
    /// `t` attribute of `<f>`: "normal", "shared", "array" or "dataTable".
    pub kind: String,
    /// Value cached in `<v>` (or `<is>`), None when absent or blank.
    pub cached: Option<CalcValue>,
}

impl FormulaCell {
    pub fn key(&self) -> String {
        format!("{}!{}", self.sheet, self.cell)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CachedBook {
    pub sheets: Vec<SheetInfo>,
    /// Uppercased defined names (for lookups).
    pub defined_names: BTreeSet<String>,
    pub date1904: bool,
    pub formulas: Vec<FormulaCell>,
    pub warnings: Vec<String>,
}

const MAIN_DOC_SUFFIX: &str = "officeDocument";

pub(crate) fn read(pkg: &Package) -> Result<CachedBook> {
    let root = rels::relationships(pkg, "")?;
    let wb_part = root
        .iter()
        .find(|r| r.short_type() == MAIN_DOC_SUFFIX && !r.external)
        .and_then(|r| r.target_part.clone())
        .or_else(|| {
            pkg.has_part("xl/workbook.xml")
                .then(|| "xl/workbook.xml".to_string())
        })
        .ok_or_else(|| {
            Refusal::new(
                RefusalKind::MissingPart,
                "this package has no workbook part, so it is not an Excel workbook",
            )
            .at("_rels/.rels")
        })?;
    if !pkg.has_part(&wb_part) {
        return Err(Refusal::new(
            RefusalKind::MissingPart,
            "the package points at a workbook part that does not exist",
        )
        .at(wb_part));
    }
    let wb_rels = rels::relationships(pkg, &wb_part)?;
    let rel_targets: HashMap<String, (String, Option<String>)> = wb_rels
        .iter()
        .map(|r| {
            (
                r.id.clone(),
                (r.short_type().to_string(), r.target_part.clone()),
            )
        })
        .collect();

    let mut book = CachedBook::default();
    let wb_xml = pkg.part_str(&wb_part)?;
    parse_workbook(&wb_xml, &rel_targets, &mut book).map_err(|r| r.at(wb_part.clone()))?;

    let sst = match wb_rels
        .iter()
        .find(|r| r.short_type() == "sharedStrings" && !r.external)
        .and_then(|r| r.target_part.clone())
    {
        Some(part) if pkg.has_part(&part) => {
            let xml = pkg.part_str(&part)?;
            parse_shared_strings(&xml).map_err(|r| r.at(part))?
        }
        _ => vec![],
    };

    let sheets = book.sheets.clone();
    for sheet in &sheets {
        let Some(part) = sheet.part.as_deref() else {
            continue;
        };
        if !sheet.is_worksheet || !pkg.has_part(part) {
            continue;
        }
        let xml = pkg.part_str(part)?;
        parse_sheet(&xml, &sheet.name, &sst, &mut book).map_err(|r| r.at(part.to_string()))?;
    }
    Ok(book)
}

fn xml_err(e: impl std::fmt::Display) -> Refusal {
    Refusal::new(RefusalKind::InvalidXml, format!("could not parse XML: {e}"))
}

/// Unprefixed attribute `name`.
#[allow(deprecated)]
fn attr(e: &BytesStart, name: &str) -> Result<Option<String>> {
    for a in e.attributes() {
        let a = a.map_err(xml_err)?;
        if a.key.as_ref() == name {
            return Ok(Some(a.unescape_value().map_err(xml_err)?.to_string()));
        }
    }
    Ok(None)
}

/// The relationship id attribute (`r:id`, whatever the prefix is).
#[allow(deprecated)]
fn rel_id_attr(e: &BytesStart) -> Result<Option<String>> {
    for a in e.attributes() {
        let a = a.map_err(xml_err)?;
        if a.key.as_ref().contains(':') && a.key.local_name().as_ref() == "id" {
            return Ok(Some(a.unescape_value().map_err(xml_err)?.to_string()));
        }
    }
    Ok(None)
}

fn parse_workbook(
    xml: &str,
    rel_targets: &HashMap<String, (String, Option<String>)>,
    book: &mut CachedBook,
) -> Result<()> {
    let mut reader = Reader::from_str(xml);
    let mut saw_root = false;
    loop {
        match reader.read_event().map_err(xml_err)? {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                "workbook" => saw_root = true,
                "sheet" => {
                    let name = attr(&e, "name")?.unwrap_or_default();
                    let rid = rel_id_attr(&e)?;
                    let (kind, part) = rid
                        .and_then(|id| rel_targets.get(&id).cloned())
                        .unwrap_or_else(|| ("missing".to_string(), None));
                    if part.is_none() {
                        book.warnings.push(format!(
                            "sheet '{name}' has no resolvable relationship; its formulas were not read"
                        ));
                    }
                    book.sheets.push(SheetInfo {
                        name,
                        is_worksheet: kind == "worksheet",
                        part,
                    });
                }
                "definedName" => {
                    if let Some(n) = attr(&e, "name")? {
                        book.defined_names.insert(n.to_ascii_uppercase());
                    }
                }
                "workbookPr" => {
                    if let Some(v) = attr(&e, "date1904")? {
                        book.date1904 = v == "1" || v.eq_ignore_ascii_case("true");
                    }
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    if !saw_root {
        return Err(Refusal::new(
            RefusalKind::UnsupportedStructure,
            "this package is not an Excel workbook (its main part has no <workbook> element); \
             only .xlsx/.xlsm files can be recalculated",
        ));
    }
    Ok(())
}

/// Collect text until the end of the element named `end` (local name).
/// Skips phonetic runs (`rPh`) which are not part of the cell text.
fn read_text(reader: &mut Reader<&[u8]>, end: &str) -> Result<String> {
    let mut out = String::new();
    let mut skip_depth = 0usize;
    loop {
        match reader.read_event().map_err(xml_err)? {
            Event::Start(e) => {
                if e.local_name().as_ref() == "rPh" || skip_depth > 0 {
                    skip_depth += 1;
                }
            }
            Event::End(e) => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if e.local_name().as_ref() == end {
                    break;
                }
            }
            Event::Text(t) if skip_depth == 0 => out.push_str(&t.xml10_content()),
            Event::CData(t) if skip_depth == 0 => out.push_str(&t),
            Event::GeneralRef(r) if skip_depth == 0 => {
                if let Some(c) = r.resolve_char_ref().map_err(xml_err)? {
                    out.push(c);
                } else {
                    match &*r {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        other => {
                            return Err(Refusal::new(
                                RefusalKind::InvalidXml,
                                format!("unknown entity reference &{other};"),
                            ))
                        }
                    }
                }
            }
            Event::Eof => {
                return Err(Refusal::new(
                    RefusalKind::InvalidXml,
                    format!("unexpected end of part inside <{end}>"),
                ))
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Text of an `<si>`/`<is>` element: concatenation of `<t>` (skipping `<rPh>`).
fn read_rich_text(reader: &mut Reader<&[u8]>, end: &str) -> Result<String> {
    let mut out = String::new();
    let mut in_rph = 0usize;
    loop {
        match reader.read_event().map_err(xml_err)? {
            Event::Start(e) => match e.local_name().as_ref() {
                "rPh" => in_rph += 1,
                "t" if in_rph == 0 => out.push_str(&read_text(reader, "t")?),
                _ => {}
            },
            Event::End(e) => {
                let n = e.local_name();
                if n.as_ref() == "rPh" {
                    in_rph = in_rph.saturating_sub(1);
                } else if n.as_ref() == end {
                    break;
                }
            }
            Event::Eof => {
                return Err(Refusal::new(
                    RefusalKind::InvalidXml,
                    format!("unexpected end of part inside <{end}>"),
                ))
            }
            _ => {}
        }
    }
    Ok(decode_ooxml_escapes(&out))
}

/// Decode `_xHHHH_` escapes used by OOXML for characters XML can't carry.
pub(crate) fn decode_ooxml_escapes(s: &str) -> String {
    if !s.contains("_x") {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if i + 7 <= b.len()
            && &b[i..i + 2] == b"_x"
            && b[i + 6] == b'_'
            && b[i + 2..i + 6].iter().all(|c| c.is_ascii_hexdigit())
        {
            let code = u32::from_str_radix(&s[i + 2..i + 6], 16).unwrap_or(0xFFFD);
            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
            i += 7;
            continue;
        }
        let ch = s[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_shared_strings(xml: &str) -> Result<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut out = vec![];
    loop {
        match reader.read_event().map_err(xml_err)? {
            Event::Start(e) if e.local_name().as_ref() == "si" => {
                out.push(read_rich_text(&mut reader, "si")?);
            }
            Event::Empty(e) if e.local_name().as_ref() == "si" => out.push(String::new()),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

/// Parse "B7" into (row 7, col 2). Absolute markers are tolerated.
pub(crate) fn parse_a1(s: &str) -> Option<(i32, i32)> {
    let s = s.replace('$', "");
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let (letters, digits) = s.split_at(split);
    if letters.is_empty() || letters.len() > 3 || !letters.chars().all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    let mut col: i32 = 0;
    for c in letters.chars() {
        col = col * 26 + (c.to_ascii_uppercase() as i32 - 'A' as i32 + 1);
    }
    let row: i32 = digits.parse().ok()?;
    if !(1..=1_048_576).contains(&row) || !(1..=16_384).contains(&col) {
        return None;
    }
    Some((row, col))
}

pub(crate) fn col_letters(mut col: i32) -> String {
    let mut s = Vec::new();
    while col > 0 {
        let rem = (col - 1) % 26;
        s.push(b'A' + rem as u8);
        col = (col - 1) / 26;
    }
    s.reverse();
    String::from_utf8(s).expect("ascii")
}

pub(crate) fn a1(row: i32, col: i32) -> String {
    format!("{}{}", col_letters(col), row)
}

#[derive(Default)]
struct CellAcc {
    row: i32,
    col: i32,
    t: String,
    has_f: bool,
    f_text: String,
    f_kind: String,
    f_si: Option<String>,
    v: Option<String>,
    inline: Option<String>,
}

fn parse_sheet(xml: &str, sheet: &str, sst: &[String], book: &mut CachedBook) -> Result<()> {
    let mut reader = Reader::from_str(xml);
    let mut shared_masters: HashMap<String, String> = HashMap::new();
    let mut cur_row: i32 = 0;
    let mut last_col: i32 = 0;
    let mut cell: Option<CellAcc> = None;
    loop {
        let ev = reader.read_event().map_err(xml_err)?;
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let is_empty = matches!(ev, Event::Empty(_));
                match e.local_name().as_ref() {
                    "row" => {
                        cur_row = match attr(e, "r")?.and_then(|r| r.parse().ok()) {
                            Some(r) => r,
                            None => cur_row + 1,
                        };
                        last_col = 0;
                    }
                    "c" => {
                        let (row, col) = match attr(e, "r")?.as_deref().and_then(parse_a1) {
                            Some(rc) => rc,
                            None => (cur_row.max(1), last_col + 1),
                        };
                        last_col = col;
                        if !is_empty {
                            cell = Some(CellAcc {
                                row,
                                col,
                                t: attr(e, "t")?.unwrap_or_else(|| "n".to_string()),
                                ..Default::default()
                            });
                        }
                    }
                    "f" => {
                        if let Some(c) = cell.as_mut() {
                            c.has_f = true;
                            c.f_kind = attr(e, "t")?.unwrap_or_else(|| "normal".to_string());
                            c.f_si = attr(e, "si")?;
                            if !is_empty {
                                c.f_text = read_text(&mut reader, "f")?;
                            }
                        }
                    }
                    "v" => {
                        if let Some(c) = cell.as_mut() {
                            c.v = Some(if is_empty {
                                String::new()
                            } else {
                                read_text(&mut reader, "v")?
                            });
                        }
                    }
                    "is" => {
                        if let Some(c) = cell.as_mut() {
                            c.inline = Some(if is_empty {
                                String::new()
                            } else {
                                read_rich_text(&mut reader, "is")?
                            });
                        }
                    }
                    _ => {}
                }
            }
            Event::End(ref e) if e.local_name().as_ref() == "c" => {
                if let Some(c) = cell.take() {
                    finish_cell(c, sheet, sst, &mut shared_masters, book);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(())
}

fn finish_cell(
    c: CellAcc,
    sheet: &str,
    sst: &[String],
    masters: &mut HashMap<String, String>,
    book: &mut CachedBook,
) {
    if !c.has_f {
        return;
    }
    let cell_ref = a1(c.row, c.col);
    let mut formula = c.f_text.clone();
    if c.f_kind == "shared" {
        if let Some(si) = &c.f_si {
            if !formula.is_empty() {
                masters.insert(si.clone(), formula.clone());
            } else if let Some(m) = masters.get(si) {
                formula = m.clone();
            }
        }
    }
    let where_ = format!("{sheet}!{cell_ref}");
    let cached = match c.t.as_str() {
        "s" => match c.v.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(v) => match v.parse::<usize>().ok().and_then(|i| sst.get(i)) {
                Some(s) => Some(CalcValue::Text(s.clone())),
                None => {
                    book.warnings.push(format!(
                        "{where_}: cached shared-string index '{v}' is out of range; treated as no cached value"
                    ));
                    None
                }
            },
        },
        "str" => {
            c.v.as_deref()
                .map(|v| CalcValue::Text(decode_ooxml_escapes(v)))
        }
        "inlineStr" => c
            .inline
            .clone()
            .or_else(|| c.v.clone())
            .map(CalcValue::Text),
        "b" => match c.v.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(v) => Some(CalcValue::Bool(v == "1" || v.eq_ignore_ascii_case("true"))),
        },
        "e" => match c.v.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(v) => Some(CalcValue::Error(v.to_string())),
        },
        "d" => c.v.as_deref().filter(|v| !v.is_empty()).map(|v| {
            book.warnings.push(format!(
                "{where_}: cached value is an ISO date ('{v}'); compared as text"
            ));
            CalcValue::Text(v.to_string())
        }),
        _ => match c.v.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(v) => match v.parse::<f64>() {
                Ok(n) => Some(CalcValue::Number(n)),
                Err(_) => {
                    book.warnings.push(format!(
                        "{where_}: cached number '{v}' is not a number; treated as no cached value"
                    ));
                    None
                }
            },
        },
    };
    book.formulas.push(FormulaCell {
        sheet: sheet.to_string(),
        cell: cell_ref,
        row: c.row,
        col: c.col,
        formula,
        kind: c.f_kind,
        cached,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a1_round_trip() {
        assert_eq!(parse_a1("A1"), Some((1, 1)));
        assert_eq!(parse_a1("$AB$12"), Some((12, 28)));
        assert_eq!(parse_a1("XFD1048576"), Some((1_048_576, 16_384)));
        assert_eq!(parse_a1("XFE1"), None);
        assert_eq!(parse_a1("1A"), None);
        assert_eq!(a1(12, 28), "AB12");
        assert_eq!(a1(1, 16_384), "XFD1");
    }

    #[test]
    fn escapes() {
        assert_eq!(decode_ooxml_escapes("a_x000D_b"), "a\rb");
        assert_eq!(decode_ooxml_escapes("_x00"), "_x00");
    }

    #[test]
    fn sheet_cells() {
        let xml = r#"<worksheet><sheetData>
          <row r="1"><c r="A1"><v>2</v></c><c r="B1"><f>A1*2</f><v>4</v></c></row>
          <row r="2"><c r="A2" t="str"><f t="shared" ref="A2:A3" si="0">"x"&amp;A1</f><v>x2</v></c>
          <c r="B2" t="b"><f>TRUE</f><v>1</v></c><c r="C2" t="e"><f>1/0</f><v>#DIV/0!</v></c>
          <c r="D2"><f>1+1</f><v/></c><c r="E2" t="s"><f>"a"</f><v>0</v></c></row>
          <row r="3"><c r="A3" t="str"><f t="shared" si="0"/><v>x3</v></c></row>
        </sheetData></worksheet>"#;
        let mut book = CachedBook::default();
        parse_sheet(xml, "S", &["hello".to_string()], &mut book).unwrap();
        let got: Vec<_> = book
            .formulas
            .iter()
            .map(|f| (f.key(), f.formula.clone(), f.cached.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("S!B1".into(), "A1*2".into(), Some(CalcValue::Number(4.0))),
                (
                    "S!A2".into(),
                    "\"x\"&A1".into(),
                    Some(CalcValue::Text("x2".into()))
                ),
                ("S!B2".into(), "TRUE".into(), Some(CalcValue::Bool(true))),
                (
                    "S!C2".into(),
                    "1/0".into(),
                    Some(CalcValue::Error("#DIV/0!".into()))
                ),
                ("S!D2".into(), "1+1".into(), None),
                (
                    "S!E2".into(),
                    "\"a\"".into(),
                    Some(CalcValue::Text("hello".into()))
                ),
                (
                    "S!A3".into(),
                    "\"x\"&A1".into(),
                    Some(CalcValue::Text("x3".into()))
                ),
            ]
        );
    }
}
