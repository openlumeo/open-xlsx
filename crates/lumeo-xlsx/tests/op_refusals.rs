//! Refusals that keep an agent from damaging a workbook: value edits inside
//! a pivot table, chart series whose values and labels differ in length, and
//! unknown ops. The workbooks are generated in tests/common.

mod common;
use common::*;
use lumeo_core::RefusalKind;
use serde_json::json;

#[test]
fn unknown_ops_only_suggest_near_miss_spellings() {
    let mut sess = column_chart_book();
    // far from every op: the list, and nothing to run
    for name in ["add_row", "append_row", "write", "update_cell"] {
        let rf = refuse(
            &mut sess,
            json!([{"op": name, "block": "Data!A1:B6", "values": ["Jun", 6]}]),
        );
        assert_eq!(rf.kind, RefusalKind::InvalidOp, "{name}");
        assert!(rf.options.is_empty(), "{name}: {:?}", rf.options);
        assert!(
            rf.why
                .starts_with(&format!("unknown op '{name}'. Supported: set, set_formula")),
            "{}",
            rf.why
        );
        assert!(!rf.why.contains("add_col"), "block ops are off: {}", rf.why);
    }
    // a spelling slip whose fields fit: ready to run
    let rf = refuse(
        &mut sess,
        json!([{"op": "set_formulas", "target": "Data!C2", "formula": "=B2*2"}]),
    );
    assert_eq!(
        rf.why,
        "unknown op 'set_formulas'. Did you mean 'set_formula'?"
    );
    assert_eq!(
        rf.options[0].ops,
        vec![json!({"op": "set_formula", "target": "Data!C2", "formula": "=B2*2"})]
    );
    sess.commit(&rf.options[0].ops, None).unwrap();
    // a spelling slip whose fields do not fit: the name and its fields, no op
    let rf = refuse(
        &mut sess,
        json!([{"op": "insert_row", "sheet": "Data", "row": 3}]),
    );
    assert!(rf.options.is_empty());
    assert!(
        rf.why.contains("Did you mean 'insert_rows'?") && rf.why.contains("sheet, before, count?"),
        "{}",
        rf.why
    );
}

#[test]
fn chart_repoint_refuses_unequal_lengths_and_offers_the_aligned_range() {
    let mut sess = column_chart_book();
    let before = bytes(&sess);
    // values moved down one row and shortened: the categories follow them
    let rf2 = refuse(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "values": "Data!B3:B5"}]),
    );
    assert_eq!(rf2.kind, RefusalKind::InvalidOp);
    assert_eq!(
        rf2.location.as_deref(),
        Some("ops[0]: chart:xl/charts/chart1.xml/series:0")
    );
    assert!(
        rf2.why.contains("3 value(s)") && rf2.why.contains("4 categories"),
        "{}",
        rf2.why
    );
    assert_eq!(rf2.options.len(), 2);
    assert_eq!(rf2.options[0].ops[0]["categories"], "Data!$A$3:$A$5");
    assert_eq!(rf2.options[0].ops[0]["values"], "Data!B3:B5");
    assert_eq!(rf2.options[1].ops[0]["allow_length_mismatch"], true);
    assert!(rf2.options[1].ops[0].get("categories").is_none());
    assert_eq!(bytes(&sess), before);

    // categories given alone: the values follow
    let rf = refuse(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "categories": "Data!A2:A6"}]),
    );
    assert_eq!(rf.options[0].ops[0]["values"], "Data!$B$2:$B$6");
    // both given and unequal: either side can give way
    let rf = refuse(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "values": "Data!B2:B6", "categories": "Data!A2:A4"}]),
    );
    let labels: Vec<&str> = rf.options.iter().map(|o| o.label.as_str()).collect();
    assert_eq!(rf.options.len(), 3, "{labels:?}");
    assert_eq!(rf.options[0].ops[0]["categories"], "Data!$A$2:$A$6");
    assert_eq!(rf.options[1].ops[0]["values"], "Data!$B$2:$B$4");

    // the offered op runs as is, and the chart then lines up
    let fix = rf2.options[0].ops.clone();
    let r = sess.commit(&fix, None).unwrap();
    assert!(
        r.warnings.iter().all(|w| !w.contains("categor")),
        "{:?}",
        r.warnings
    );
    let ser = &sess.engine().read("chart:1", 0, 0).unwrap()["charts"][0]["series"][0];
    assert_eq!(ser["values"], "Data!$B$3:$B$5");
    assert_eq!(ser["categories"], "Data!$A$3:$A$5");

    // the allow flag keeps the mismatch, with a warning
    let r = commit(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "values": "Data!B2:B6", "allow_length_mismatch": true}]),
    );
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("5 value(s) but 3 categories")
                && w.contains("allow_length_mismatch")),
        "{:?}",
        r.warnings
    );
    // renaming a series whose lengths already differ is not blocked
    commit(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": 0, "name": "Data!A1"}]),
    );
}

#[test]
fn chart_repoint_on_the_corpus_chart_aligns_row_ranges() {
    let mut sess = session(&corpus("chart-series-update"));
    let rf = refuse(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": "Revenue", "values": "Model!$C$2:$E$2"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    // the file quotes sheet names, so the offered reference does too
    assert_eq!(rf.options[0].ops[0]["categories"], "'Model'!$C$1:$E$1");
    assert!(rf.to_json().to_string().len() < 1100, "{}", rf.to_json());
    // values and categories of equal length pass as before
    commit(
        &mut sess,
        json!([{"op": "chart_repoint", "chart": "xl/charts/chart1.xml", "series": "Revenue", "values": "Model!$C$2:$E$2", "categories": "Model!$C$1:$E$1"}]),
    );
}

#[test]
fn value_edits_inside_a_pivot_are_refused_and_point_at_the_source() {
    let orig = pivot_book();
    let mut sess = session_bytes(orig.clone());
    for op in [
        json!({"op": "set", "target": "Report!B4", "value": 99}),
        json!({"op": "set_formula", "target": "Report!C6", "formula": "=SUM(C4:C5)"}),
        // a range that only partly overlaps the pivot
        json!({"op": "set_range", "target": "Report!C6:D7", "values": [[1, 2], [3, 4]]}),
        json!({"op": "set", "sheet": "Report", "cell": "A3", "value": "Total"}),
    ] {
        let rf = refuse(&mut sess, json!([op]));
        assert_eq!(rf.kind, RefusalKind::ProtectedContent, "{op}");
        assert!(
            rf.why.contains("pivot table SalesPivot (Report!A3:C6)")
                && rf.why.contains("Data!A1:D5"),
            "{}",
            rf.why
        );
        assert!(rf.why.len() < 320, "short: {}", rf.why.len());
        // nothing offered overwrites data: only reads
        assert!(!rf.options.is_empty());
        assert!(rf.options.iter().all(|o| o.ops.is_empty()), "{op}");
        assert_eq!(
            rf.options[0].call.as_ref().unwrap(),
            &json!({"tool": "read", "target": "Data!A1:D5"})
        );
    }
    let rf = refuse(
        &mut sess,
        json!([{"op": "set", "target": "Report!H4", "value": 1}]),
    );
    assert!(
        rf.why.contains("OrdersPivot") && rf.why.contains("table:Orders"),
        "{}",
        rf.why
    );
    assert_eq!(bytes(&sess), orig, "a refused edit changes nothing");

    // next to the pivot, formatting inside it, and its source stay editable
    let r = commit(
        &mut sess,
        json!([
            {"op": "set", "target": "Report!D4", "value": "note"},
            {"op": "set", "target": "Report!E1", "value": "Reviewed"},
            {"op": "set_style", "target": "Report!A3:C3", "bold": true},
            {"op": "set", "target": "Data!D2", "value": 15},
            {"op": "set", "target": "Orders!B2", "value": 5},
        ]),
    );
    let refreshed = items(&r, "pivot_refresh");
    assert_eq!(refreshed.len(), 2, "both caches are marked to refresh");
    for p in [
        "xl/pivotCache/pivotCacheDefinition1.xml",
        "xl/pivotCache/pivotCacheDefinition2.xml",
    ] {
        assert!(part(&sess, p).contains(r#"refreshOnLoad="1""#), "{p}");
    }
    assert_eq!(
        sess.engine().read("pivots", 0, 0).unwrap()["pivots"][0]["refresh_on_load"],
        true
    );
}

#[test]
fn allow_pivot_overwrite_is_an_explicit_escape_hatch() {
    let mut sess = session_bytes(pivot_book());
    let rf = refuse(
        &mut sess,
        json!([{"op": "set", "target": "Report!B4", "value": 99, "allow_pivot_overwrite": "yes"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    let r = commit(
        &mut sess,
        json!([{"op": "set_range", "target": "Report!B4:B5", "values": [[11], [31]], "allow_pivot_overwrite": true}]),
    );
    assert_eq!(cell_value(&sess, "Report", "B4"), 11);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("2 cell(s) inside pivot table SalesPivot")
                && w.contains("allow_pivot_overwrite")),
        "{:?}",
        r.warnings
    );
    // the flag is not one of the everyday fields, and other ops do not take it
    assert!(lumeo_xlsx::op_fields()
        .iter()
        .all(|(_, req, opt)| !req.contains(&"allow_pivot_overwrite")
            && !opt.contains(&"allow_pivot_overwrite")));
    assert!(lumeo_xlsx::op_escape_flags().contains(&("set", vec!["allow_pivot_overwrite"])));
    let rf = refuse(
        &mut sess,
        json!([{"op": "set_style", "target": "Report!B4", "bold": true, "allow_pivot_overwrite": true}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
}
