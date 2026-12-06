//! Read targets beyond cells (`pivots`, `styles:`, `tables`, `parts`,
//! `part:`), the aliases agents guess, and the refusal for anything else.
//! The workbooks are generated in tests/common.

mod common;
use common::*;
use lumeo_core::{FormatEngine, RefusalKind};
use serde_json::json;

#[test]
fn pivots_lists_range_source_and_fields() {
    let e = engine_bytes(pivot_book());
    let v = e.read("pivots", 0, 0).unwrap();
    let list = v["pivots"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(
        list[0],
        json!({
            "name": "SalesPivot", "sheet": "Report", "range": "A3:C6", "source": "Data!A1:D5",
            "rows": ["Region"], "cols": ["Product"], "values": ["Sum of Amount"],
            "filters": ["Quarter"], "cache": "xl/pivotCache/pivotCacheDefinition1.xml",
        })
    );
    // a table source is named as a target; the "Values" pseudo-field (-2) is not a field
    assert_eq!(list[1]["source"], "table:Orders");
    assert_eq!(list[1]["rows"], json!(["Item"]));
    assert!(list[1].get("cols").is_none(), "{}", list[1]);
    assert!(v["note"].as_str().unwrap().contains("source"));
    // per sheet, and the spellings agents tried
    assert_eq!(
        e.read("pivots:Report", 0, 0).unwrap()["pivots"],
        v["pivots"]
    );
    assert_eq!(e.read("pivots:Data", 0, 0).unwrap()["pivots"], json!([]));
    assert_eq!(e.read("pivot:all", 0, 0).unwrap()["pivots"], v["pivots"]);
    // every source can be read as given
    assert_eq!(e.read("Data!A1:D5", 0, 0).unwrap()["total_rows"], 5);
    assert_eq!(e.read("table:Orders", 0, 0).unwrap()["total_rows"], 3);
    // the outline names each pivot, and explain says when cells belong to one
    let o = e.outline(4000).unwrap();
    assert_eq!(
        o["pivots"][0],
        json!({"name": "SalesPivot", "range": "Report!A3:C6", "source": "Data!A1:D5"})
    );
    assert_eq!(e.outline(150).unwrap()["pivots_count"], 2);
    assert_eq!(
        e.explain("Report!B4").unwrap()["in_pivots"][0]["name"],
        "SalesPivot"
    );
    assert!(e.explain("Report!E1").unwrap().get("in_pivots").is_none());
    assert!(!e.package().is_dirty(), "reads never modify the package");
}

fn styled_book() -> Vec<u8> {
    let mut b = Book::new();
    b.styles = Some(STYLES.into());
    let header: String = ["A1", "B1", "C1"]
        .iter()
        .map(|r| format!(r#"<c r="{r}" s="1" t="inlineStr"><is><t>H</t></is></c>"#))
        .collect();
    let mut rows = format!(r#"<row r="1">{header}</row>"#);
    for r in 2..=4 {
        rows.push_str(&format!(
            r#"<row r="{r}">{}<c r="B{r}" s="2"><v>{r}</v></c><c r="C{r}" s="3"><v>0.5</v></c></row>"#,
            istr(&format!("A{r}"), "x")
        ));
    }
    b.sheet("Plan", &format!("<sheetData>{rows}</sheetData>"))
        .sheet("Blank", "<sheetData/>")
        .build()
}

#[test]
fn styles_reads_a_range_as_rectangles_of_one_look() {
    let e = engine_bytes(styled_book());
    let v = e.read("styles:Plan!A1:C4", 0, 0).unwrap();
    assert_eq!(
        v["styles"],
        json!([
            // the header's fill is stored without the bgColor set_style writes
            {"range": "A1:C1", "bold": true, "font_size": 14, "font_color": "FF1F3864", "fill": "FFFFF2CC",
             "border": "thin", "horizontal": "center", "wrap": true, "also": "fill: no bgColor"},
            {"range": "B2:B4", "number_format": "$#,##0.00"},
            {"range": "C2:C4", "number_format": "0.00%", "locked": false},
        ]),
        "{v}"
    );
    assert_eq!(v["sheet"], "Plan");
    assert_eq!(v["count"], 3);
    // a part of it, the whole sheet, the whole workbook
    let v = e.read("styles:Plan!B1:B2", 0, 0).unwrap();
    assert_eq!(v["styles"][0]["range"], "B1");
    assert_eq!(
        v["styles"][1],
        json!({"range": "B2", "number_format": "$#,##0.00"})
    );
    assert_eq!(e.read("styles:Plan", 0, 0).unwrap()["count"], 3);
    assert_eq!(e.read("styles", 0, 0).unwrap()["count"], 3);
    let page = e.read("styles:Plan", 1, 1).unwrap();
    assert_eq!(page["styles"][0]["range"], "B2:B4");
    assert_eq!(page["next_offset"], 2);
    // what it prints without `also` can be fed back to set_style: the cells
    // then are one rectangle with the cells it was read from
    let mut sess = session_bytes(styled_book());
    commit(
        &mut sess,
        json!([{"op": "set_style", "target": "Plan!A2:A4", "number_format": "$#,##0.00"}]),
    );
    let v = sess.engine().read("styles:Plan!A2:B4", 0, 0).unwrap();
    assert_eq!(
        v["styles"],
        json!([{"range": "A2:B4", "number_format": "$#,##0.00"}]),
        "{v}"
    );
    // with `also` the rebuild is not the stored format, and the read never
    // shows the two as one (the header's fill has no bgColor, set_style's has)
    commit(
        &mut sess,
        json!([{"op": "set_style", "target": "Plan!A2:A4", "number_format": "General", "bold": true, "font_size": 14,
                "font_color": "FF1F3864", "fill": "FFFFF2CC", "border": "thin", "horizontal": "center", "wrap": true}]),
    );
    let v = sess.engine().read("styles:Plan!A1:A4", 0, 0).unwrap();
    let list = v["styles"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{v}");
    assert_eq!(list[0]["range"], "A1");
    assert_eq!(list[0]["also"], "fill: no bgColor");
    assert_eq!(list[1]["range"], "A2:A4");
    assert!(list[1].get("also").is_none(), "{v}");
    // a sheet that is not there
    let rf = e.read("styles:Plna!A1", 0, 0).unwrap_err();
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(
        rf.options[0].call.as_ref().unwrap()["target"],
        "styles:Plan!A1"
    );
}

#[test]
fn raw_parts_can_be_listed_and_read_in_pages() {
    let e = engine_bytes(styled_book());
    let v = e.read("parts", 0, 0).unwrap();
    let names: Vec<&str> = v["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["part"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"xl/workbook.xml") && names.contains(&"xl/styles.xml"),
        "{names:?}"
    );
    assert_eq!(v["count"], names.len());
    let full = e.package().part_str("xl/styles.xml").unwrap();
    let v = e.read("part:xl/styles.xml", 0, 100).unwrap();
    assert_eq!(v["text"].as_str().unwrap(), &full[..100]);
    assert_eq!(v["next_offset"], 100);
    assert_eq!(v["total_chars"], full.chars().count());
    let v = e.read("part:/xl/styles.xml", 100, 50).unwrap();
    assert_eq!(v["text"].as_str().unwrap(), &full[100..150]);
    // a file name only one part has is enough
    assert_eq!(
        e.read("part:styles.xml", 0, 10).unwrap()["part"],
        "xl/styles.xml"
    );
    // the default page is small
    assert!(
        e.read("part:xl/styles.xml", 0, 0).unwrap()["returned_chars"]
            .as_u64()
            .unwrap()
            <= 4000
    );
    let rf = e.read("part:xl/sheet9.xml", 0, 0).unwrap_err();
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(
        rf.options.last().unwrap().call.as_ref().unwrap(),
        &json!({"tool": "read", "target": "parts"})
    );
    assert!(!e.package().is_dirty());
}

#[test]
fn aliases_agents_guess_resolve() {
    let sess = column_chart_book();
    let e = sess.engine();
    // sheet:<Name> is the sheet; with a range it is that range
    assert_eq!(e.read("sheet:Data", 0, 0).unwrap(), {
        let mut v = e.read("Data", 0, 0).unwrap();
        v["target"] = json!("Data");
        v
    });
    assert_eq!(e.read("sheet:Data!A1:B2", 0, 0).unwrap()["total_rows"], 2);
    assert_eq!(e.explain("sheet:Data!B2").unwrap()["range"], "Data!B2");
    // chart1 / chart:1 / chart:<part> are the entry of `charts`
    let all = e.read("charts", 0, 0).unwrap();
    for t in ["chart1", "chart:1", "chart:xl/charts/chart1.xml", "Chart:1"] {
        assert_eq!(e.read(t, 0, 0).unwrap()["charts"], all["charts"], "{t}");
    }
    let rf = e.read("chart:9", 0, 0).unwrap_err();
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(rf.why.contains("xl/charts/chart1.xml"));
    assert_eq!(e.read("tables", 0, 0).unwrap()["tables"], json!([]));
    // find takes the case_sensitive option the command line passes
    let hits = |q: &str, cs: bool| {
        e.find(q, &json!({"case_sensitive": cs})).unwrap()["count"]
            .as_u64()
            .unwrap()
    };
    assert_eq!((hits("month", false), hits("month", true)), (1, 0));

    // a sheet named like a listing is still read as the sheet
    let book = Book::new()
        .sheet(
            "Pivot",
            &format!(
                r#"<sheetData><row r="1">{}</row></sheetData>"#,
                numc("A1", 1.0)
            ),
        )
        .sheet(
            "Styles",
            &format!(
                r#"<sheetData><row r="1">{}</row></sheetData>"#,
                numc("A1", 2.0)
            ),
        )
        .build();
    let e = engine_bytes(book);
    assert_eq!(e.read("Pivot", 0, 0).unwrap()["sheet"], "Pivot");
    assert_eq!(e.read("styles", 0, 0).unwrap()["sheet"], "Styles");
    assert_eq!(e.read("styles:", 0, 0).unwrap()["count"], 0, "the listing");
    assert_eq!(e.read("pivots", 0, 0).unwrap()["pivots"], json!([]));
}

#[test]
fn unknown_targets_list_what_can_be_read() {
    let e = engine_bytes(pivot_book());
    let targets = |rf: &lumeo_core::Refusal| -> Vec<String> {
        rf.options
            .iter()
            .filter_map(|o| o.call.as_ref())
            .filter_map(|c| c["target"].as_str().map(String::from))
            .collect()
    };
    let rf = e.read("summary", 0, 0).unwrap_err();
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(
        rf.why.starts_with("'summary' is not a sheet or a read target. Sheets: Data, Report, Orders. Targets: Sheet1!B4"),
        "{}",
        rf.why
    );
    for t in [
        "pivots",
        "errors",
        "styles:<range>",
        "part:<name>",
        "chart:<n>",
        "table:Name",
    ] {
        assert!(rf.why.contains(t), "{t} in {}", rf.why);
    }
    assert!(!rf.why.contains("blocks"), "{}", rf.why);
    // options: the listings this workbook has something in, ready to run
    assert_eq!(targets(&rf), vec!["errors", "pivots", "tables", "parts"]);
    assert!(rf.options.iter().all(|o| o.ops.is_empty()));
    assert!(rf.to_json().to_string().len() < 900, "{}", rf.to_json());
    for o in &rf.options {
        let t = o.call.as_ref().unwrap()["target"].as_str().unwrap();
        e.read(t, 0, 0).unwrap_or_else(|r| panic!("{t}: {r}"));
    }
    // the word that was probably meant comes first; a sheet filter is kept
    assert_eq!(
        targets(&e.read("pivot_table:Report", 0, 0).unwrap_err())[0],
        "pivots:Report"
    );
    assert_eq!(
        targets(&e.read("formatting", 0, 0).unwrap_err())[0],
        "styles:Data"
    );
    assert_eq!(targets(&e.read("xml", 0, 0).unwrap_err())[0], "parts");
    // a misspelt sheet
    assert_eq!(targets(&e.read("Reprot", 0, 0).unwrap_err())[0], "Report");
    // asking for "formulas" points at find
    let rf = e.read("formulas", 0, 0).unwrap_err();
    assert_eq!(rf.options[0].call.as_ref().unwrap()["tool"], "find");
    // a misspelt sheet with a cell keeps the plain sheet fix
    let rf = e.read("Reprot!A1", 0, 0).unwrap_err();
    assert_eq!(targets(&rf), vec!["Report!A1"]);
}
