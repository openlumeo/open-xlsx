//! Reading formula cells the file has no saved value for, through the facade
//! (xlsx engine + IronCalc). The workbooks are generated here; one test uses
//! the MIT eval fixture the gap was found on.

#![cfg(feature = "xlsx")]
use lumeo_office::{commit, open, open_bytes, Limits, Session};
use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A workbook from (sheet name, rows XML) pairs. `workbook_pr` goes into
/// `<workbookPr .../>`.
fn book(sheets: &[(&str, &str)], workbook_pr: &str) -> Vec<u8> {
    let mut types = String::new();
    let mut rels = String::new();
    let mut list = String::new();
    let mut parts: Vec<(String, String)> = vec![];
    for (i, (name, rows)) in sheets.iter().enumerate() {
        let k = i + 1;
        types.push_str(&format!(r#"<Override PartName="/xl/worksheets/sheet{k}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#));
        rels.push_str(&format!(
            r#"<Relationship Id="rId{k}" Type="{R}/worksheet" Target="worksheets/sheet{k}.xml"/>"#
        ));
        list.push_str(&format!(
            r#"<sheet name="{name}" sheetId="{k}" r:id="rId{k}"/>"#
        ));
        parts.push((
            format!("xl/worksheets/sheet{k}.xml"),
            format!(r#"<worksheet xmlns="{NS}"><sheetData>{rows}</sheetData></worksheet>"#),
        ));
    }
    parts.push(("[Content_Types].xml".into(), format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>{types}</Types>"#)));
    parts.push(("_rels/.rels".into(), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{R}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)));
    parts.push(("xl/workbook.xml".into(), format!(r#"<workbook xmlns="{NS}" xmlns:r="{R}"><workbookPr {workbook_pr}/><sheets>{list}</sheets></workbook>"#)));
    parts.push(("xl/_rels/workbook.xml.rels".into(), format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#)));
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, text) in parts {
        w.start_file(name.as_str(), opts).unwrap();
        w.write_all(text.as_bytes()).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// Calc: inputs in A, formulas in B. Only B8 and B9 have a saved value.
const CALC: &str = r#"<row r="1"><c r="A1"><v>10</v></c><c r="B1"><f>A1*2</f></c><c r="C1" t="e"><v>#N/A</v></c></row>
<row r="2"><c r="A2"><v>5</v></c><c r="B2"><f>SUM(#REF!,1)</f><v/></c></row>
<row r="3"><c r="B3"><f>#VALUE!</f></c></row>
<row r="4"><c r="B4"><f>"see #REF! in the guide"</f></c></row>
<row r="5"><c r="B5"><f>IFERROR(#REF!,0)</f></c></row>
<row r="6"><c r="B6"><f>FILTERXML("&lt;a&gt;1&lt;/a&gt;","//a")</f></c></row>
<row r="7"><c r="B7"><f>B6+1</f></c></row>
<row r="8"><c r="B8"><f>A1+A2</f><v>15</v></c></row>
<row r="9"><c r="B9" t="e"><f>A1/0</f><v>#DIV/0!</v></c></row>
<row r="10"><c r="B10"><f>A2/0</f></c></row>"#;

fn calc_book() -> Vec<u8> {
    book(
        &[
            ("Calc", CALC),
            (
                "Other",
                r#"<row r="1"><c r="A1"><f>Calc!B1+1</f></c></row>"#,
            ),
        ],
        "",
    )
}

fn cell<'a>(v: &'a Value, addr: &str) -> &'a Value {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["cells"].as_array().unwrap())
        .find(|c| c["addr"] == addr)
        .unwrap_or_else(|| panic!("no cell {addr} in {v}"))
}

fn read(s: &Session, target: &str) -> Value {
    s.engine()
        .read(target, 0, 0)
        .unwrap_or_else(|r| panic!("{target}: {r}"))
}

#[test]
fn formulas_without_a_saved_value_are_read_as_computed() {
    let bytes = calc_book();
    let s = open_bytes(bytes.clone(), "xlsx").unwrap();
    let v = read(&s, "Calc");
    assert_eq!(
        cell(&v, "B1"),
        &json!({"addr": "B1", "value": 20, "type": "number", "formula": "=A1*2", "computed": true})
    );
    assert_eq!(cell(&v, "B2")["value"], json!({"error": "#REF!"}));
    assert_eq!(cell(&v, "B2")["type"], "error");
    assert_eq!(cell(&v, "B2")["computed"], true);
    assert_eq!(cell(&v, "B3")["value"], json!({"error": "#VALUE!"}));
    // text that mentions an error is text
    assert_eq!(cell(&v, "B4")["value"], "see #REF! in the guide");
    assert!(cell(&v, "B4").get("formula_error").is_none());
    // the formula holds a broken reference although it evaluates to 0
    assert_eq!(cell(&v, "B5")["value"], 0);
    assert_eq!(cell(&v, "B5")["formula_error"], "#REF!");
    // IronCalc cannot evaluate FILTERXML: said so, never shown as empty
    assert_eq!(
        cell(&v, "B6"),
        &json!({"addr": "B6", "value": null, "type": "unknown",
                "formula": "=FILTERXML(\"<a>1</a>\",\"//a\")", "uncomputed": "IronCalc has no FILTERXML"})
    );
    assert_eq!(
        cell(&v, "B7")["uncomputed"],
        "depends on a cell that could not be computed"
    );
    // saved values are shown as saved
    assert_eq!(cell(&v, "B8")["value"], 15);
    assert!(cell(&v, "B8").get("computed").is_none());
    assert!(cell(&v, "B9").get("computed").is_none());
    assert_eq!(cell(&v, "B10")["value"], json!({"error": "#DIV/0!"}));
    assert_eq!(cell(&v, "B10")["computed"], true);
    assert_eq!(cell(&read(&s, "Other"), "A1")["value"], 21);
    assert!(v.get("calc_note").is_none());

    // reading wrote nothing
    assert!(!s.engine().package().is_dirty());
    assert_eq!(s.engine().to_bytes().unwrap(), bytes);
    assert_eq!(s.revision(), open_bytes(bytes, "xlsx").unwrap().revision());
}

#[test]
fn errors_target_reports_saved_computed_and_formula_errors() {
    let s = open_bytes(calc_book(), "xlsx").unwrap();
    let v = read(&s, "errors");
    assert_eq!(
        v["errors"],
        json!([
            {"addr": "Calc!C1", "error": "#N/A", "from": "cached"},
            {"addr": "Calc!B2", "error": "#REF!", "from": "computed", "formula": "=SUM(#REF!,1)"},
            {"addr": "Calc!B3", "error": "#VALUE!", "from": "computed", "formula": "=#VALUE!"},
            {"addr": "Calc!B5", "error": "#REF!", "from": "formula", "formula": "=IFERROR(#REF!,0)", "value": 0},
            {"addr": "Calc!B9", "error": "#DIV/0!", "from": "cached", "formula": "=A1/0"},
            {"addr": "Calc!B10", "error": "#DIV/0!", "from": "computed", "formula": "=A2/0"},
        ]),
        "{v}"
    );
    assert_eq!(read(&s, "errors:Other")["count"], 0);
}

#[test]
fn the_eval_fixture_reports_all_four_error_cells() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/paper-evals/formula-error-review--monthly-close.xlsx");
    let before = std::fs::read(&path).unwrap();
    let s = open(&path, Limits::default()).unwrap();
    let v = read(&s, "errors");
    let got: Vec<(&str, &str, &str)> = v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["addr"].as_str().unwrap(),
                e["error"].as_str().unwrap(),
                e["from"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("Close!B2", "#DIV/0!", "cached"),
            ("Close!B3", "#REF!", "computed"),
            ("Close!B4", "#SPILL!", "cached"),
            ("Close!B5", "#VALUE!", "computed"),
        ]
    );
    let sheet = read(&s, "Close");
    assert_eq!(cell(&sheet, "B3")["value"], json!({"error": "#REF!"}));
    assert_eq!(cell(&sheet, "B7")["value"], 2);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "the file is untouched"
    );
}

#[test]
fn a_workbook_ironcalc_cannot_be_trusted_on_says_so_and_keeps_formula_errors() {
    // 1904 date system: IronCalc's serials would be off, so nothing is shown as computed
    let s = open_bytes(
        book(
            &[(
                "S",
                r#"<row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>A1+1</f></c><c r="C1"><f>#REF!+1</f></c></row>"#,
            )],
            r#"date1904="1""#,
        ),
        "xlsx",
    )
    .unwrap();
    let v = read(&s, "S");
    assert_eq!(cell(&v, "B1")["value"], Value::Null);
    assert_eq!(cell(&v, "B1")["type"], "unknown");
    assert_eq!(cell(&v, "B1")["uncomputed"], "workbook not recalculated");
    assert!(v["calc_note"].as_str().unwrap().contains("1904"), "{v}");
    // the literal error token is reported although nothing was computed
    assert_eq!(cell(&v, "C1")["formula_error"], "#REF!");
    let e = read(&s, "errors");
    assert_eq!(e["errors"][0]["addr"], "S!C1");
    assert_eq!(e["errors"][0]["from"], "formula");
    assert!(e["calc_note"].as_str().unwrap().contains("1904"));
}

#[test]
fn after_a_commit_reads_show_filled_values_and_what_was_left() {
    let mut s = open_bytes(calc_book(), "xlsx").unwrap();
    let receipt = commit(
        &mut s,
        &[json!({"op": "set", "target": "Calc!A1", "value": 20})],
        None,
    )
    .unwrap();
    assert!(
        receipt
            .warnings
            .iter()
            .any(|w| w.starts_with("recalculated") && w.contains("IronCalc")),
        "{:?}",
        receipt.warnings
    );
    let v = read(&s, "Calc");
    // dependents of the edit were recalculated and saved into the file
    assert_eq!(cell(&v, "B1")["value"], 40);
    assert!(cell(&v, "B1").get("computed").is_none());
    assert_eq!(cell(&v, "B8")["value"], 25);
    // untouched formulas still have no saved value: computed on read
    assert_eq!(cell(&v, "B10")["computed"], true);
    assert_eq!(cell(&v, "B6")["uncomputed"], "IronCalc has no FILTERXML");
    assert_eq!(cell(&read(&s, "Other"), "A1")["value"], 41);
}
