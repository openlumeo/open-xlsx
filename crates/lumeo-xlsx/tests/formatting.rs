//! Formatting ops (copy_format, set_style, set_number_format), protection
//! handling and style inheritance for inserted rows/columns, on the Paper
//! corpus and on generated workbooks: our parser, raw byte comparison of
//! untouched parts, and (when uv is available) openpyxl.

mod common;
use common::*;
use lumeo_core::{Cause, RefusalKind};
use serde_json::json;

fn style_items(r: &lumeo_core::Receipt) -> Vec<&lumeo_core::ItemChange> {
    items(r, "style")
}

#[test]
fn copy_format_all_reuses_the_source_style_and_touches_only_the_sheet() {
    let p = corpus("copy-format-extension");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3:B5"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(r#"<c r="B3" t="n" s="1"><v>77</v></c>"#), "{x}");
    assert!(
        x.contains(r#"<c r="B4" s="1"><f>B3*2</f><v>154</v></c>"#),
        "cache kept: {x}"
    );
    assert!(x.contains(r#"<c r="B5" s="1" t="inlineStr">"#), "{x}");
    let out = bytes(&s);
    assert_eq!(
        changed_entries(&orig, &out),
        ["xl/worksheets/sheet1.xml"],
        "styles.xml is untouched when the source style is reused"
    );
    assert_eq!(recalculated(&r), Vec::<String>::new());
    let st = style_items(&r);
    assert_eq!(st.len(), 3);
    assert!(st.iter().all(|i| i.cause == Cause::Requested));
    assert_eq!(st[0].before.as_ref().unwrap()["number_format"], "General");
    assert_eq!(st[0].after.as_ref().unwrap()["number_format"], "$#,##0.00");
    assert_eq!(st[0].after.as_ref().unwrap()["xf"], 1);
    oracle(
        &out,
        json!({
            "styles": {
                "Inputs!B3": {"number_format": "$#,##0.00", "bold": true, "fill": "004472C4", "horizontal": "right", "locked": false},
                "Inputs!B5": {"number_format": "$#,##0.00", "bold": true}
            },
            "cells": {"Inputs!B4": {"formula": "=B3*2", "cached": 154}},
            "validations": {"Inputs": ["B3:B5"]},
            "row_heights": {"Inputs": {"3": 23.0, "5": 31.0}},
            "col_widths": {"Inputs": {"B": 22.0}}
        }),
    );
}

#[test]
fn partial_copy_appends_one_xf_and_keeps_every_existing_index() {
    let p = corpus("copy-format-extension");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let before = part(&s, "xl/styles.xml");
    commit(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3","what":["number_format","border"]}]),
    );
    let after = part(&s, "xl/styles.xml");
    let new_xf = r#"<xf numFmtId="164" fontId="0" fillId="0" borderId="1" pivotButton="0" quotePrefix="0" xfId="0" applyNumberFormat="1" applyBorder="1"/>"#;
    let expect = before
        .replace(r#"<cellXfs count="3">"#, r#"<cellXfs count="4">"#)
        .replace("</cellXfs>", &format!("{new_xf}</cellXfs>"));
    assert_eq!(after, expect, "only the count and one appended xf differ");
    assert!(part(&s, "xl/worksheets/sheet1.xml").contains(r#"<c r="B3" t="n" s="3">"#));
    let out = bytes(&s);
    assert_eq!(
        changed_entries(&orig, &out),
        ["xl/styles.xml", "xl/worksheets/sheet1.xml"]
    );
    // the same partial copy again reuses the appended xf
    let r = commit(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3","what":["number_format","border"]}]),
    );
    assert!(style_items(&r).is_empty());
    assert!(
        r.warnings.iter().any(|w| w.contains("already has")),
        "{:?}",
        r.warnings
    );
    assert_eq!(part(&s, "xl/styles.xml"), after);
    oracle(
        &out,
        json!({"styles": {"Inputs!B3": {"number_format": "$#,##0.00", "bold": false, "border": "thin", "fill": null}}}),
    );
}

#[test]
fn copy_format_tiles_a_source_range() {
    let p = corpus("copy-format-extension");
    let mut s = session(&p);
    // B2:B3 = (s1, s0) tiled over B2:B5 -> s1, s0, s1, s0
    commit(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2:B3","to":"Inputs!B2:B5"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(r#"<c r="B3" t="n"><v>77</v></c>"#), "{x}");
    assert!(x.contains(r#"<c r="B4" s="1">"#), "{x}");
    assert!(
        x.contains(r#"<c r="B5" t="inlineStr">"#),
        "s removed for the default style: {x}"
    );
}

#[test]
fn formatting_ops_validate_before_mutating() {
    let p = corpus("copy-format-extension");
    let mut s = session(&p);
    let rf = refuse(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3","what":["colour"]}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"copy_format","form":"Inputs!B2","to":"Inputs!B3"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert!(rf.options.iter().any(|o| o.ops[0].get("from").is_some()));
    let rf = refuse(&mut s, json!([{"op":"set_style","target":"Inputs!B3"}]));
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["bold"], true);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_style","target":"Inputs!B3","horizontal":"centre"}]),
    );
    assert_eq!(rf.options[0].ops[0]["horizontal"], "center");
    let rf = refuse(
        &mut s,
        json!([{"op":"set_number_format","target":"Inputs!B3","format":"\"abc"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_style","target":"Inputs!B3","fill":"yellowish"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let rf = refuse(
        &mut s,
        json!([{"op":"copy_format","from":"Nope!B2","to":"Inputs!B3"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    let rf = refuse(
        &mut s,
        json!([{"op":"set_style","target":"Inputs!A1:XFD1048576","bold":true}]),
    );
    assert_eq!(rf.kind, RefusalKind::UnsupportedStructure);
    assert!(rf.options[0].ops[0]["target"]
        .as_str()
        .unwrap()
        .ends_with("A1:B5"));
    // nothing was written by any refused op
    assert_eq!(
        bytes(&s),
        std::fs::read(&p).unwrap(),
        "refusals leave the file as it was"
    );
}

#[test]
fn set_style_and_set_number_format_append_components() {
    let p = corpus("copy-format-extension");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([
            {"op":"set_number_format","target":"Inputs!B3","format":"0.00%"},
            {"op":"set_style","target":"Inputs!B4","bold":true,"italic":true,"font_color":"#C00000","fill":"#FFF2CC","border":"thin","horizontal":"center","font_size":12}
        ]),
    );
    let st = part(&s, "xl/styles.xml");
    let before = String::from_utf8(
        lumeo_core::Package::open_bytes(orig.clone())
            .unwrap()
            .part("xl/styles.xml")
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    // 0.00% is built-in format 10: no numFmt entry is added
    assert!(st.contains(r#"<numFmts count="1">"#), "{st}");
    assert!(st.contains(r#"<xf numFmtId="10" fontId="0" fillId="0" borderId="0" pivotButton="0" quotePrefix="0" xfId="0" applyNumberFormat="1"/>"#), "{st}");
    assert!(st.contains(r#"<fonts count="4">"#), "{st}");
    assert!(st.contains(r#"<fills count="4">"#), "{st}");
    assert!(st.contains(r#"<cellXfs count="5">"#), "{st}");
    assert!(
        st.contains(r#"<border><left style="thin" /><right style="thin" /><top style="thin" /><bottom style="thin" /></border></borders>"#),
        "an identical existing border is reused: {st}"
    );
    // every existing font/fill/xf keeps its bytes and position
    let head = &before[..before.find("<fonts").unwrap()];
    assert!(st.starts_with(head));
    let colors = &before[before.find("<colors>").unwrap()..];
    assert!(st.ends_with(colors));
    assert_eq!(style_items(&r).len(), 2);
    let out = bytes(&s);
    assert_eq!(
        changed_entries(&orig, &out),
        ["xl/styles.xml", "xl/worksheets/sheet1.xml"]
    );
    oracle(
        &out,
        json!({"styles": {
            "Inputs!B3": {"number_format": "0.00%", "bold": false},
            "Inputs!B4": {"number_format": "General", "bold": true, "italic": true, "font_color": "FFC00000", "fill": "FFFFF2CC", "border": "thin", "horizontal": "center", "font_size": 12.0}
        },
        "cells": {"Inputs!B4": {"cached": 154}}}),
    );
}

#[test]
fn protected_sheet_formatting_needs_acknowledgement_and_keeps_protection() {
    let p = corpus("protected-input-format-update");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let op = json!({"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3:B4"});
    let rf = refuse(&mut s, json!([op.clone()]));
    assert_eq!(rf.kind, RefusalKind::ProtectedContent);
    assert!(rf.why.contains("formatCells"), "{}", rf.why);
    assert!(rf.why.contains("2 unlocked and 0 locked"), "{}", rf.why);
    assert!(rf.location.as_deref().unwrap().contains("Inputs!B3:B4"));
    let fix = rf.options.last().unwrap().ops.clone();
    assert_eq!(fix[0]["acknowledge_protection"], true);
    let prot_before = {
        let x = part(&s, "xl/worksheets/sheet1.xml");
        x[x.find("<sheetProtection").unwrap()..x.find("<pageMargins").unwrap()].to_string()
    };
    let r = commit(&mut s, json!(fix));
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(&prot_before), "protection is unchanged");
    assert!(x.contains(r#"<c r="B3" s="1" t="n"><v>500</v></c>"#), "{x}");
    assert!(r
        .warnings
        .iter()
        .any(|w| w.contains("protection was left unchanged")));
    let out = bytes(&s);
    assert_eq!(changed_entries(&orig, &out), ["xl/worksheets/sheet1.xml"]);
    oracle(
        &out,
        json!({"protected": {"Inputs": true},
               "styles": {"Inputs!B3": {"number_format": "$#,##0", "locked": false, "fill": "00FFF2CC"},
                          "Inputs!C3": {"locked": true}}}),
    );
}

#[test]
fn locking_changes_on_protected_sheets_are_never_silent() {
    let p = corpus("protected-input-format-update");
    let mut s = session(&p);
    // C2's style (default) is locked: copying it onto the unlocked input B3 would lock it
    let rf = refuse(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!C2","to":"Inputs!B3"}]),
    );
    assert_eq!(rf.kind, RefusalKind::ProtectedContent);
    assert!(rf.why.contains("locked/hidden setting of B3"), "{}", rf.why);
    let safer = &rf.options[0].ops[0];
    assert!(!safer["what"]
        .as_array()
        .unwrap()
        .contains(&json!("protection")));
    assert_eq!(
        safer["acknowledge_protection"], true,
        "formatCells is blocked too"
    );
    commit(&mut s, json!([safer.clone()]));
    assert_eq!(
        s.engine().read("Inputs!B3", 0, 1).unwrap()["rows"][0]["cells"][0]["value"],
        500
    );
    let st = part(&s, "xl/styles.xml");
    assert!(
        st.contains(r#"applyFill="1" applyBorder="1" applyAlignment="1"><protection locked="0" hidden="0" /></xf></cellXfs>"#),
        "B3 stays unlocked: {st}"
    );
    // set_style locked=false on a locked cell: refused, then acknowledged
    let rf = refuse(
        &mut s,
        json!([{"op":"set_style","target":"Inputs!C3","locked":false,"bold":true}]),
    );
    assert!(rf.why.contains("C3"), "{}", rf.why);
    assert!(rf.options[0].ops[0].get("locked").is_none());
    let r = commit(
        &mut s,
        json!([{"op":"set_style","target":"Inputs!C3","locked":false,"acknowledge_protection":true}]),
    );
    assert!(r
        .warnings
        .iter()
        .any(|w| w.contains("locked/hidden setting changed on C3")));
    // locked value cells: refused with an acknowledgement option, then written with a warning
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"Inputs!A2","value":"Support"}]),
    );
    assert_eq!(rf.kind, RefusalKind::ProtectedContent);
    assert_eq!(
        rf.options.last().unwrap().ops[0]["acknowledge_protection"],
        true
    );
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Inputs!A2","value":"Support","acknowledge_protection":true}]),
    );
    assert!(r.warnings.iter().any(|w| w.contains("locked cell(s) A2")));
}

#[test]
fn unprotected_sheets_format_without_acknowledgement() {
    let p = corpus("copy-format-extension");
    let mut s = session(&p);
    // B2 is unlocked; copying it changes B3's locked flag, but the sheet is not protected
    let r = commit(
        &mut s,
        json!([{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3"}]),
    );
    assert!(r.warnings.iter().all(|w| !w.contains("protect")));
}

#[test]
fn inserted_rows_inherit_the_row_above_by_default() {
    let p = corpus("revenue-plan-row-insertion");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":6}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"</row><row r="6"><c r="C6" s="4"/><c r="D6" s="4"/></row><row r="7">"#),
        "{x}"
    );
    let st = style_items(&r);
    assert_eq!(st.len(), 1);
    assert_eq!(st[0].cause, Cause::SideEffect);
    assert_eq!(st[0].location, "'Revenue Plan'!6:6");
    assert_eq!(st[0].after.as_ref().unwrap()["source"], "5:5");
    assert_eq!(st[0].after.as_ref().unwrap()["cells"], json!(["C6", "D6"]));
    let out = bytes(&s);
    let changed = changed_entries(&orig, &out);
    assert!(
        !changed.contains(&"xl/styles.xml".to_string()),
        "{changed:?}"
    );
    oracle(
        &out,
        json!({"styles": {"'Revenue Plan'!C6": {"number_format": "$#,##0.00"}, "'Revenue Plan'!D7": {"number_format": "$#,##0.00"}},
               "cf": {"Revenue Plan": ["D5:D7"]}, "validations": {"Revenue Plan": ["B5:B7"]}}),
    );

    // below: the new row takes the old row 7 (Total, now row 8)
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":7,"format_from":"below"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<row r="7"><c r="A7" s="1"/><c r="D7" s="4"/></row><row r="8">"#),
        "{x}"
    );

    // none: no new cells at all
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":6,"format_from":"none"}]),
    );
    assert!(!part(&s, "xl/worksheets/sheet1.xml").contains("<row r=\"6\"><c r=\"C6\""));
    assert!(style_items(&r).is_empty());

    let rf = refuse(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":6,"format_from":"left"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["format_from"], "above");
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Revenue Plan","start":6,"format_from":"above"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
}

fn styles_xml() -> String {
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="$#,##0.00"/></numFmts><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#.into()
}

fn dims_book() -> Vec<u8> {
    let mut b = Book::new();
    b.styles = Some(styles_xml());
    b = b.sheet(
        "Plan",
        r#"<dimension ref="A1:D3"/><cols><col min="1" max="1" width="30" customWidth="1"/><col min="2" max="2" width="14.5" style="1" customWidth="1"/><col min="4" max="5" width="9" customWidth="1"/></cols><sheetData><row r="1" s="2" customFormat="1"><c r="A1" s="2"><v>1</v></c><c r="B1" s="2"><v>2</v></c></row><row r="2" ht="30" customHeight="1"><c r="A2"><v>3</v></c><c r="B2" s="1"><v>4.5</v></c><c r="D2" s="1"><v>5</v></c></row><row r="3"><c r="B3"><f>SUM(B1:B2)</f><v>6.5</v></c></row></sheetData>"#,
    );
    b.build()
}

#[test]
fn inserted_rows_take_height_and_row_style_columns_take_width() {
    let orig = dims_book();
    let mut s = session_bytes(orig.clone());
    commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":3,"count":2}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<row r="3" ht="30" customHeight="1"><c r="B3" s="1"/><c r="D3" s="1"/></row><row r="4" ht="30" customHeight="1"><c r="B4" s="1"/><c r="D4" s="1"/></row><row r="5"><c r="B5"><f>SUM(B1:B2)</f>"#),
        "{x}"
    );
    // a row style is inherited too
    let mut s = session_bytes(orig.clone());
    commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Plan","before":2}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<row r="2" s="2" customFormat="1"><c r="A2" s="2"/><c r="B2" s="2"/></row>"#),
        "{x}"
    );

    // columns: left neighbour B (width 14.5, style 1) gives a new <col> for C
    let mut s = session_bytes(orig.clone());
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Plan","before":"C"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<col min="2" max="2" width="14.5" style="1" customWidth="1"/><col min="3" max="3" width="14.5" style="1" customWidth="1"/><col min="5" max="6" width="9" customWidth="1"/>"#),
        "{x}"
    );
    assert!(
        x.contains(r#"<c r="B2" s="1"><v>4.5</v></c><c r="C2" s="1"/><c r="E2" s="1">"#),
        "{x}"
    );
    let st = style_items(&r);
    assert_eq!(st[0].after.as_ref().unwrap()["col"]["width"], "14.5");
    let out = bytes(&s);
    assert_eq!(changed_entries(&orig, &out), ["xl/worksheets/sheet1.xml"]);
    oracle(
        &out,
        json!({"col_widths": {"Plan": {"B": 14.5, "C": 14.5}},
               "styles": {"Plan!C2": {"number_format": "$#,##0.00"}, "Plan!C1": {"bold": true}}}),
    );

    // right neighbour; inserting inside a multi-column <col> span keeps the span
    let mut s = session_bytes(orig.clone());
    commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Plan","before":"A","format_from":"right"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<cols><col min="1" max="1" width="30" customWidth="1"/><col min="2" max="2" width="30" customWidth="1"/>"#),
        "{x}"
    );
    assert!(
        x.contains(r#"<row r="2" ht="30" customHeight="1"><c r="B2"><v>3</v></c>"#),
        "{x}"
    );
    let mut s = session_bytes(orig.clone());
    commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Plan","before":"E"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<col min="4" max="6" width="9" customWidth="1"/></cols>"#),
        "{x}"
    );
    oracle(
        &bytes(&s),
        json!({"row_heights": {"Plan": {"2": 30.0}}, "cells": {"Plan!B3": {"formula": "=SUM(B1:B2)"}}}),
    );
}

#[test]
fn appended_table_rows_still_take_the_row_above() {
    // append_table_row inserts through insert_rows; the inherited styles and
    // the row's own writes agree
    let mut b = Book::new();
    b.styles = Some(styles_xml());
    b = b.sheet(
        "T",
        r#"<dimension ref="A1:B4"/><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Amount</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>a</t></is></c><c r="B2" s="1"><v>1</v></c></row><row r="3"><c r="A3" t="inlineStr"><is><t>Total</t></is></c><c r="B3" s="2"><f>SUBTOTAL(109,B2:B2)</f><v>1</v></c></row></sheetData><tableParts count="1"><tablePart r:id="rIdX0"/></tableParts>"#,
    );
    b.extra.push((
        0,
        "table".into(),
        "xl/tables/table1.xml".into(),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml".into(),
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Items" displayName="Items" ref="A1:B3" totalsRowCount="1"><autoFilter ref="A1:B2"/><tableColumns count="2"><tableColumn id="1" name="Item" totalsRowLabel="Total"/><tableColumn id="2" name="Amount" totalsRowFunction="sum"/></tableColumns><tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/></table>"#.into(),
    ));
    let mut s = session_bytes(b.build());
    commit(
        &mut s,
        json!([{"op":"append_table_row","table":"Items","values":{"Item":"b","Amount":2}}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(r#"<c r="B3" s="1"><v>2</v></c>"#), "{x}");
    assert!(part(&s, "xl/tables/table1.xml").contains(r#"ref="A1:B4""#));
}
