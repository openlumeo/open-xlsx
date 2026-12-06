//! New workbooks and the authoring ops: add/delete sheets, column widths,
//! frozen panes, number formats, bold fonts, list validation and charts.
//! Every result is reopened by lumeo and, when uv is available, by openpyxl.

mod common;
use common::*;
use lumeo_core::{CheckStatus, Package, RefusalKind, Session};
use lumeo_xlsx::XlsxEngine;
use serde_json::{json, Value};

fn blank_session(sheets: &[&str]) -> Session {
    Session::new(Box::new(XlsxEngine::new_blank(sheets).unwrap()), None)
}

fn bytes(s: &Session) -> Vec<u8> {
    s.engine().to_bytes().unwrap()
}

fn assert_verifies(s: &Session) {
    let v = s.verify().unwrap();
    for c in &v.checks {
        assert_ne!(c.status, CheckStatus::Fail, "{c:?}");
    }
}

fn part(b: &[u8], name: &str) -> String {
    Package::open_bytes(b.to_vec())
        .unwrap()
        .part_str(name)
        .unwrap()
}

/// The ops of the bench task `new-workbook-creation-control`.
fn revenue_ops() -> Vec<Value> {
    serde_json::from_value(json!([
        {"op": "set_range", "target": "Summary!A1:D1", "values": [["Quarter", "Revenue", "Margin", "Gross profit"]]},
        {"op": "set_range", "target": "Summary!A2:C5", "values": [["Q1", 100000, 0.4], ["Q2", 120000, 0.42], ["Q3", 135000, 0.43], ["Q4", 150000, 0.45]]},
        {"op": "set_formula", "target": "Summary!D2", "formula": "=B2*C2"},
        {"op": "set_formula", "target": "Summary!D3", "formula": "=B3*C3"},
        {"op": "set_formula", "target": "Summary!D4", "formula": "=B4*C4"},
        {"op": "set_formula", "target": "Summary!D5", "formula": "=B5*C5"},
        {"op": "set_range", "target": "Summary!A6:B6", "values": [["Scenario", "Base"]]},
        {"op": "set_font", "target": "Summary!A1:D1", "bold": true},
        {"op": "set_number_format", "target": "Summary!B2:B5", "format": "currency0"},
        {"op": "set_number_format", "target": "Summary!D2:D5", "format": "currency0"},
        {"op": "set_number_format", "target": "Summary!C2:C5", "format": "percent"},
        {"op": "set_column_width", "sheet": "Summary", "col": "A", "width": 12},
        {"op": "set_column_width", "sheet": "Summary", "col": "B:D", "width": 14},
        {"op": "freeze_panes", "sheet": "Summary", "cell": "A2"},
        {"op": "add_data_validation", "target": "Summary!B6", "type": "list", "values": ["Base", "Upside", "Downside"]},
        {"op": "add_chart", "sheet": "Summary", "anchor": "F2", "type": "column", "title": "Quarterly revenue",
         "series": [{"values": "Summary!B2:B5", "categories": "Summary!A2:A5", "name": "Summary!B1"}]}
    ]))
    .unwrap()
}

#[test]
fn blank_workbook_reopens_and_passes_openpyxl() {
    let s = blank_session(&["Summary", "Data Inputs"]);
    assert_verifies(&s);
    let b = bytes(&s);
    // reopens under default limits
    let e = XlsxEngine::from_package(Package::open_bytes(b.clone()).unwrap()).unwrap();
    assert_eq!(e.workbook().sheet_names(), vec!["Summary", "Data Inputs"]);
    oracle(&b, json!({"sheetnames": ["Summary", "Data Inputs"]}));
}

#[test]
fn authored_workbook_matches_openpyxl() {
    let mut s = blank_session(&["Summary"]);
    let r = s.commit(&revenue_ops(), None).unwrap();
    assert!(r.items.iter().any(|i| i.what == "chart"));
    assert_verifies(&s);
    let b = bytes(&s);
    let sheet = part(&b, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains(
            r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>"#
        ),
        "{sheet}"
    );
    assert!(sheet.contains(r#"<cols><col min="1" max="1" width="12" customWidth="1"/><col min="2" max="4" width="14" customWidth="1"/></cols>"#), "{sheet}");
    assert!(sheet.contains(r#"<dataValidations count="1"><dataValidation type="list" allowBlank="1" showInputMessage="1" showErrorMessage="1" sqref="B6"><formula1>"Base,Upside,Downside"</formula1></dataValidation></dataValidations>"#), "{sheet}");
    assert!(sheet.contains(r#"<drawing xmlns:r="#), "{sheet}");
    // the blank's preset styles are reused: no new style records
    let styles = part(&b, "xl/styles.xml");
    assert!(styles.contains(r#"<cellXfs count="9">"#), "{styles}");
    let chart = part(&b, "xl/charts/chart1.xml");
    assert!(chart.contains("<c:f>Summary!$B$2:$B$5</c:f>"), "{chart}");
    assert!(!chart.contains("numCache"));
    // reopen
    let e = XlsxEngine::from_package(Package::open_bytes(b.clone()).unwrap()).unwrap();
    assert_eq!(e.workbook().charts.len(), 1);
    assert_eq!(
        e.workbook().charts[0].title.as_deref(),
        Some("Quarterly revenue")
    );
    oracle(
        &b,
        json!({
            "sheetnames": ["Summary"],
            "cells": {
                "Summary!A1": {"value": "Quarter"},
                "Summary!B3": {"value": 120000},
                "Summary!C5": {"value": 0.45},
                "Summary!D2": {"formula": "=B2*C2"},
                "Summary!B6": {"value": "Base"}
            },
            "number_formats": {
                "Summary!B2": "\"$\"#,##0", "Summary!D5": "\"$\"#,##0", "Summary!C3": "0%", "Summary!A2": "General"
            },
            "bold": {"Summary!A1": true, "Summary!D1": true, "Summary!A2": false},
            "column_widths": {"Summary": {"A": 12.0, "B": 14.0}},
            "freeze": {"Summary": "A2"},
            "validations": {"Summary": ["B6"]},
            "validation_formulas": {"Summary": ["\"Base,Upside,Downside\""]},
            "chart_list": {"Summary": [{"type": "barChart", "title": "Quarterly revenue", "anchor": [5, 1], "values": ["Summary!$B$2:$B$5"]}]}
        }),
    );
}

#[test]
fn formats_intern_new_records_on_real_files() {
    // a corpus workbook without the blank's presets gets new records once
    let mut s = session(&corpus("copy-format-extension"));
    let sheet = s.engine().outline(400).unwrap();
    let first = sheet["sheets"][0]["name"]
        .as_str()
        .unwrap_or("Inputs")
        .to_string();
    let t = format!("'{first}'!H40:H41");
    let ops = vec![
        json!({"op": "set_number_format", "target": t, "format": "#,##0.000"}),
        json!({"op": "set_font", "target": t, "bold": true, "italic": true}),
    ];
    let before = part(&bytes(&s), "xl/styles.xml");
    s.commit(&ops, None).unwrap();
    let after = part(&bytes(&s), "xl/styles.xml");
    assert_ne!(before, after);
    assert!(after.contains(r##"formatCode="#,##0.000""##));
    let n = after.len();
    // the same ops again add nothing to the styles part
    s.commit(&ops, None).unwrap();
    assert_eq!(part(&bytes(&s), "xl/styles.xml").len(), n);
    assert_verifies(&s);
    let b = bytes(&s);
    oracle(
        &b,
        json!({
            "number_formats": {format!("'{first}'!H40"): "#,##0.000"},
            "bold": {format!("'{first}'!H41"): true}
        }),
    );
}

#[test]
fn add_and_delete_sheets() {
    let mut s = blank_session(&["Model", "Report"]);
    s.commit(
        &[
            json!({"op": "add_sheet", "name": "Inputs", "after": "Model"}),
            json!({"op": "set", "target": "Inputs!A1", "value": 5}),
            json!({"op": "set_formula", "target": "Report!A1", "formula": "=Inputs!A1*2"}),
            json!({"op": "add_sheet", "name": "Scratch"}),
        ],
        None,
    )
    .unwrap();
    assert_eq!(
        s.engine().outline(300).unwrap()["sheets"]
            .as_array()
            .map(|a| a.len()),
        Some(4)
    );
    let b = bytes(&s);
    let wb = part(&b, "xl/workbook.xml");
    let order: Vec<&str> = ["Model", "Inputs", "Report", "Scratch"].to_vec();
    let pos: Vec<usize> = order
        .iter()
        .map(|n| wb.find(&format!("name=\"{n}\"")).unwrap())
        .collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "{wb}");
    let app = part(&b, "docProps/app.xml");
    assert!(app.contains("<vt:i4>4</vt:i4>"), "{app}");
    assert!(app.contains("<vt:lpstr>Model</vt:lpstr><vt:lpstr>Inputs</vt:lpstr><vt:lpstr>Report</vt:lpstr><vt:lpstr>Scratch</vt:lpstr>"), "{app}");

    // duplicate and bad names are refused with options
    let r = s
        .plan(&[json!({"op": "add_sheet", "name": "inputs"})])
        .unwrap_err();
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert_eq!(r.options[0].ops[0]["name"], "inputs (2)");
    let r = s
        .plan(&[json!({"op": "add_sheet", "name": "a/b"})])
        .unwrap_err();
    assert_eq!(r.options[0].ops[0]["name"], "ab");

    // Inputs is referenced by Report!A1: refused, then allowed with #REF!
    let r = s
        .plan(&[json!({"op": "delete_sheet", "sheet": "Inputs"})])
        .unwrap_err();
    assert_eq!(r.kind, RefusalKind::WouldBreakReferences);
    assert!(r.why.contains("Report!A1"), "{}", r.why);
    assert_eq!(r.options[0].ops[0]["allow_ref_errors"], true);

    // Scratch is unreferenced: deleting it removes its part and content type
    s.commit(&[json!({"op": "delete_sheet", "sheet": "Scratch"})], None)
        .unwrap();
    assert_verifies(&s);
    let b = bytes(&s);
    let p = Package::open_bytes(b.clone()).unwrap();
    assert!(!p.has_part("xl/worksheets/sheet4.xml"));
    assert!(!part(&b, "[Content_Types].xml").contains("sheet4.xml"));
    assert!(!part(&b, "xl/_rels/workbook.xml.rels").contains("sheet4.xml"));
    assert!(part(&b, "docProps/app.xml").contains("<vt:i4>3</vt:i4>"));
    oracle(
        &b,
        json!({"sheetnames": ["Model", "Inputs", "Report"], "cells": {"Report!A1": {"formula": "=Inputs!A1*2"}}}),
    );

    let r = s
        .commit(
            &[json!({"op": "delete_sheet", "sheet": "Inputs", "allow_ref_errors": true})],
            None,
        )
        .unwrap();
    assert!(r
        .items
        .iter()
        .any(|i| i.location == "Report!A1" && i.after == Some(json!("=#REF!*2"))));
    let b = bytes(&s);
    oracle(
        &b,
        json!({"sheetnames": ["Model", "Report"], "cells": {"Report!A1": {"formula": "=#REF!*2"}}}),
    );

    // the last visible sheet cannot go
    let mut one = blank_session(&["Only"]);
    let r = one
        .commit(&[json!({"op": "delete_sheet", "sheet": "Only"})], None)
        .unwrap_err();
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert_eq!(r.options[0].ops[0]["op"], "add_sheet");
}

#[test]
fn delete_sheet_with_chart_removes_its_parts() {
    let mut s = blank_session(&["Data", "Keep"]);
    s.commit(
        &[
            json!({"op": "set_range", "target": "Data!A1:B2", "values": [["a", 1], ["b", 2]]}),
            json!({"op": "add_chart", "sheet": "Data", "anchor": "D2", "type": "line", "series": [{"values": "Data!B1:B2", "categories": "Data!A1:A2"}]}),
        ],
        None,
    )
    .unwrap();
    let p = Package::open_bytes(bytes(&s)).unwrap();
    assert!(p.has_part("xl/charts/chart1.xml") && p.has_part("xl/drawings/drawing1.xml"));
    // a chart elsewhere that plots Data blocks the delete
    let mut t = blank_session(&["Data", "Keep"]);
    t.commit(
        &[
            json!({"op": "set_range", "target": "Data!A1:B2", "values": [["a", 1], ["b", 2]]}),
            json!({"op": "add_chart", "sheet": "Keep", "anchor": "A1", "type": "pie", "series": [{"values": "Data!B1:B2"}]}),
        ],
        None,
    )
    .unwrap();
    let r = t
        .plan(&[json!({"op": "delete_sheet", "sheet": "Data"})])
        .unwrap_err();
    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);

    s.commit(&[json!({"op": "delete_sheet", "sheet": "Data"})], None)
        .unwrap();
    assert_verifies(&s);
    let b = bytes(&s);
    let p = Package::open_bytes(b.clone()).unwrap();
    for gone in [
        "xl/worksheets/sheet1.xml",
        "xl/worksheets/_rels/sheet1.xml.rels",
        "xl/drawings/drawing1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
        "xl/charts/chart1.xml",
    ] {
        assert!(!p.has_part(gone), "{gone} should be gone");
    }
    assert!(!part(&b, "[Content_Types].xml").contains("chart1.xml"));
    oracle(&b, json!({"sheetnames": ["Keep"]}));
}

#[test]
fn second_chart_reuses_the_drawing_and_widths_split_ranges() {
    let mut s = blank_session(&["S"]);
    s.commit(
        &[
            json!({"op": "set_range", "target": "S!A1:B3", "values": [["x", 1], ["y", 2], ["z", 3]]}),
            json!({"op": "add_chart", "sheet": "S", "anchor": "D1", "type": "bar", "series": [{"values": "B1:B3", "categories": "A1:A3"}]}),
            json!({"op": "add_chart", "sheet": "S", "anchor": "D20", "type": "column", "series": [{"values": "S!B1:B3", "name": "Units"}], "legend": true}),
            json!({"op": "set_column_width", "sheet": "S", "col": "A:E", "width": 10}),
            json!({"op": "set_column_width", "sheet": "S", "col": "C", "width": 30}),
            json!({"op": "freeze_panes", "sheet": "S", "cell": "B2"}),
            json!({"op": "freeze_panes", "sheet": "S", "cell": "C3"}),
        ],
        None,
    )
    .unwrap();
    assert_verifies(&s);
    let b = bytes(&s);
    let p = Package::open_bytes(b.clone()).unwrap();
    assert!(p.has_part("xl/charts/chart2.xml"));
    assert!(!p.has_part("xl/drawings/drawing2.xml"));
    let d = part(&b, "xl/drawings/drawing1.xml");
    assert_eq!(d.matches("<xdr:oneCellAnchor").count(), 2);
    let ws = part(&b, "xl/worksheets/sheet1.xml");
    assert!(ws.contains(r#"<col min="1" max="2" width="10" customWidth="1"/><col min="3" max="3" width="30" customWidth="1"/><col min="4" max="5" width="10" customWidth="1"/>"#), "{ws}");
    assert_eq!(ws.matches("<pane").count(), 1, "{ws}");
    oracle(
        &b,
        json!({
            "column_widths": {"S": {"A": 10.0, "C": 30.0, "D": 10.0}},
            "freeze": {"S": "C3"},
            "chart_list": {"S": [
                {"type": "barChart", "title": null, "anchor": [3, 0], "values": ["S!$B$1:$B$3"]},
                {"type": "barChart", "title": null, "anchor": [3, 19], "values": ["S!$B$1:$B$3"]}
            ]}
        }),
    );
    // unfreeze
    s.commit(
        &[json!({"op": "freeze_panes", "sheet": "S", "cell": "A1"})],
        None,
    )
    .unwrap();
    assert!(!part(&bytes(&s), "xl/worksheets/sheet1.xml").contains("<pane"));
}

#[test]
fn authoring_refusals_are_specific() {
    let s = blank_session(&["S"]);
    let cases = [
        (
            json!({"op": "add_chart", "sheet": "S", "anchor": "F2", "type": "colum", "series": [{"values": "S!B1:B3"}]}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "add_chart", "sheet": "S", "anchor": "F2", "type": "column", "series": [{"values": "Nope!B1:B3"}]}),
            RefusalKind::TargetNotFound,
        ),
        (
            json!({"op": "add_chart", "sheet": "S", "anchor": "F2", "type": "column", "series": [{"values": "S!B1:C3"}]}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "add_chart", "sheet": "S", "anchor": "F2", "type": "column", "series": [{"values": "S!B1:B3", "categories": "S!A1:A2"}]}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "add_data_validation", "target": "S!B6", "type": "list", "values": ["a,b"]}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "add_data_validation", "target": "S!B6", "type": "whole", "formula1": 1}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "set_column_width", "sheet": "S", "col": "B", "width": 0}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "set_number_format", "target": "S!A1", "format": "\"$#,##0"}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "set_number_format", "target": "S!A:A", "format": "percent"}),
            RefusalKind::UnsupportedStructure,
        ),
        (
            json!({"op": "set_font", "target": "S!A1"}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "freeze_panes", "sheet": "S", "cell": "nowhere"}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "add_sheet", "name": "History"}),
            RefusalKind::InvalidOp,
        ),
        (
            json!({"op": "delete_sheet", "sheet": "T"}),
            RefusalKind::TargetNotFound,
        ),
    ];
    for (op, kind) in cases {
        let r = s.plan(std::slice::from_ref(&op)).unwrap_err();
        assert_eq!(r.kind, kind, "{op}: {r:?}");
    }
    // overlapping validations
    let mut t = blank_session(&["S"]);
    t.commit(&[json!({"op": "add_data_validation", "target": "S!B2:B9", "type": "whole", "operator": "greaterThan", "formula1": 0})], None).unwrap();
    let r = t
        .plan(&[
            json!({"op": "add_data_validation", "target": "S!B5", "type": "list", "values": ["x"]}),
        ])
        .unwrap_err();
    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
    let ws = part(&bytes(&t), "xl/worksheets/sheet1.xml");
    assert!(ws.contains(r#"<dataValidation type="whole" operator="greaterThan" allowBlank="1" showInputMessage="1" showErrorMessage="1" sqref="B2:B9"><formula1>0</formula1></dataValidation>"#), "{ws}");
}
