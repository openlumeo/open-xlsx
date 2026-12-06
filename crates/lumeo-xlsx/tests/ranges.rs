//! Names, data validations and conditional formats: read targets, the ops
//! that change what they cover, and insert_rows/insert_cols `grow_adjacent`.

mod common;
use common::*;
use lumeo_core::RefusalKind;
use serde_json::{json, Value};

fn s(t: &str) -> String {
    format!(r#"<is><t>{t}</t></is>"#)
}

/// Plan!A1:E6: header, three item rows (2..4), Total (5), Average (6).
/// Names: Rows (ends on row 4), Single (one cell), a print area ending on 4.
/// DV B2:B4, CF C2:C4 (relative formula), x14 list DV A2:A4.
fn plan_book() -> Vec<u8> {
    let mut b = Book::new();
    let mut rows = format!(
        r#"<row r="1"><c r="A1" t="inlineStr">{}</c><c r="B1" t="inlineStr">{}</c><c r="C1" t="inlineStr">{}</c><c r="D1" t="inlineStr">{}</c><c r="E1" t="inlineStr">{}</c></row>"#,
        s("Item"),
        s("Units"),
        s("Price"),
        s("Revenue"),
        s("Check")
    );
    for (r, (item, u, p)) in [("A", 10, 2), ("B", 20, 3), ("C", 30, 4)]
        .iter()
        .enumerate()
    {
        let r = r + 2;
        rows.push_str(&format!(
            r#"<row r="{r}"><c r="A{r}" t="inlineStr">{}</c><c r="B{r}"><v>{u}</v></c><c r="C{r}"><v>{p}</v></c><c r="D{r}"><f>B{r}*C{r}</f><v>{}</v></c><c r="E{r}"><f>SUM(B{r}:C{r})</f><v>{}</v></c></row>"#,
            s(item),
            u * p,
            u + p
        ));
    }
    rows.push_str(&format!(
        r#"<row r="5"><c r="A5" t="inlineStr">{}</c><c r="B5"><f>SUM(B2:B4)</f><v>60</v></c><c r="D5"><f>SUM(D2:D4)</f><v>200</v></c></row><row r="6"><c r="A6" t="inlineStr">{}</c><c r="B6"><f>AVERAGE($B$2:$B$4)</f><v>20</v></c></row>"#,
        s("Total"),
        s("Average")
    ));
    let body = format!(
        r#"<dimension ref="A1:E6"/><sheetData>{rows}</sheetData><conditionalFormatting sqref="C2:C4"><cfRule type="expression" priority="1"><formula>C2&gt;3</formula></cfRule></conditionalFormatting><dataValidations count="1"><dataValidation type="whole" operator="greaterThan" allowBlank="1" sqref="B2:B4"><formula1>0</formula1></dataValidation></dataValidations><extLst><ext uri="{{CCE6A557-97BC-4b89-ADB6-D9C93CAAB3DF}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:dataValidations count="1" xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:dataValidation type="list" allowBlank="1"><x14:formula1><xm:f>Lists!$A$1:$A$3</xm:f></x14:formula1><xm:sqref>A2:A4</xm:sqref></x14:dataValidation></x14:dataValidations></ext></extLst>"#
    );
    b = b.sheet("Plan", &body);
    b = b.sheet(
        "Lists",
        &format!(
            r#"<sheetData><row r="1"><c r="A1" t="inlineStr">{}</c></row><row r="2"><c r="A2" t="inlineStr">{}</c></row><row r="3"><c r="A3" t="inlineStr">{}</c></row></sheetData>"#,
            s("A"),
            s("B"),
            s("C")
        ),
    );
    b = b.sheet(
        "Report",
        r#"<sheetData><row r="1"><c r="A1"><f>SUM(Plan!D2:D4)</f><v>200</v></c><c r="B1"><f>Plan!B5</f><v>60</v></c><c r="C1"><f>ROWS(Rows)</f><v>3</v></c></row></sheetData>"#,
    );
    b.names = r#"<definedName name="_xlnm.Print_Area" localSheetId="0">Plan!$A$1:$E$4</definedName><definedName name="Rows">Plan!$A$2:$D$4</definedName><definedName name="Single">Plan!$B$4</definedName>"#.into();
    b.build()
}

fn warnings(r: &lumeo_core::Receipt) -> String {
    r.warnings.join("\n")
}

fn names(s: &lumeo_core::Session) -> Value {
    let v = s.engine().read("names", 0, 0).unwrap();
    let mut m = serde_json::Map::new();
    for n in v["names"].as_array().unwrap() {
        m.insert(n["name"].as_str().unwrap().into(), n["refers_to"].clone());
    }
    Value::Object(m)
}

fn ranges(s: &lumeo_core::Session, target: &str, key: &str) -> Vec<String> {
    let v = s.engine().read(target, 0, 0).unwrap();
    let mut out: Vec<String> = v[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["applies_to"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn insert_rows_grow_adjacent_extends_ranges_ending_above() {
    let mut s = session_bytes(plan_book());
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":5,"grow_adjacent":true}]),
    );
    // area references that ended on row 4 grow; the formula cells shift
    assert_eq!(cell_formula(&s, "Plan", "B6").unwrap(), "=SUM(B2:B5)");
    assert_eq!(cell_formula(&s, "Plan", "D6").unwrap(), "=SUM(D2:D5)");
    assert_eq!(
        cell_formula(&s, "Plan", "B7").unwrap(),
        "=AVERAGE($B$2:$B$5)"
    );
    assert_eq!(
        cell_formula(&s, "Report", "A1").unwrap(),
        "=SUM(Plan!D2:D5)"
    );
    assert_eq!(cell_formula(&s, "Report", "B1").unwrap(), "=Plan!B6");
    // one-row ranges and single cells keep their meaning
    assert_eq!(cell_formula(&s, "Plan", "E4").unwrap(), "=SUM(B4:C4)");
    assert_eq!(cell_formula(&s, "Plan", "D4").unwrap(), "=B4*C4");
    let n = names(&s);
    assert_eq!(n["Rows"], "Plan!$A$2:$D$5");
    assert_eq!(n["Single"], "Plan!$B$4");
    assert_eq!(
        n["_xlnm.Print_Area"], "Plan!$A$1:$E$4",
        "built-in names never grow"
    );
    assert_eq!(
        ranges(&s, "validations:Plan", "validations"),
        ["A2:A5", "B2:B5"]
    );
    assert_eq!(
        ranges(&s, "conditional_formats:Plan", "conditional_formats"),
        ["C2:C5"]
    );
    // receipt: grown items are repaired, and a warning names them
    let dn = items(&r, "defined_name");
    assert_eq!(dn.len(), 1);
    assert_eq!(dn[0].cause, lumeo_core::Cause::Repaired);
    let w = warnings(&r);
    assert!(w.contains("grow_adjacent: "), "{w}");
    assert!(w.contains("name Rows"), "{w}");
    assert!(!w.contains("Single") && !w.contains("Print_Area"), "{w}");
    // the dependent caches were cleared for recalculation
    let rc = recalculated(&r);
    assert!(rc.contains(&"Plan!B6".to_string()), "{rc:?}");
    assert!(s.verify().unwrap().passed);
    oracle(
        &bytes(&s),
        json!({
            "names": {"Rows": "Plan!$A$2:$D$5", "Single": "Plan!$B$4"},
            "validations": {"Plan": ["B2:B5"]},
            "cf": {"Plan": ["C2:C5"]},
            "cells": {"Plan!B6": {"formula": "=SUM(B2:B5)"}, "Report!A1": {"formula": "=SUM(Plan!D2:D5)"}}
        }),
    );
}

#[test]
fn insert_rows_without_grow_keeps_excel_semantics_and_warns() {
    let mut s = session_bytes(plan_book());
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":5}]),
    );
    assert_eq!(cell_formula(&s, "Plan", "B6").unwrap(), "=SUM(B2:B4)");
    assert_eq!(
        cell_formula(&s, "Report", "A1").unwrap(),
        "=SUM(Plan!D2:D4)"
    );
    assert_eq!(names(&s)["Rows"], "Plan!$A$2:$D$4");
    assert_eq!(
        ranges(&s, "validations:Plan", "validations"),
        ["A2:A4", "B2:B4"]
    );
    assert_eq!(
        ranges(&s, "conditional_formats:Plan", "conditional_formats"),
        ["C2:C4"]
    );
    let w = warnings(&r);
    for want in [
        "end on row 4, right before the inserted 5:5",
        "NOT extended",
        "name Rows (Plan!$A$2:$D$4)",
        "data validation Plan!B2:B4",
        "conditional format Plan!C2:C4",
        "x14 range Plan!A2:A4",
        "formula Plan!B5 (=SUM(B2:B4))",
        "formula Report!A1 (=SUM(Plan!D2:D4))",
        "\"grow_adjacent\": true",
        "set_defined_name",
        "set_validation_range",
        "set_conditional_format_range",
    ] {
        assert!(w.contains(want), "missing {want:?} in {w}");
    }
    for not in ["Single", "Print_Area", "E4", "Plan!D4 "] {
        assert!(!w.contains(not), "{not:?} should not be listed: {w}");
    }
    // inserting inside the block grows ranges as before, with no warning
    let mut s = session_bytes(plan_book());
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":4}]),
    );
    assert_eq!(names(&s)["Rows"], "Plan!$A$2:$D$5");
    assert!(!warnings(&r).contains("NOT extended"), "{}", warnings(&r));
    // grow_adjacent must be a bool
    let mut s = session_bytes(plan_book());
    let rf = refuse(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":5,"grow_adjacent":"yes"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["grow_adjacent"], true);
}

#[test]
fn insert_cols_grow_adjacent() {
    let book = Book::new()
        .sheet(
            "Q",
            r#"<sheetData><row r="1"><c r="B1"><v>1</v></c><c r="C1"><v>2</v></c><c r="D1"><v>3</v></c><c r="E1"><f>SUM(B1:D1)</f><v>6</v></c></row><row r="2"><c r="B2"><v>4</v></c><c r="C2"><v>5</v></c><c r="D2"><v>6</v></c><c r="E2"><f>SUM(B2:D2)</f><v>15</v></c></row><row r="3"><c r="E3"><f>SUM(D1:D2)</f><v>9</v></c></row></sheetData><conditionalFormatting sqref="B1:D2"><cfRule type="cellIs" priority="1" operator="greaterThan"><formula>4</formula></cfRule></conditionalFormatting>"#,
        )
        .build();
    let mut s = session_bytes(book.clone());
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Q","before":"E","grow_adjacent":true}]),
    );
    assert_eq!(cell_formula(&s, "Q", "F1").unwrap(), "=SUM(B1:E1)");
    assert_eq!(cell_formula(&s, "Q", "F2").unwrap(), "=SUM(B2:E2)");
    assert_eq!(
        cell_formula(&s, "Q", "F3").unwrap(),
        "=SUM(D1:D2)",
        "one column wide"
    );
    assert_eq!(
        ranges(&s, "conditional_formats", "conditional_formats"),
        ["B1:E2"]
    );
    assert!(
        warnings(&r).contains("ended on column D"),
        "{}",
        warnings(&r)
    );

    let mut s = session_bytes(book);
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Q","before":"E"}]),
    );
    assert_eq!(cell_formula(&s, "Q", "F1").unwrap(), "=SUM(B1:D1)");
    let w = warnings(&r);
    assert!(
        w.contains("end on column D, right before the inserted E:E"),
        "{w}"
    );
    assert!(w.contains("conditional format Q!B1:D2"), "{w}");
}

#[test]
fn set_defined_name_updates_creates_and_refuses() {
    let orig = plan_book();
    let mut s = session_bytes(orig.clone());
    let r = commit(
        &mut s,
        json!([{"op":"set_defined_name","name":"rows","refers_to":"=Plan!$A$2:$D$5"}]),
    );
    let it = &items(&r, "defined_name")[0];
    assert_eq!(it.location, "name:rows");
    assert_eq!(it.before.as_ref().unwrap(), "Plan!$A$2:$D$4");
    assert_eq!(it.after.as_ref().unwrap(), "Plan!$A$2:$D$5");
    assert_eq!(it.cause, lumeo_core::Cause::Requested);
    assert_eq!(
        names(&s)["Rows"],
        "Plan!$A$2:$D$5",
        "matched case-insensitively"
    );
    // the formula using the name must be recalculated
    assert!(
        recalculated(&r).contains(&"Report!C1".to_string()),
        "{:?}",
        recalculated(&r)
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/workbook.xml", "xl/worksheets/sheet3.xml"]
    );
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains(r#"<definedName name="Rows">Plan!$A$2:$D$5</definedName>"#),
        "{wb}"
    );

    // create, workbook-wide and sheet-scoped
    commit(
        &mut s,
        json!([
            {"op":"set_defined_name","name":"TaxRate","refers_to":"0.21"},
            {"op":"set_defined_name","name":"Units","refers_to":"Plan!$B$2:$B$4","scope":"Plan"}
        ]),
    );
    let v = s.engine().read("names", 0, 0).unwrap();
    let units = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "Units")
        .unwrap();
    assert_eq!(units["scope"], "Plan");
    assert_eq!(names(&s)["TaxRate"], "0.21");
    assert!(s.verify().unwrap().passed);
    oracle(
        &bytes(&s),
        json!({"names": {"Rows": "Plan!$A$2:$D$5", "TaxRate": "0.21"}}),
    );

    // refusals with ready-to-run options
    let mut s = session_bytes(plan_book());
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"Rows","refers_to":"Plan!A2:D5"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.why.contains("relative"), "{}", rf.why);
    assert_eq!(rf.options[0].ops[0]["refers_to"], "Plan!$A$2:$D$5");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"Rows","refers_to":"A2:D5"}]),
    );
    assert!(rf.why.contains("without a sheet name"), "{}", rf.why);
    assert_eq!(rf.options[0].ops[0]["refers_to"], "Plan!$A$2:$D$5");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"Rows","refers_to":"Plann!$A$2:$D$5"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["refers_to"], "Plan!$A$2:$D$5");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"Rows","refers_to":"SUM(("}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"my rows","refers_to":"Plan!$A$2"}]),
    );
    assert_eq!(rf.options[0].ops[0]["name"], "my_rows");
    for bad in ["B4", "R1C1", "_xlnm.Print_Area", "1x"] {
        let rf = refuse(
            &mut s,
            json!([{"op":"set_defined_name","name":bad,"refers_to":"Plan!$A$2"}]),
        );
        assert_eq!(rf.kind, RefusalKind::InvalidOp, "{bad}");
    }
    let rf = refuse(
        &mut s,
        json!([{"op":"set_defined_name","name":"X","refers_to":"Plan!$A$2","scope":"Plna"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["scope"], "Plan");
    assert!(!s.engine().package().is_dirty());
}

#[test]
fn delete_defined_name_guards_users() {
    let mut s = session_bytes(plan_book());
    let rf = refuse(&mut s, json!([{"op":"delete_defined_name","name":"Rows"}]));
    assert_eq!(rf.kind, RefusalKind::WouldBreakReferences);
    assert!(rf.why.contains("Report!C1"), "{}", rf.why);
    assert_eq!(rf.options[0].ops[0]["allow_ref_errors"], true);
    let rf = refuse(&mut s, json!([{"op":"delete_defined_name","name":"Rowz"}]));
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(rf.options.iter().any(|o| o.ops[0]["name"] == "Rows"));
    let r = commit(
        &mut s,
        json!([{"op":"delete_defined_name","name":"Single"}]),
    );
    assert_eq!(
        items(&r, "defined_name")[0].before.as_ref().unwrap(),
        "Plan!$B$4"
    );
    assert!(names(&s).get("Single").is_none());
    let r = commit(
        &mut s,
        json!([{"op":"delete_defined_name","name":"Rows","allow_ref_errors":true}]),
    );
    assert!(warnings(&r).contains("#NAME?"), "{}", warnings(&r));
    assert!(recalculated(&r).contains(&"Report!C1".to_string()));
}

#[test]
fn set_validation_and_conditional_format_ranges() {
    let orig = plan_book();
    let mut s = session_bytes(orig.clone());
    let before = part(&s, "xl/worksheets/sheet1.xml");
    let r = commit(
        &mut s,
        json!([
            {"op":"set_validation_range","sheet":"Plan","from":"$B$2:$B$4","to":"B2:B5"},
            {"op":"set_conditional_format_range","from":"Plan!C2:C4","to":"C2:C5"}
        ]),
    );
    let after = part(&s, "xl/worksheets/sheet1.xml");
    assert_eq!(
        after,
        before
            .replace(r#"sqref="B2:B4""#, r#"sqref="B2:B5""#)
            .replace(r#"sqref="C2:C4""#, r#"sqref="C2:C5""#),
        "only the two sqref attributes change"
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/worksheets/sheet1.xml"]
    );
    let v = items(&r, "validation_ref");
    assert_eq!(
        (v[0].before.as_ref().unwrap(), v[0].after.as_ref().unwrap()),
        (&json!("B2:B4"), &json!("B2:B5"))
    );
    assert_eq!(v[0].cause, lumeo_core::Cause::Requested);
    assert_eq!(items(&r, "cf_ref")[0].location, "Plan!C2:C5");

    // x14 validation in extLst: only <xm:sqref> changes
    let before = after;
    commit(
        &mut s,
        json!([{"op":"set_validation_range","sheet":"Plan","from":"A2:A4","to":"A2:A5"}]),
    );
    assert_eq!(
        part(&s, "xl/worksheets/sheet1.xml"),
        before.replace("<xm:sqref>A2:A4</xm:sqref>", "<xm:sqref>A2:A5</xm:sqref>")
    );
    assert!(s.verify().unwrap().passed);
    oracle(
        &bytes(&s),
        json!({"validations": {"Plan": ["B2:B5"]}, "cf": {"Plan": ["C2:C5"]}}),
    );

    // moving the top-left re-anchors relative formulas
    let mut s = session_bytes(plan_book());
    let r = commit(
        &mut s,
        json!([{"op":"set_conditional_format_range","sheet":"Plan","from":"C2:C4","to":"C3:C5"}]),
    );
    let cf = s.engine().read("conditional_formats:Plan", 0, 0).unwrap();
    assert_eq!(cf["conditional_formats"][0]["formulas"][0], "C3>3", "{cf}");
    assert!(items(&r, "cf_ref")
        .iter()
        .any(|i| i.cause == lumeo_core::Cause::Repaired));

    // refusals
    let rf = refuse(
        &mut s,
        json!([{"op":"set_validation_range","sheet":"Plan","from":"B2:B3","to":"B2:B5"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(rf.why.contains("B2:B4"), "{}", rf.why);
    assert_eq!(
        rf.options[0].ops[0]["from"], "B2:B4",
        "overlapping rule first"
    );
    assert!(rf.options.iter().any(|o| o
        .call
        .as_ref()
        .is_some_and(|c| c["target"] == "validations:Plan")));
    let rf = refuse(
        &mut s,
        json!([{"op":"set_validation_range","sheet":"Plan","from":"B2:B4","to":"A2:B4"}]),
    );
    assert_eq!(
        rf.kind,
        RefusalKind::UnsupportedStructure,
        "overlaps the x14 list on A2:A4"
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"set_validation_range","sheet":"Plan","from":"B2:B4","to":"Lists!B2:B4"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_validation_range","from":"B2:B4","to":"B2:B5"}]),
    );
    assert_eq!(rf.options[0].ops[0]["sheet"], "Plan");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_conditional_format_range","sheet":"Lists","from":"A1","to":"A2"}]),
    );
    assert!(rf.why.contains("has no conditional formats"), "{}", rf.why);
}

#[test]
fn read_targets_and_outline_list_names_validations_and_formats() {
    let s = session_bytes(plan_book());
    let e = s.engine();
    let v = e.read("validations", 0, 0).unwrap();
    let list = v["validations"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let main = list.iter().find(|x| x["applies_to"] == "B2:B4").unwrap();
    assert_eq!(main["type"], "whole");
    assert_eq!(main["sheet"], "Plan");
    assert!(list
        .iter()
        .any(|x| x["applies_to"] == "A2:A4" && x["x14"] == true));
    let v = e.read("conditional_formats:'Plan'", 0, 0).unwrap();
    assert_eq!(v["conditional_formats"][0]["applies_to"], "C2:C4");
    let v = e.read("names", 0, 0).unwrap();
    let pa = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "_xlnm.Print_Area")
        .unwrap();
    assert_eq!(pa["scope"], "Plan");
    assert_eq!(pa["builtin"], true);
    // unknown prefixes list the valid target forms
    let rf = e.read("validation:Plan", 0, 0).unwrap_err();
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(
        rf.why.contains("validations") && rf.why.contains(":Sheet") && rf.why.contains("names"),
        "{}",
        rf.why
    );
    assert_eq!(
        rf.options[0].call.as_ref().unwrap()["target"],
        "validations:Plan"
    );
    let rf = e.read("validations:Plna", 0, 0).unwrap_err();
    assert_eq!(
        rf.options[0].call.as_ref().unwrap()["target"],
        "validations:Plan"
    );
    // ops get the generic form list too
    let mut s2 = session_bytes(plan_book());
    let rf = refuse(
        &mut s2,
        json!([{"op":"set","target":"cell:Plan!B2","value":1}]),
    );
    assert!(rf.why.contains("not a target prefix"), "{}", rf.why);
    // outline: compact ranges
    let o = e.outline(4000).unwrap();
    let plan = &o["sheets"][0];
    assert_eq!(plan["validation_ranges"], json!(["B2:B4", "A2:A4"]));
    assert_eq!(plan["conditional_format_ranges"], json!(["C2:C4"]));
    assert_eq!(o["names"].as_array().unwrap().len(), 3, "{o}");
    let tiny = e.outline(60).unwrap();
    assert!(serde_json::to_string(&tiny).unwrap().len() / 4 <= 60);
}

/// Regression: `set` on a name target must never offer to overwrite the
/// named cells with the reference text; it offers set_defined_name.
#[test]
fn set_on_name_target_offers_set_defined_name_not_overwrites() {
    let p = corpus("revenue-plan-row-insertion");
    let mut s = session(&p);
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"name:RevenuePlanRows","value":"'Revenue Plan'!$A$5:$D$7"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.why.contains("set_defined_name"), "{}", rf.why);
    for o in &rf.options {
        for op in &o.ops {
            assert_eq!(
                op["op"], "set_defined_name",
                "data-overwriting option {o:?}"
            );
        }
    }
    assert_eq!(
        rf.options[0].ops[0],
        json!({"op":"set_defined_name","name":"RevenuePlanRows","refers_to":"'Revenue Plan'!$A$5:$D$7"})
    );
    // running the option works
    commit(&mut s, Value::Array(rf.options[0].ops.clone()));
    let v = s.engine().read("names", 0, 0).unwrap();
    assert_eq!(v["names"][0]["refers_to"], "'Revenue Plan'!$A$5:$D$7");
    // a plain value on a multi-cell name: no fill, no first-cell write
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"name:RevenuePlanRows","value":5}]),
    );
    assert!(
        rf.options.iter().all(|o| o.ops.is_empty()),
        "{:?}",
        rf.options
    );
    // A1 ranges holding data: no fill option; empty ranges: fill is offered
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"'Revenue Plan'!B5:B6","value":0}]),
    );
    assert!(
        rf.options
            .iter()
            .all(|o| o.ops.iter().all(|op| op["op"] != "set_range")),
        "{:?}",
        rf.options
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"'Revenue Plan'!F5:F6","value":0}]),
    );
    assert!(rf
        .options
        .iter()
        .any(|o| o.ops.iter().any(|op| op["op"] == "set_range")));
    // set_range too big for a name: never retarget over the Total row
    let rf = refuse(
        &mut s,
        json!([{"op":"set_range","target":"name:RevenuePlanRows","values":[[1],[2],[3],[4]]}]),
    );
    let _ = rf;
    let mut s = session(&p);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_range","target":"'Revenue Plan'!A5:D6","values":[["a",1,2,3],["b",1,2,3],["c",1,2,3]]}]),
    );
    assert!(
        rf.options.is_empty(),
        "retargeting would overwrite the Total row: {:?}",
        rf.options
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"set_range","target":"'Revenue Plan'!F5:F6","values":[[1],[2],[3]]}]),
    );
    assert_eq!(rf.options[0].ops[0]["target"], "'Revenue Plan'!F5:F7");
}

/// The real agent's path on Paper's revenue-plan task: insert at the
/// boundary (before Total), then fill the row.
#[test]
fn revenue_plan_boundary_insert_with_and_without_grow() {
    let p = corpus("revenue-plan-row-insertion");
    let row = json!([
        {"op":"set","target":"'Revenue Plan'!A7","value":"Enterprise"},
        {"op":"set","target":"'Revenue Plan'!B7","value":1250},
        {"op":"set","target":"'Revenue Plan'!C7","value":18},
        {"op":"set_formula","target":"'Revenue Plan'!D7","formula":"=B7*C7"}
    ]);
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":7,"count":1,"grow_adjacent":true}]),
    );
    assert!(
        warnings(&r).contains("grow_adjacent: 7 range(s)"),
        "{}",
        warnings(&r)
    );
    commit(&mut s, row.clone());
    assert_eq!(
        cell_formula(&s, "Revenue Plan", "B8").unwrap(),
        "=SUM(B5:B7)"
    );
    assert_eq!(
        cell_formula(&s, "Revenue Plan", "D8").unwrap(),
        "=SUM(D5:D7)"
    );
    assert_eq!(
        cell_formula(&s, "Summary", "B4").unwrap(),
        "='Revenue Plan'!D8"
    );
    let v = s.engine().read("names", 0, 0).unwrap();
    assert_eq!(v["names"][0]["refers_to"], "'Revenue Plan'!$A$5:$D$7");
    assert_eq!(
        ranges(&s, "validations:Revenue Plan", "validations"),
        ["B5:B7"]
    );
    assert_eq!(
        ranges(
            &s,
            "conditional_formats:Revenue Plan",
            "conditional_formats"
        ),
        ["D5:D7"]
    );
    let ch = s.engine().read("charts", 0, 0).unwrap();
    let ser = &ch["charts"][0]["series"][0];
    assert_eq!(ser["categories"], "'Revenue Plan'!$A$5:$A$7");
    assert_eq!(ser["values"], "'Revenue Plan'!$D$5:$D$7");
    assert!(s.verify().unwrap().passed);
    oracle(
        &bytes(&s),
        json!({
            "names": {"RevenuePlanRows": "'Revenue Plan'!$A$5:$D$7"},
            "validations": {"Revenue Plan": ["B5:B7"]},
            "cf": {"Revenue Plan": ["D5:D7"]},
            "cells": {
                "'Revenue Plan'!B8": {"formula": "=SUM(B5:B7)"},
                "'Revenue Plan'!D8": {"formula": "=SUM(D5:D7)"},
                "Summary!B4": {"formula": "='Revenue Plan'!D8"}
            }
        }),
    );

    // Excel semantics: nothing that ended on row 6 grows, and the receipt says so
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":7,"count":1}]),
    );
    let w = warnings(&r);
    for want in [
        "7 range(s) end on row 6",
        "name RevenuePlanRows ('Revenue Plan'!$A$5:$D$6)",
        "data validation 'Revenue Plan'!B5:B6",
        "conditional format 'Revenue Plan'!D5:D6",
        "chart:xl/charts/chart1.xml/series:0/cat ('Revenue Plan'!$A$5:$A$6)",
        "chart:xl/charts/chart1.xml/series:0/val ('Revenue Plan'!$D$5:$D$6)",
        "formula 'Revenue Plan'!B7 (=SUM(B5:B6))",
        "formula 'Revenue Plan'!D7 (=SUM(D5:D6))",
        "\"grow_adjacent\": true",
    ] {
        assert!(w.contains(want), "missing {want:?} in {w}");
    }
    let v = s.engine().read("names", 0, 0).unwrap();
    assert_eq!(v["names"][0]["refers_to"], "'Revenue Plan'!$A$5:$D$6");
    assert_eq!(
        ranges(&s, "validations:Revenue Plan", "validations"),
        ["B5:B6"]
    );
    assert_eq!(
        cell_formula(&s, "Revenue Plan", "B8").unwrap(),
        "=SUM(B5:B6)"
    );
    // ...and the explicit ops the warning names repair it
    commit(&mut s, row);
    commit(
        &mut s,
        json!([
            {"op":"set_defined_name","name":"RevenuePlanRows","refers_to":"'Revenue Plan'!$A$5:$D$7"},
            {"op":"set_validation_range","sheet":"Revenue Plan","from":"B5:B6","to":"B5:B7"},
            {"op":"set_conditional_format_range","sheet":"Revenue Plan","from":"D5:D6","to":"D5:D7"}
        ]),
    );
    oracle(
        &bytes(&s),
        json!({
            "names": {"RevenuePlanRows": "'Revenue Plan'!$A$5:$D$7"},
            "validations": {"Revenue Plan": ["B5:B7"]},
            "cf": {"Revenue Plan": ["D5:D7"]}
        }),
    );
}
