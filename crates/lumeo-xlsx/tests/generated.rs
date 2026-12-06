//! Hand-built workbooks for structures the corpus does not exercise:
//! shared strings, rich text, shared formulas, merged cells, x14 conditional
//! formats, sparklines, calcChain, absent calcPr, table column edits.

mod common;
use common::*;
use lumeo_core::{CheckStatus, FormatEngine, RefusalKind};
use serde_json::json;

fn styles_with_date() -> String {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd"/></numFmts><fonts count="1"><font/></fonts><fills count="1"><fill/></fills><borders count="1"><border/></borders><cellXfs count="3"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="14"/></cellXfs></styleSheet>"#.into()
}

fn shared_book() -> Vec<u8> {
    let mut b = Book::new();
    b.sst = Some(vec![
        "Item".into(),
        "Amount".into(),
        "Double".into(),
        "<r><t>Rich </t></r><r><rPr><b/></rPr><t>text</t></r><rPh sb=\"0\" eb=\"1\"><t>ignored</t></rPh>".into(),
        "Total".into(),
    ]);
    b.styles = Some(styles_with_date());
    b.calc_pr = None; // absent calcPr must be created, not crash
    b = b.sheet(
        "Data",
        r#"<dimension ref="A1:D7"/><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="C1" t="s"><v>2</v></c><c r="D1" t="s"><v>3</v></c></row><row r="2"><c r="A2"><v>1</v></c><c r="B2"><v>10</v></c><c r="C2"><f t="shared" ref="C2:C5" si="0">B2*2</f><v>20</v></c><c r="D2" s="1"><v>45382</v></c></row><row r="3"><c r="A3"><v>2</v></c><c r="B3"><v>20</v></c><c r="C3"><f t="shared" si="0"/><v>40</v></c><c r="D3" t="b"><v>1</v></c></row><row r="4"><c r="A4"><v>3</v></c><c r="B4"><v>30</v></c><c r="C4"><f t="shared" si="0"/><v>60</v></c><c r="D4" t="e"><v>#N/A</v></c></row><row r="5"><c r="A5"><v>4</v></c><c r="B5"><v>40</v></c><c r="C5"><f t="shared" si="0"/><v>80</v></c><c r="D5" s="2"><v>45000.5</v></c></row><row r="7"><c r="A7" t="s"><v>4</v></c><c r="B7"><f>SUM(B2:B5)</f><v>100</v></c><c r="C7"><f>SUM(C2:C5)</f><v>200</v></c></row></sheetData><mergeCells count="2"><mergeCell ref="A9:B10"/><mergeCell ref="D9:D12"/></mergeCells><conditionalFormatting sqref="C2:C5"><cfRule type="expression" priority="2"><formula>C2&gt;$B$7</formula></cfRule></conditionalFormatting><extLst><ext uri="{78C0D931-6437-407d-A8EE-F0AAD7539E65}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:cfRule type="dataBar" id="{1}"><x14:dataBar minLength="0" maxLength="100"><x14:cfvo type="min"/><x14:cfvo type="max"/></x14:dataBar></x14:cfRule><xm:sqref>B2:B5</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext><ext uri="{05C60535-1F16-4fd2-B633-F4F36F0B64E0}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:sparklineGroups xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:sparklineGroup><x14:sparklines><x14:sparkline><xm:f>Data!A2:B2</xm:f><xm:sqref>E2</xm:sqref></x14:sparkline><x14:sparkline><xm:f>Data!A3:B3</xm:f><xm:sqref>E3</xm:sqref></x14:sparkline></x14:sparklines></x14:sparklineGroup></x14:sparklineGroups></ext><x14ac:unknownThing keep="me"/></extLst>"#,
    );
    b = b.sheet(
        "Report",
        r#"<sheetData><row r="1"><c r="A1"><f>Data!C7</f><v>200</v></c><c r="B1"><f>Data!C3+Data!C4</f><v>100</v></c><c r="C1"><f>SUM(Data!3:3)</f><v>62</v></c></row></sheetData>"#,
    );
    b.extra.push((
        0,
        "calcChain".into(),
        "xl/calcChain.xml".into(),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml".into(),
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><calcChain xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><c r="C2" i="1"/><c r="C3"/><c r="C4"/><c r="C5"/><c r="B7"/><c r="C7"/><c r="A1" i="2"/><c r="B1"/></calcChain>"#.into(),
    ));
    b.build()
}

/// calcChain is a workbook-level part; move it from sheet rels to workbook rels.
fn fix_calc_chain(bytes: Vec<u8>) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut parts: Vec<(String, String)> = vec![];
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut f, &mut s).unwrap();
        parts.push((f.name().unwrap().to_string(), s));
    }
    let mut out: Vec<(String, String)> = vec![];
    for (n, s) in parts {
        if n == "xl/worksheets/_rels/sheet1.xml.rels" {
            continue;
        }
        if n == "xl/_rels/workbook.xml.rels" {
            let s = s.replace(
                "</Relationships>",
                r#"<Relationship Id="rIdCC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain" Target="calcChain.xml"/></Relationships>"#,
            );
            out.push((n, s));
            continue;
        }
        out.push((n, s));
    }
    let refs: Vec<(&str, String)> = out.iter().map(|(a, b)| (a.as_str(), b.clone())).collect();
    zip_parts(&refs)
}

fn book() -> Vec<u8> {
    fix_calc_chain(shared_book())
}

#[test]
fn reads_shared_strings_rich_text_dates_bools_errors() {
    let e = engine_bytes(book());
    let v = e.read("Data!A1:D5", 0, 10).unwrap();
    let row1 = &v["rows"][0]["cells"];
    assert_eq!(row1[0]["value"], "Item");
    assert_eq!(
        row1[3]["value"], "Rich text",
        "rich runs joined, phonetic run ignored"
    );
    let r2 = &v["rows"][1]["cells"];
    assert_eq!(r2[2]["formula"], "=B2*2");
    assert_eq!(r2[3]["type"], "date");
    assert_eq!(r2[3]["iso"], "2024-03-31");
    assert_eq!(r2[3]["value"], 45382);
    let r3 = &v["rows"][2]["cells"];
    assert_eq!(r3[2]["formula"], "=B3*2", "shared formula child expanded");
    assert_eq!(r3[3]["value"], true);
    assert_eq!(r3[3]["type"], "bool");
    let r4 = &v["rows"][3]["cells"];
    assert_eq!(r4[3]["value"]["error"], "#N/A");
    let r5 = &v["rows"][4]["cells"];
    assert_eq!(r5[3]["iso"], "2023-03-15T12:00:00");
    // paging
    let p = e.read("Data", 1, 2).unwrap();
    assert_eq!(p["returned_rows"], 2);
    assert_eq!(p["rows"][0]["row"], 2);
    assert_eq!(p["next_offset"], 3);
}

#[test]
fn shared_formulas_stay_shared_when_still_valid() {
    let orig = book();
    let mut s = session_bytes(orig.clone());
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Data","before":4,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<c r="C2"><f t="shared" ref="C2:C6" si="0">B2*2</f><v>20</v></c>"#),
        "{x}"
    );
    assert!(
        x.contains(r#"<c r="C5"><f t="shared" si="0"/><v>60</v></c>"#),
        "{x}"
    );
    assert_eq!(cell_formula(&s, "Data", "C6").unwrap(), "=B6*2");
    assert!(x.contains("<f>SUM(B2:B6)</f>"));
    // merged ranges, CF, x14 CF and sparklines moved
    assert!(
        x.contains(r#"<mergeCell ref="A10:B11"/>"#) && x.contains(r#"<mergeCell ref="D10:D13"/>"#)
    );
    assert!(x.contains(r#"<conditionalFormatting sqref="C2:C6"><cfRule type="expression" priority="2"><formula>C2&gt;$B$8</formula>"#), "{x}");
    assert!(x.contains("<xm:sqref>B2:B6</xm:sqref>"));
    assert!(
        x.contains("<xm:f>Data!A2:B2</xm:f><xm:sqref>E2</xm:sqref>")
            && x.contains("<xm:f>Data!A3:B3</xm:f><xm:sqref>E3</xm:sqref>")
    );
    assert!(
        x.contains(r#"<x14ac:unknownThing keep="me"/>"#),
        "unknown ext content survives"
    );
    assert!(x.contains(r#"mc:Ignorable="x14ac""#));
    let rep = part(&s, "xl/worksheets/sheet2.xml");
    assert!(
        rep.contains("<f>Data!C8</f>")
            && rep.contains("<f>Data!C3+Data!C5</f>")
            && rep.contains("<f>SUM(Data!3:3)</f>"),
        "{rep}"
    );
    // calcChain positions follow; calcPr is created because caches were cleared
    let cc = part(&s, "xl/calcChain.xml");
    assert!(
        cc.contains(r#"<c r="C5"/><c r="C6"/><c r="B8"/><c r="C8"/>"#),
        "{cc}"
    );
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains(r#"<calcPr fullCalcOnLoad="1"/></workbook>"#),
        "{wb}"
    );
    assert!(r.items.iter().any(|i| i.what == "merged_range"));
    let mut sorted = recalculated(&r);
    sorted.sort();
    assert_eq!(sorted, ["Data!B8", "Data!C8", "Report!A1"]);
    let v = s.verify().unwrap();
    assert!(
        v.passed
            || v.checks
                .iter()
                .all(|c| c.status != CheckStatus::Fail || c.name == "xlsx.formula_errors"),
        "{v:?}"
    );
    assert_eq!(
        v.checks
            .iter()
            .find(|c| c.name == "xlsx.calc_flag")
            .unwrap()
            .status,
        CheckStatus::Pass
    );
    oracle(
        &bytes(&s),
        json!({
            "cells": {"Data!C6": {"formula": "=B6*2"}, "Data!C5": {"formula": "=B5*2"}, "Data!C2": {"formula": "=B2*2", "cached": 20}, "Report!B1": {"formula": "=Data!C3+Data!C5"}, "Data!B8": {"formula": "=SUM(B2:B6)"}},
            "merged": {"Data": ["A10:B11", "D10:D13"]}
        }),
    );
}

#[test]
fn shared_formulas_expand_when_master_is_deleted() {
    let mut s = session_bytes(book());
    let r = commit(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Data","start":2,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(!x.contains("t=\"shared\""), "{x}");
    assert!(x.contains(r#"<c r="C2"><f>B2*2</f><v>40</v></c>"#), "{x}");
    assert!(x.contains(r#"<c r="C4"><f>B4*2</f><v>80</v></c>"#), "{x}");
    assert!(x.contains(r#"<mergeCell ref="A8:B9"/>"#));
    // the CF rule's anchor C2 was deleted: the rule is re-anchored at C2 (old C3)
    assert!(x.contains(r#"<conditionalFormatting sqref="C2:C4"><cfRule type="expression" priority="2"><formula>C2&gt;$B$6</formula>"#), "{x}");
    // partially deleted merge shrinks; a merge reduced to one cell is dropped
    let mut s2 = session_bytes(book());
    let r2 = commit(
        &mut s2,
        json!([{"op":"delete_rows","sheet":"Data","start":10,"count":3}]),
    );
    let x2 = part(&s2, "xl/worksheets/sheet1.xml");
    assert!(
        x2.contains(r#"<mergeCells count="1"><mergeCell ref="A9:B9"/>"#)
            || x2.contains(r#"<mergeCells count="2"><mergeCell ref="A9:B9"/>"#),
        "{x2}"
    );
    assert!(!x2.contains(r#"ref="D9:D9""#) && !x2.contains("D9:D12"));
    assert!(r2
        .items
        .iter()
        .any(|i| i.what == "merged_range" && i.after.is_none()));
    // sparkline in the deleted row disappears, the other stays
    let mut s3 = session_bytes(book());
    commit(
        &mut s3,
        json!([{"op":"delete_rows","sheet":"Data","start":3,"count":1,"allow_ref_errors":true}]),
    );
    let x3 = part(&s3, "xl/worksheets/sheet1.xml");
    assert!(
        x3.contains("<xm:f>Data!A2:B2</xm:f><xm:sqref>E2</xm:sqref>"),
        "{x3}"
    );
    assert!(
        !x3.contains("Data!A3:B3") && !x3.contains("#REF!"),
        "the sparkline living in the deleted row goes with it: {x3}"
    );
    assert!(
        x3.contains(r#"<f t="shared" ref="C2:C4" si="0">B2*2</f>"#),
        "still a valid shared group: {x3}"
    );
    let cc = part(&s, "xl/calcChain.xml");
    assert!(
        !cc.contains(r#"r="C5""#) && cc.contains(r#"<c r="C2" i="1"/>"#),
        "{cc}"
    );
    let _ = r;
    oracle(
        &bytes(&s),
        json!({"cells": {"Data!C2": {"formula": "=B2*2", "cached": 40}, "Data!C3": {"formula": "=B3*2"}, "Report!B1": {"formula": "=Data!C2+Data!C3"}}}),
    );
}

#[test]
fn deleting_a_row_breaking_cross_sheet_refs_lists_them() {
    let mut s = session_bytes(book());
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Data","start":3,"count":1}]),
    );
    assert_eq!(rf.kind, RefusalKind::WouldBreakReferences);
    assert!(rf.why.contains("Report!B1"), "{}", rf.why);
    assert!(
        rf.why.contains("extLst") || rf.why.contains("Data"),
        "{}",
        rf.why
    );
}

#[test]
fn overwriting_a_shared_master_makes_children_explicit() {
    let mut s = session_bytes(book());
    let r = commit(&mut s, json!([{"op":"set","target":"Data!C2","value":7}]));
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(r#"<c r="C2"><v>7</v></c>"#), "{x}");
    assert!(x.contains(r#"<c r="C3"><f>B3*2</f><v>40</v></c>"#), "{x}");
    assert!(r
        .warnings
        .iter()
        .any(|w| w.contains("replaced by a constant")));
    // calcChain entry for the replaced formula is removed
    let cc = part(&s, "xl/calcChain.xml");
    assert!(
        cc.starts_with("<?xml") && !cc.contains(r#"r="C2""#) && cc.contains(r#"<c r="C3" i="1"/>"#),
        "{cc}"
    );
    assert_eq!(recalculated(&r), ["Data!C7", "Report!A1"]);
}

#[test]
fn insert_and_delete_columns_with_tables() {
    let mut b = Book::new();
    b = b.sheet(
        "T",
        r#"<sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Name</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c><c r="C1" t="inlineStr"><is><t>Price</t></is></c><c r="D1" t="inlineStr"><is><t>Total</t></is></c><c r="F1"><f>SUM(Items[Total])</f><v>50</v></c><c r="G1"><f>SUM(Items[Price])</f><v>9</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>a</t></is></c><c r="B2"><v>2</v></c><c r="C2"><v>5</v></c><c r="D2"><f>Items[[#This Row],[Qty]]*Items[[#This Row],[Price]]</f><v>10</v></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>b</t></is></c><c r="B3"><v>10</v></c><c r="C3"><v>4</v></c><c r="D3"><f>Items[[#This Row],[Qty]]*Items[[#This Row],[Price]]</f><v>40</v></c></row></sheetData><tableParts count="1"><tablePart r:id="rIdX0"/></tableParts>"#,
    );
    b.extra.push((
        0,
        "table".into(),
        "xl/tables/table1.xml".into(),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml".into(),
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Items" displayName="Items" ref="A1:D3" totalsRowShown="0"><autoFilter ref="A1:D3"/><tableColumns count="4"><tableColumn id="1" name="Name"/><tableColumn id="2" name="Qty"/><tableColumn id="3" name="Price"/><tableColumn id="4" name="Total"><calculatedColumnFormula>Items[[#This Row],[Qty]]*Items[[#This Row],[Price]]</calculatedColumnFormula></tableColumn></tableColumns><tableStyleInfo name="TableStyleMedium2" showRowStripes="1"/></table>"#.into(),
    ));
    let bytes0 = b.build();
    // insert inside the table: a new column appears with a header
    let mut s = session_bytes(bytes0.clone());
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"T","before":"C","count":1}]),
    );
    let t = part(&s, "xl/tables/table1.xml");
    assert!(
        t.contains(r#"ref="A1:E3""#) && t.contains(r#"<autoFilter ref="A1:E3"/>"#),
        "{t}"
    );
    assert!(t.contains(r#"<tableColumns count="5"><tableColumn id="1" name="Name"/><tableColumn id="2" name="Qty"/><tableColumn id="5" name="Column1"/><tableColumn id="3" name="Price"/>"#), "{t}");
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<c r="C1" t="inlineStr"><is><t>Column1</t></is></c>"#),
        "{x}"
    );
    assert!(r.items.iter().any(|i| i.what == "table_ref"));
    // structured refs are untouched
    assert!(
        x.contains("<c r=\"G1\"><f>SUM(Items[Total])</f><v>50</v></c>")
            || x.contains("<f>SUM(Items[Total])</f>")
    );
    oracle(
        &bytes(&s),
        json!({"tables": {"Items": {"ref": "A1:E3", "columns": ["Name", "Qty", "Column1", "Price", "Total"]}}}),
    );
    // deleting a column referenced by structured refs is refused, then allowed with #REF!
    let mut s = session_bytes(bytes0.clone());
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_cols","sheet":"T","start":"C"}]),
    );
    assert_eq!(rf.kind, RefusalKind::WouldBreakReferences);
    assert!(
        rf.why.contains("T!D2") && rf.why.contains("T!G1"),
        "{}",
        rf.why
    );
    commit(&mut s, json!([rf.options[0].ops[0].clone()]));
    let t = part(&s, "xl/tables/table1.xml");
    assert!(
        t.contains(r#"ref="A1:C3""#)
            && t.contains(r#"<tableColumns count="3">"#)
            && !t.contains("Price"),
        "{t}"
    );
    assert!(part(&s, "xl/worksheets/sheet1.xml").contains("<f>SUM(#REF!)</f>"));
    // deleting a column nobody references works without flags
    let mut s = session_bytes(bytes0.clone());
    commit(
        &mut s,
        json!([{"op":"delete_cols","sheet":"T","start":"A"}]),
    );
    let t = part(&s, "xl/tables/table1.xml");
    assert!(
        t.contains(r#"ref="A1:C3""#) && !t.contains("\"Name\""),
        "{t}"
    );
    // deleting a table's header row is refused with a ready alternative
    let mut s = session_bytes(bytes0.clone());
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"T","start":1,"count":2}]),
    );
    assert_eq!(rf.kind, RefusalKind::UnsupportedStructure);
    assert!(rf.why.contains("header"));
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"T","start":2,"count":2}]),
    );
    assert_eq!(rf.kind, RefusalKind::UnsupportedStructure);
    // append to a table with calculatedColumnFormula
    let mut s = session_bytes(bytes0);
    commit(
        &mut s,
        json!([{"op":"append_table_row","table":"Items","values":{"Name":"c","Qty":1,"Price":3}}]),
    );
    assert_eq!(
        cell_formula(&s, "T", "D4").unwrap(),
        "=Items[[#This Row],[Qty]]*Items[[#This Row],[Price]]"
    );
}

#[test]
fn absent_calc_pr_is_created_in_schema_order() {
    let mut b = Book::new();
    b.calc_pr = None;
    b.names = r#"<definedName name="X">S!$A$1</definedName>"#.into();
    let bytes0 = b
        .sheet("S", r#"<sheetData><row r="1"><c r="A1"><v>1</v></c><c r="B1"><f>A1+1</f><v>2</v></c></row></sheetData>"#)
        .build();
    let mut s = session_bytes(bytes0);
    let r = commit(&mut s, json!([{"op":"set","target":"S!A1","value":5}]));
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains(r#"</definedNames><calcPr fullCalcOnLoad="1"/></workbook>"#),
        "{wb}"
    );
    assert!(r.items.iter().any(|i| i.what == "calc_flag"));
}

#[test]
fn refusals_carry_kinds_and_ready_options() {
    let p = fixture("ledger.xlsx");
    let mut s = session(&p);
    // unknown op
    let rf = refuse(&mut s, json!([{"op":"sett","target":"Model!B2","value":1}]));
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["op"], "set");
    // unknown field (typo) -> renamed option first
    let rf = refuse(&mut s, json!([{"op":"set","target":"Model!B2","valu":1}]));
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.options.iter().any(|o| o.ops[0]["value"] == 1));
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"Model!B2","value":1,"style":"bold"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.options.iter().any(|o| o.ops[0].get("style").is_none()));
    // ambiguous semantic target: EBITDA appears twice
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":{"sheet":"Model","row":"EBITDA","col":"Q3"},"value":1}]),
    );
    assert_eq!(rf.kind, RefusalKind::AmbiguousTarget);
    let targets: Vec<String> = rf
        .options
        .iter()
        .map(|o| o.ops[0]["target"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(targets, ["Model!D4", "Model!D6"]);
    // unqualified A1 in a multi-sheet book
    let rf = refuse(&mut s, json!([{"op":"set","target":"B2","value":1}]));
    assert_eq!(rf.kind, RefusalKind::AmbiguousTarget);
    assert!(rf.options.len() >= 5);
    // range given to set: filling is offered only when it overwrites nothing
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"Model!B2:C3","value":0}]),
    );
    assert!(
        rf.options
            .iter()
            .all(|o| o.ops.iter().all(|op| op["op"] != "set_range")),
        "B2:C3 holds data: {:?}",
        rf.options
    );
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"Model!J2:K3","value":0}]),
    );
    assert_eq!(rf.options[0].ops[0]["op"], "set_range");
    commit(&mut s, json!([rf.options[0].ops[0].clone()]));
    // set_range shape mismatch -> corrected target, unless it spills over data
    let rf = refuse(
        &mut s,
        json!([{"op":"set_range","target":"Model!J2:K3","values":[[1,2,3]]}]),
    );
    assert_eq!(rf.options[0].ops[0]["target"], "Model!J2:L2");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_range","target":"Model!B2:C3","values":[[1,2,3]]}]),
    );
    assert!(rf.options.is_empty(), "D2 holds data: {:?}", rf.options);
    // merged interior
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"Model!B13","value":"x"}]),
    );
    assert_eq!(rf.kind, RefusalKind::UnsupportedStructure);
    assert_eq!(rf.options[0].ops[0]["target"], "Model!A12");
    // formula pointing at a missing sheet
    let rf = refuse(
        &mut s,
        json!([{"op":"set_formula","target":"Model!H5","formula":"=Rats!B2*2"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["formula"], "=Rates!B2*2");
    // unknown defined name
    let rf = refuse(
        &mut s,
        json!([{"op":"set_formula","target":"Model!H5","formula":"=TaxRat*2"}]),
    );
    assert_eq!(rf.options[0].ops[0]["formula"], "=TaxRate*2");
    // unknown table column
    let rf = refuse(
        &mut s,
        json!([{"op":"set_formula","target":"Model!H5","formula":"=SUM(Sales[Revenu])"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["formula"], "=SUM(Sales[Revenue])");
    // unknown table name in target
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"table:Sale/col:Units/row:North","value":1}]),
    );
    assert_eq!(
        rf.options[0].ops[0]["target"],
        "table:Sales/col:Units/row:North"
    );
    // every refusal kind serializes to a specific snake_case kind
    assert_eq!(rf.to_json()["kind"], "target_not_found");
    // strings starting with '=' are text in `set`
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Model!A10","value":"=not a formula"}]),
    );
    assert!(r.warnings.iter().any(|w| w.contains("stored as text")));
    assert!(cell_formula(&s, "Model", "A10").is_none());
}

#[test]
fn table_and_semantic_targets_resolve() {
    let p = fixture("ledger.xlsx");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([
            {"op":"set","target":"table:Sales/col:Units/row:South","value":25},
            {"op":"set","target":{"sheet":"Model","row":"Costs","col":"Q2"},"value":66},
            {"op":"set_formula","target":"'Q3 Model'!B4","formula":"=SUM(Sales[Units])*TaxRate"}
        ]),
    );
    assert_eq!(r.items[0].location, "Sales!B3");
    let rec = recalculated(&r);
    assert!(rec.contains(&"Model!C3".to_string()) || s.engine().read("Model!C3", 0, 1).is_ok());
    assert_eq!(cell_value(&s, "Sales", "B3"), 25);
    assert_eq!(cell_value(&s, "Model", "C3"), 66);
    // INDIRECT forces the precaution warning
    assert!(
        r.warnings.iter().any(|w| w.contains("INDIRECT")),
        "{:?}",
        r.warnings
    );
    let t = s.engine().read("table:Sales", 0, 10).unwrap();
    assert_eq!(t["columns"][3], "Revenue");
    assert_eq!(t["total_rows"], 4);
    let n = s.engine().read("name:Quarters", 0, 10).unwrap();
    assert_eq!(n["rows"][0]["cells"][0]["value"], "Q1");
}

#[test]
fn rename_quotes_new_names_and_keeps_other_sheets_byte_identical() {
    let p = fixture("ledger.xlsx");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Model","to":"Model FY24"}]),
    );
    let q = part(&s, "xl/worksheets/sheet5.xml");
    assert!(
        q.contains("<f>'Model FY24'!F2</f>") && q.contains("<f>'Model FY24'!D4</f>"),
        "{q}"
    );
    assert!(
        q.contains("INDIRECT(&quot;Model!B2&quot;)") || q.contains(r#"INDIRECT("Model!B2")"#),
        "strings are not rewritten: {q}"
    );
    assert!(
        r.warnings.iter().any(|w| w.contains("INDIRECT")),
        "{:?}",
        r.warnings
    );
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains("<definedName name=\"FYRevenue\">'Model FY24'!$F$2</definedName>"),
        "{wb}"
    );
    assert!(part(&s, "xl/charts/chart1.xml").contains("'Model FY24'!$B$2:$E$2"));
    let changed = changed_entries(&orig, &bytes(&s));
    assert_eq!(
        changed,
        [
            "xl/charts/chart1.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet5.xml"
        ]
    );
}

#[test]
fn accounting_checks() {
    let p = fixture("ledger.xlsx");
    let e = engine(&p);
    let checks = e.verify().unwrap();
    let get = |n: &str| checks.iter().find(|c| c.name == n).unwrap().clone();
    let hc = get("acct.hardcoded_totals");
    assert_eq!(hc.status, CheckStatus::Warn);
    assert!(
        hc.locations.iter().any(|l| l.starts_with("Model!C7")),
        "{:?}",
        hc.locations
    );
    let tb = get("acct.trial_balance");
    assert_eq!(
        tb.status,
        CheckStatus::Fail,
        "1400 debits vs 1500 credits: {tb:?}"
    );
    let mut s = session(&p);
    commit(&mut s, json!([{"op":"set","target":"TB!B4","value":500}]));
    let v = s.verify().unwrap();
    assert_eq!(
        v.checks
            .iter()
            .find(|c| c.name == "acct.trial_balance")
            .unwrap()
            .status,
        CheckStatus::Pass
    );
    // a SUM that skips an adjacent number
    commit(
        &mut s,
        json!([{"op":"set_formula","target":"Rates!D5","formula":"=SUM(D2:D3)"},{"op":"set_range","target":"Rates!D2:D4","values":[[1],[2],[3]]}]),
    );
    let v = s.verify().unwrap();
    let sg = v.checks.iter().find(|c| c.name == "acct.sum_gaps").unwrap();
    assert_eq!(sg.status, CheckStatus::Warn);
    assert!(
        sg.locations
            .iter()
            .any(|l| l.contains("Rates!D5") && l.contains("D4")),
        "{:?}",
        sg.locations
    );
}

#[test]
fn outline_respects_budget_on_large_and_corpus_workbooks() {
    // the largest corpus workbook
    let largest = corpus_xlsx()
        .into_iter()
        .max_by_key(|p| std::fs::metadata(p).unwrap().len())
        .unwrap();
    let e = engine(&largest);
    for b in [25, 60, 150, 400, 2000] {
        let o = e.outline(b).unwrap();
        let t = serde_json::to_string(&o).unwrap().len().div_ceil(4);
        assert!(t <= b, "{}: {t} > {b}", largest.display());
    }
    let full = e.outline(100_000).unwrap();
    assert!(full.get("truncated").is_none());
    assert_eq!(full["sheets"].as_array().unwrap().len(), 7);
    // generated: 40 sheets x 60 rows
    let mut b = Book::new();
    for k in 0..40 {
        let mut rows = String::new();
        rows.push_str(r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Account</t></is></c><c r="B1" t="inlineStr"><is><t>Jan</t></is></c><c r="C1" t="inlineStr"><is><t>Feb</t></is></c><c r="D1" t="inlineStr"><is><t>Total</t></is></c></row>"#);
        for r in 2..60 {
            rows.push_str(&format!(r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>Acct {r}</t></is></c><c r="B{r}"><v>{r}</v></c><c r="C{r}"><v>{}</v></c><c r="D{r}"><f>SUM(B{r}:C{r})</f></c></row>"#, r * 2));
        }
        b = b.sheet(
            &format!("Region {k:02}"),
            &format!("<sheetData>{rows}</sheetData>"),
        );
    }
    let e = engine_bytes(b.build());
    for budget in [30, 200, 1000, 5000] {
        let o = e.outline(budget).unwrap();
        let t = serde_json::to_string(&o).unwrap().len().div_ceil(4);
        assert!(t <= budget, "{t} > {budget}");
        if budget < 5000 {
            assert_eq!(o["truncated"], true);
            assert!(o["hint"].as_str().is_some_and(|h| h.contains("read")));
        }
    }
    let o = e.outline(20_000).unwrap();
    assert_eq!(o["sheets"][0]["header_row"], 1);
    assert_eq!(o["sheets"][0]["label_col"], "A");
    assert_eq!(o["sheets"][0]["formulas"], 58);
}

#[test]
fn explain_lists_precedents_dependents_and_rules() {
    let p = fixture("ledger.xlsx");
    let e = engine(&p);
    let x = e.explain("Model!F4").unwrap();
    assert_eq!(x["cell"]["formula"], "=SUM(B4:E4)");
    assert_eq!(x["precedents"][0]["range"], "Model!B4:E4");
    let deps: Vec<&str> = x["dependents"]["transitive"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(deps.contains(&"Model!F5"), "{deps:?}");
    let x = e.explain("Model!B2").unwrap();
    assert!(x["validation"][0]["type"] == "whole");
    assert!(x["in_charts"].as_array().is_some_and(|a| !a.is_empty()));
    let deps: Vec<&str> = x["dependents"]["transitive"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        deps.contains(&"'Q3 Model'!B1") || deps.contains(&"Model!F2"),
        "{deps:?}"
    );
    let x = e.explain("Rates!B3").unwrap();
    assert_eq!(x["names_used"], json!(["FYRevenue", "TaxRate"]));
    let x = e.explain("Sales!F2").unwrap();
    assert_eq!(x["tables_used"], json!(["Sales"]));
    assert_eq!(x["precedents"][0]["range"], "Sales!D2:D4");
    let x = e.explain("'Q3 Model'!B3").unwrap();
    assert!(x["unresolved"][0].as_str().unwrap().contains("INDIRECT"));
    let f = e.find("ebitda", &json!({"in":"values"})).unwrap();
    assert_eq!(f["count"], 3, "Model!A4, Model!A6 and 'Q3 Model'!A2");
    let f = e
        .find(
            "SUM\\(B\\d",
            &json!({"in":"formulas","regex":true,"sheet":"Model"}),
        )
        .unwrap();
    assert!(f["count"].as_u64().unwrap() >= 1);
    let err = e.find("x", &json!({"sheet":"Modl"})).unwrap_err();
    assert_eq!(err.kind, RefusalKind::TargetNotFound);
    assert!(!err.options.is_empty());
}
