//! Block features: outline / read listing and the add_row / add_col ops.
//! They are off unless enabled; this test binary turns them on for itself
//! (crates/lumeo-cli/tests/guide_blocks.rs covers the off state end to end).

mod common;
use common::*;
use lumeo_core::{Cause, FormatEngine, RefusalKind, Session};
use lumeo_xlsx::blocks;
use serde_json::{json, Value};
use std::path::PathBuf;

fn on() {
    blocks::set_enabled(Some(true));
}

/// A workbook of the generated detector suite, by case name.
fn suite(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/blocks/suite");
    std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.len() > 3 && n[3..] == format!("{name}.xlsx"))
        })
        .unwrap_or_else(|| panic!("no suite workbook {name}"))
}

fn formula(s: &Session, sheet: &str, a1: &str) -> String {
    cell_formula(s, sheet, a1).unwrap_or_default()
}

/// Run the ops of option `k` of a refusal on a fresh session of `path`.
fn run_option(path: &PathBuf, r: &lumeo_core::Refusal, k: usize) -> Session {
    let mut s = session(path);
    assert!(
        !r.options[k].ops.is_empty(),
        "option {k} has ops: {:?}",
        r.options
    );
    commit(&mut s, Value::Array(r.options[k].ops.clone()));
    s
}

#[test]
fn add_row_fills_the_formula_and_grows_everything_that_covers_the_block() {
    on();
    let p = corpus("revenue-plan-row-insertion");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op": "add_row", "block": "'Revenue Plan'!A5:D6",
                "values": {"Product": "Enterprise", "Units": 1250, "Price": 18}}]),
    );
    assert_eq!(cell_value(&s, "Revenue Plan", "A7"), "Enterprise");
    assert_eq!(cell_value(&s, "Revenue Plan", "B7"), 1250);
    assert_eq!(formula(&s, "Revenue Plan", "D7"), "=B7*C7");
    assert_eq!(formula(&s, "Revenue Plan", "B8"), "=SUM(B5:B7)");
    assert_eq!(formula(&s, "Revenue Plan", "D8"), "=SUM(D5:D7)");
    assert_eq!(formula(&s, "Summary", "B4"), "='Revenue Plan'!D8");
    let names = s.engine().read("names", 0, 0).unwrap();
    assert_eq!(names["names"][0]["refers_to"], "'Revenue Plan'!$A$5:$D$7");
    let v = s.engine().read("validations:Revenue Plan", 0, 0).unwrap();
    assert_eq!(v["validations"][0]["applies_to"], "B5:B7");
    let cf = s
        .engine()
        .read("conditional_formats:Revenue Plan", 0, 0)
        .unwrap();
    assert_eq!(cf["conditional_formats"][0]["applies_to"], "D5:D7");
    let ch = s.engine().read("charts", 0, 0).unwrap();
    assert_eq!(
        ch["charts"][0]["series"][0]["values"],
        "'Revenue Plan'!$D$5:$D$7"
    );
    assert_eq!(
        ch["charts"][0]["series"][0]["categories"],
        "'Revenue Plan'!$A$5:$A$7"
    );

    // the receipt says what was understood, inferred and grown
    let head = &r.items[0];
    assert_eq!(head.what, "block_grown");
    assert_eq!(head.cause, Cause::Requested);
    assert_eq!(head.before, Some(json!("A5:D6")));
    let after = head.after.as_ref().unwrap();
    assert_eq!(after["data"], "A5:D7");
    assert_eq!(after["added"], "A7:D7");
    assert_eq!(after["formulas_filled"], json!(["D7"]));
    assert_eq!(after["values_written"], 3);
    let filled = r
        .items
        .iter()
        .find(|i| i.location == "'Revenue Plan'!D7" && i.what == "formula")
        .unwrap();
    assert_eq!(
        filled.cause,
        Cause::SideEffect,
        "an inferred formula is a side effect"
    );
    assert_eq!(filled.after, Some(json!("=B7*C7")));
    for loc in [
        "'Revenue Plan'!A7",
        "'Revenue Plan'!B7",
        "'Revenue Plan'!C7",
    ] {
        let i = r
            .items
            .iter()
            .find(|i| i.location == loc && i.what == "value")
            .unwrap();
        assert_eq!(i.cause, Cause::Requested);
    }
    assert!(
        items(&r, "style").len() == 1,
        "formats come from the row above"
    );
    for what in ["defined_name", "validation_ref", "cf_ref", "chart_ref"] {
        assert!(
            items(&r, what).iter().all(|i| i.cause == Cause::Repaired)
                && !items(&r, what).is_empty(),
            "{what} growth is in the receipt"
        );
    }
    assert!(r
        .warnings
        .iter()
        .any(|w| w.starts_with("grow_adjacent: 7 range(s)")));
    assert!(s.verify().unwrap().passed);

    // the grown block is detected again, one row longer
    let again = s.engine().read("blocks:Revenue Plan", 0, 0).unwrap();
    assert_eq!(again["blocks"][0]["data"], "A5:D7");
    assert_eq!(again["blocks"][0]["totals"], "A8:D8");
}

#[test]
fn add_row_accepts_arrays_positions_and_a_cell_inside_the_block() {
    on();
    let p = corpus("revenue-plan-row-insertion");
    // values for the non-formula columns, as the second row
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!C6", "values": ["Mid", 5, 2], "position": 6}]),
    );
    assert_eq!(cell_value(&s, "Revenue Plan", "A6"), "Mid");
    assert_eq!(formula(&s, "Revenue Plan", "D6"), "=B6*C6");
    assert_eq!(formula(&s, "Revenue Plan", "D7"), "=B7*C7");
    assert_eq!(cell_value(&s, "Revenue Plan", "A7"), "Growth");
    assert_eq!(formula(&s, "Revenue Plan", "D8"), "=SUM(D5:D7)");
    // one item per column with null for the formula column; a one-row 2D array
    for values in [json!(["X", 1, 2, null]), json!([["X", 1, 2]])] {
        let mut s = session(&p);
        commit(
            &mut s,
            json!([{"op": "add_row", "block": "Revenue Plan!A5:D6", "values": values}]),
        );
        assert_eq!(formula(&s, "Revenue Plan", "D7"), "=B7*C7");
    }
    // override_formulas writes the value and says so
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["X", 1, 2, 99], "override_formulas": true}]),
    );
    assert_eq!(cell_value(&s, "Revenue Plan", "D7"), 99);
    assert!(cell_formula(&s, "Revenue Plan", "D7").is_none());
    assert!(r.warnings.iter().any(|w| w.contains("override_formulas")));
    // two rows in one commit: the second op sees the grown block
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["X", 1, 2]},
               {"op": "add_row", "block": "Revenue Plan!A5", "values": ["Y", 3, 4]}]),
    );
    assert_eq!(cell_value(&s, "Revenue Plan", "A8"), "Y");
    assert_eq!(formula(&s, "Revenue Plan", "D9"), "=SUM(D5:D8)");
}

#[test]
fn add_col_adds_a_period_inside_or_at_the_end() {
    on();
    let p = corpus("forecast-quarter-column-insertion");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op": "add_col", "block": "Forecast!B1:E5", "position": "D",
                "values": {"Metric": "Q2E", "Revenue": 119, "EBITDA": 27, "5": "Forecast"}}]),
    );
    assert_eq!(cell_value(&s, "Forecast", "D1"), "Q2E");
    assert_eq!(cell_value(&s, "Forecast", "D2"), 119);
    assert_eq!(formula(&s, "Forecast", "D3"), "=D2*Drivers!$B$4");
    assert_eq!(cell_value(&s, "Forecast", "D5"), "Forecast");
    assert_eq!(cell_value(&s, "Forecast", "E1"), "Q3");
    assert_eq!(formula(&s, "Forecast", "G2"), "=SUM(B2:F2)");
    assert_eq!(
        formula(&s, "Summary", "B3"),
        "=INDEX(Forecast!B2:F2,1,COLUMNS(Forecast!B2:F2))"
    );
    assert_eq!(r.items[0].what, "block_grown");
    assert_eq!(r.items[0].after.as_ref().unwrap()["added"], "D1:D5");
    assert!(s.verify().unwrap().passed);

    // at the end, positional values (the row without a label is the 4th value)
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op": "add_col", "block": "Forecast!C3", "values": ["Q5", 150, 36, "Forecast"]}]),
    );
    assert_eq!(cell_value(&s, "Forecast", "F1"), "Q5");
    assert_eq!(formula(&s, "Forecast", "F3"), "=F2*Drivers!$B$4");
    assert_eq!(formula(&s, "Forecast", "G4"), "=SUM(B4:F4)");
    let names = s.engine().read("names", 0, 0).unwrap();
    let fq = names["names"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "ForecastQuarters")
        .unwrap();
    assert_eq!(fq["refers_to"], "Forecast!$B$1:$F$4");
    let v = s.engine().read("validations:Forecast", 0, 0).unwrap();
    assert_eq!(v["validations"][0]["applies_to"], "B6:F6");
}

#[test]
fn per_record_formulas_keep_their_meaning_when_the_block_grows() {
    on();
    // =SUM(B$2:B10) in the last row ends on the last record; growing it would
    // make the old last row count the new one
    let p = suite("clean-running-sum");
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op": "add_row", "block": "Ledger!A2:C10", "values": {"Entry": "Entry 10", "Amount": 5}}]),
    );
    assert_eq!(formula(&s, "Ledger", "C10"), "=SUM(B$2:B10)");
    assert_eq!(formula(&s, "Ledger", "C11"), "=SUM(B$2:B11)");
    assert_eq!(formula(&s, "Ledger", "C9"), "=SUM(B$2:B9)");
    // the same sheet turned on its side
    let p = suite("running-sum-row");
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op": "add_col", "block": "KPI!B1:F3", "values": {"Metric": "Jun", "Revenue": 60}}]),
    );
    assert_eq!(formula(&s, "KPI", "F3"), "=SUM($B2:F2)");
    assert_eq!(formula(&s, "KPI", "G3"), "=SUM($B2:G2)");
    // plain insert_rows with grow_adjacent still grows such ranges (unchanged behaviour)
    let mut s = session(&suite("clean-running-sum"));
    commit(
        &mut s,
        json!([{"op": "insert_rows", "sheet": "Ledger", "before": 11, "grow_adjacent": true}]),
    );
    assert_eq!(formula(&s, "Ledger", "C10"), "=SUM(B$2:B11)");
}

#[test]
fn wrong_values_are_refused_with_the_columns_by_header() {
    on();
    let p = corpus("revenue-plan-row-insertion");
    let mut s = session(&p);
    // too few values: which columns need one, by header
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["Enterprise", 1250]}]),
    );
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert_eq!(r.location.as_deref(), Some("ops[0]: values"));
    assert!(r.why.contains("Product, Units, Price"), "{}", r.why);
    assert!(
        r.why.contains("filled from the block's formula: Revenue"),
        "{}",
        r.why
    );
    // a value for the formula column: two ready-to-run ways out
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5",
                "values": {"Product": "E", "Units": 1, "Price": 2, "Revenue": 99}}]),
    );
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert!(r.why.contains("'Revenue' (=B6*C6)"), "{}", r.why);
    let fixed = run_option(&p, &r, 0);
    assert_eq!(formula(&fixed, "Revenue Plan", "D7"), "=B7*C7");
    let forced = run_option(&p, &r, 1);
    assert_eq!(cell_value(&forced, "Revenue Plan", "D7"), 99);
    // unknown and missing columns
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": {"Product": "E", "Unitz": 1, "Price": 2}}]),
    );
    assert_eq!(r.kind, RefusalKind::TargetNotFound);
    assert_eq!(r.options[0].ops[0]["values"]["Units"], 1);
    run_option(&p, &r, 0);
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": {"Product": "E"}}]),
    );
    assert!(
        r.why.contains("nothing for the column(s) Units, Price"),
        "{}",
        r.why
    );
    // text where the column holds numbers
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["E", "1,250", 18]}]),
    );
    assert_eq!(r.location.as_deref(), Some("ops[0]: values.Units"));
    let fixed = run_option(&p, &r, 0);
    assert_eq!(cell_value(&fixed, "Revenue Plan", "B7"), 1250);
    // positions
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["E", 1, 2], "position": 5}]),
    );
    assert_eq!(r.location.as_deref(), Some("ops[0]: position"));
    assert_eq!(r.options[0].ops[0]["position"], 6);
    assert_eq!(r.options[1].ops[0]["position"], "end");
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A5", "values": ["E", 1, 2], "position": 12}]),
    );
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    // nothing was changed by any refusal
    assert_eq!(cell_value(&s, "Revenue Plan", "A7"), "Total");
}

#[test]
fn the_block_argument_is_resolved_or_refused_with_candidates() {
    on();
    let p = corpus("revenue-plan-row-insertion");
    let mut s = session(&p);
    // the block grows by rows: add_col is pointed at add_row
    let r = refuse(
        &mut s,
        json!([{"op": "add_col", "block": "Revenue Plan!A5", "values": ["E", 1, 2]}]),
    );
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert_eq!(r.options[0].ops[0]["op"], "add_row");
    run_option(&p, &r, 0);
    // no block there: the blocks of the sheet are offered
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Revenue Plan!A1", "values": ["E", 1, 2]}]),
    );
    assert_eq!(r.kind, RefusalKind::TargetNotFound);
    assert_eq!(r.options[0].ops[0]["block"], "'Revenue Plan'!A5:D6");
    run_option(&p, &r, 0);
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Summary!A4", "values": ["E", 1, 2]}]),
    );
    assert_eq!(r.kind, RefusalKind::TargetNotFound);
    assert_eq!(
        r.options[0].call.as_ref().unwrap()["target"],
        "blocks:Summary"
    );
    // a whole sheet with one block is that block
    let mut ok = session(&p);
    commit(
        &mut ok,
        json!([{"op": "add_row", "block": "Revenue Plan", "values": ["E", 1, 2]}]),
    );
    assert_eq!(cell_value(&ok, "Revenue Plan", "A7"), "E");

    // two blocks on the sheet: a whole-sheet target names both as options
    let p2 = suite("stacked-same-schema");
    let mut s2 = session(&p2);
    let r = refuse(
        &mut s2,
        json!([{"op": "add_row", "block": "Data", "values": ["E", 1, 2]}]),
    );
    assert_eq!(r.kind, RefusalKind::AmbiguousTarget);
    assert_eq!(r.options.len(), 2);
    assert_eq!(r.options[0].ops[0]["block"], "Data!A3:D6");
    assert_eq!(r.options[1].ops[0]["block"], "Data!A11:D13");
    let second = run_option(&p2, &r, 1);
    assert_eq!(cell_value(&second, "Data", "A14"), "E");
    assert_eq!(formula(&second, "Data", "B15"), "=SUM(B11:B14)");
    assert_eq!(
        formula(&second, "Data", "B7"),
        "=SUM(B3:B6)",
        "the other block is untouched"
    );
}

#[test]
fn an_ambiguous_area_is_refused_with_the_reason_and_a_plain_edit() {
    on();
    let p = suite("blank-row-inside-with-totals");
    let mut s = session(&p);
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Data!A2:D4", "values": ["New", 5, 6, null]}]),
    );
    assert_eq!(r.kind, RefusalKind::AmbiguousTarget);
    assert!(
        r.why.contains("looks like a block but is not a clear one"),
        "{}",
        r.why
    );
    assert!(
        r.why.contains("runs past the last row 4 into more data"),
        "{}",
        r.why
    );
    // the plain edit the refusal offers runs as it is; the report is one call away
    assert_eq!(r.options[0].ops[0]["op"], "insert_rows");
    assert_eq!(r.options[0].ops[1]["op"], "set_range");
    run_option(&p, &r, 0);
    assert_eq!(r.options[1].call.as_ref().unwrap()["target"], "blocks:Data");

    // the report lists the area with every reason, and no block
    let rep = s.engine().read("blocks:Data", 0, 0).unwrap();
    assert_eq!(rep["blocks"], json!([]));
    assert!(
        rep["ambiguous"][0]["reasons"].as_array().unwrap().len() >= 2,
        "{rep}"
    );

    for case in [
        "subtotals-inside",
        "mixed-formula-middle",
        "merged-cells-inside",
        "header-missing",
    ] {
        let mut s = session(&suite(case));
        let r = refuse(
            &mut s,
            json!([{"op": "add_row", "block": "Data!B3", "values": ["New", 5, 6]}]),
        );
        assert_eq!(r.kind, RefusalKind::AmbiguousTarget, "{case}: {}", r.why);
    }
}

#[test]
fn side_by_side_blocks_and_single_rows_are_refused_safely() {
    on();
    // a sheet row insert would cut through the block next door
    let p = suite("side-by-side-different-height");
    let mut s = session(&p);
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Data!A3:D5", "values": ["New", 5, 6]}]),
    );
    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
    assert!(r.why.contains("would cut through G2:J11"), "{}", r.why);
    let rep = s.engine().read("blocks:Data", 0, 0).unwrap();
    assert_eq!(rep["blocks"][0]["beside"], json!(["G2:J11"]));
    // the taller block ends below the short one: adding there is safe
    commit(
        &mut s,
        json!([{"op": "add_row", "block": "Data!G3:J11", "values": ["Item 10", 4, "Kim"]}]),
    );
    assert_eq!(formula(&s, "Data", "J12"), "=H12*12");
    assert_eq!(
        formula(&s, "Data", "B6"),
        "=SUM(B3:B5)",
        "the short block's total did not move"
    );

    // one data row: ranges over it cannot grow by themselves; the option does it by hand
    let p = suite("one-row-with-totals");
    let mut s = session(&p);
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Data!A4:D4", "values": ["Second", 7, 3]}]),
    );
    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
    assert!(r.why.contains("has a single row"), "{}", r.why);
    let done = run_option(&p, &r, 0);
    assert_eq!(cell_value(&done, "Data", "A5"), "Second");
    assert_eq!(formula(&done, "Data", "D5"), "=B5*C5");
    assert_eq!(formula(&done, "Data", "B6"), "=SUM(B4:B5)");
    assert_eq!(formula(&done, "Data", "D6"), "=SUM(D4:D5)");
}

#[test]
fn excel_tables_are_blocks_and_grow_through_append() {
    on();
    let p = corpus("structured-reference-cache-invalidation");
    let mut s = session(&p);
    let rep = s.engine().read("blocks:Inputs", 0, 0).unwrap();
    assert_eq!(rep["blocks"][0]["table"], "InputsTable");
    assert_eq!(rep["blocks"][0]["data"], "A2:C3");
    assert_eq!(rep["blocks"][0]["columns"][2]["kind"], "formula");
    let r = commit(
        &mut s,
        json!([{"op": "add_row", "block": "table:InputsTable", "values": {"Item": "C", "Amount": 300}}]),
    );
    assert_eq!(cell_value(&s, "Inputs", "B4"), 300);
    assert_eq!(formula(&s, "Inputs", "C4"), "=[@Amount]*2");
    assert_eq!(items(&r, "table_ref")[0].after, Some(json!("A1:C4")));
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "Inputs!A2", "values": {"Item": "D", "Amount": 1}, "position": 3}]),
    );
    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
    assert_eq!(r.options[0].ops[0]["position"], "end");
}

#[test]
fn outline_lists_blocks_within_the_budget() {
    on();
    let e = engine(&corpus("revenue-plan-row-insertion"));
    let o = e.outline(2000).unwrap();
    let b = &o["sheets"][0]["blocks"][0];
    assert_eq!(b["data"], "A5:D6");
    assert_eq!(b["axis"], "rows");
    assert_eq!(
        b["columns"],
        json!([
            "Product:text",
            "Units:number",
            "Price:number",
            "Revenue:=B6*C6"
        ])
    );
    assert_eq!(b["totals"], "A7:D7");
    assert_eq!(
        b["dependents"],
        "name RevenuePlanRows; 1 validation; 1 conditional format; 2 chart ranges; 1 formula range"
    );
    assert!(o["sheets"][1].get("blocks").is_none());

    let e = engine(&corpus("forecast-quarter-column-insertion"));
    let o = e.outline(2000).unwrap();
    let f = o["sheets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "Forecast")
        .unwrap();
    assert_eq!(f["blocks"][0]["axis"], "cols");
    assert_eq!(f["blocks"][0]["data"], "B1:E5");
    assert_eq!(f["blocks"][0]["rows"][2], "Gross profit:=E2*Drivers!$B$4");
    assert_eq!(f["blocks"][0]["totals"], "F1:F5");

    // ambiguous areas are named with the first reason
    let e = engine(&suite("mixed-formula-middle"));
    let o = e.outline(2000).unwrap();
    let a = &o["sheets"][0]["ambiguous"][0];
    assert_eq!(a["axis"], "rows");
    assert!(
        a["why"]
            .as_str()
            .unwrap()
            .contains("D5 is a number where rows 2:4 have a formula"),
        "{a}"
    );

    // every budget is respected, with and without blocks
    let mut files = corpus_xlsx();
    files.push(suite("clean-matrix-both-ways"));
    files.push(suite("clean-5000-rows"));
    for p in files {
        let e = engine(&p);
        for budget in [60, 150, 400, 1000, 2000, 6000] {
            let o = e.outline(budget).unwrap();
            let size = serde_json::to_string(&o).unwrap().len().div_ceil(4);
            assert!(size <= budget, "{}: {size} > {budget}", p.display());
        }
    }
}

#[test]
fn read_blocks_gives_the_detail_and_the_op_to_use() {
    on();
    let e = engine(&corpus("forecast-quarter-column-insertion"));
    let all = e.read("blocks", 0, 0).unwrap();
    assert_eq!(all["blocks"].as_array().unwrap().len(), 2);
    let one = e.read("blocks:Forecast", 0, 0).unwrap();
    let b = &one["blocks"][0];
    assert_eq!(b["header"], "A1:A5");
    assert_eq!(b["records"], 4);
    assert_eq!(b["rows"][2]["label"], "Gross profit");
    assert_eq!(b["rows"][2]["formula"], "=E2*Drivers!$B$4");
    assert_eq!(b["rows"][2]["pattern"], "=R[-1]C[0]*Drivers!R4C2");
    assert_eq!(b["rows"][4]["label"], Value::Null);
    assert_eq!(b["rows"][4]["row"], "5");
    assert_eq!(
        b["add_with"],
        json!({"op": "add_col", "block": "Forecast!B1:E5",
               "values": {"Metric": null, "Revenue": null, "EBITDA": null, "5": null}})
    );
    let deps = b["dependents"].as_array().unwrap();
    assert!(deps
        .iter()
        .any(|d| d["kind"] == "name" && d["at"] == "ForecastQuarters" && d["grows"] == true));
    assert!(deps
        .iter()
        .any(|d| d["kind"] == "formula" && d["at"] == "Summary!B1" && d["grows"] == false));
    let r = e.read("blocks:Nope", 0, 0).unwrap_err();
    assert_eq!(r.kind, RefusalKind::TargetNotFound);
    // the schema documents the ops and the target while they are on
    let schema = e.op_schema();
    let ops: Vec<&str> = schema["ops"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["op"].as_str())
        .collect();
    assert!(ops.contains(&"add_row") && ops.contains(&"add_col"));
    assert!(schema["targets"]["read_only"]
        .as_array()
        .unwrap()
        .contains(&json!("blocks")));
}

#[test]
fn r1c1_makes_copies_of_one_formula_equal() {
    assert_eq!(blocks::r1c1("B5*C5", 5, 4), blocks::r1c1("B9*C9", 9, 4));
    assert_eq!(blocks::r1c1("SUM(B$2:B5)", 5, 3), "SUM(R2C[-1]:R[0]C[-1])");
    assert_eq!(
        blocks::r1c1("SUM(B$2:B5)", 5, 3),
        blocks::r1c1("SUM(B$2:B6)", 6, 3)
    );
    assert_ne!(blocks::r1c1("B5*C5", 5, 4), blocks::r1c1("B5*C5*0.9", 5, 4));
    assert_eq!(
        blocks::r1c1("E2*Drivers!$B$4", 3, 5),
        blocks::r1c1("B2*Drivers!$B$4", 3, 2)
    );
    assert_eq!(
        blocks::r1c1("SUM(A:A)+\"B5\"", 1, 2),
        "SUM(C[-1]:C[-1])+\"B5\""
    );
}

/// A one-sheet workbook ("S") holding `rows` from A1, built with the engine's own ops.
fn sheet_of(rows: Value) -> Session {
    let e = lumeo_xlsx::XlsxEngine::new_blank(&["S"]).unwrap();
    let mut s = Session::new(Box::new(e), None);
    let grid = rows.as_array().unwrap();
    let mut ops = vec![];
    for (r, row) in grid.iter().enumerate() {
        for (c, v) in row.as_array().unwrap().iter().enumerate() {
            let target = format!("S!{}{}", (b'A' + c as u8) as char, r + 1);
            match v {
                Value::Null => {}
                Value::String(f) if f.starts_with('=') => {
                    ops.push(json!({"op": "set_formula", "target": target, "formula": f}))
                }
                other => ops.push(json!({"op": "set", "target": target, "value": other})),
            }
        }
    }
    commit(&mut s, Value::Array(ops));
    s
}

/// The reasons the detector gives for the first ambiguous area of sheet S.
fn doubts(s: &Session) -> Vec<String> {
    let rep = s.engine().read("blocks:S", 0, 0).unwrap();
    assert_eq!(rep["blocks"], json!([]), "no confident block: {rep}");
    rep["ambiguous"][0]["reasons"]
        .as_array()
        .unwrap_or_else(|| panic!("an ambiguous area: {rep}"))
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_numeric_second_header_line_is_not_taken_for_a_record() {
    on();
    // the last column is a formula, so the sheet is not also a block by columns
    let table = |second: Value| {
        json!([
            ["Region", "Actual", "Budget", "Plan", "Gap"],
            second,
            ["North", 40, 43, 46, "=C3-B3"],
            ["South", 47, 50, 53, "=C4-B4"],
            ["East", 54, 57, 60, "=C5-B5"],
        ])
    };
    // consecutive years
    let s = sheet_of(table(json!(["Year", 2023, 2024, 2025, "=C2-B2"])));
    let why = doubts(&s).join(" | ");
    assert!(
        why.contains("row 2 holds consecutive numbers (2023, 2024, 2025)"),
        "{why}"
    );
    // plain numbers: nothing gives the line away (a documented limit) ...
    let mut s = sheet_of(table(json!(["Target", 50, 80, 65, "=C2-B2"])));
    let rep = s.engine().read("blocks:S", 0, 0).unwrap();
    assert_eq!(rep["blocks"][0]["data"], "A2:E5", "{rep}");
    // ... until a range over the block skips it,
    commit(
        &mut s,
        json!([{"op": "set_defined_name", "name": "Regions", "refers_to": "S!$A$3:$E$5"}]),
    );
    let why = doubts(&s).join(" | ");
    assert!(
        why.contains("1 range(s) over the block start at row 3, not at its first row 2"),
        "{why}"
    );
    // or it is formatted unlike every row below it
    let mut s = sheet_of(table(json!(["Target", 50, 80, 65, "=C2-B2"])));
    commit(
        &mut s,
        json!([{"op": "set_font", "target": "S!A1:E2", "bold": true}]),
    );
    let why = doubts(&s).join(" | ");
    assert!(
        why.contains("row 2 is formatted differently from every row below it"),
        "{why}"
    );
    // a zebra-striped block stays a block: only the first record may not stand alone
    let mut s = sheet_of(table(json!(["West", 61, 64, 67, "=C2-B2"])));
    commit(
        &mut s,
        json!([{"op": "set_style", "target": "S!A2:E2", "fill": "#EEEEEE"},
                          {"op": "set_style", "target": "S!A4:E4", "fill": "#EEEEEE"}]),
    );
    let rep = s.engine().read("blocks:S", 0, 0).unwrap();
    assert_eq!(rep["blocks"][0]["data"], "A2:E5", "{rep}");
}

#[test]
fn two_label_lines_and_repeated_labels_are_not_guessed() {
    on();
    let s = sheet_of(json!([
        ["Product", "Units", "Price", "Revenue"],
        [null, "pcs", "USD", "USD"],
        ["Pens", 10, 4, "=B3*C3"],
        ["Ink", 11, 5, "=B4*C4"],
    ]));
    let why = doubts(&s).join(" | ");
    assert!(
        why.contains("two header rows (1 and 2) sit before the records"),
        "{why}"
    );

    // the same label on two columns: values by label cannot say which one
    let mut s = sheet_of(json!([
        ["Item", "Amount", "Amount", "Sum"],
        ["Pens", 10, 4, "=B2+C2"],
        ["Ink", 11, 5, "=B3+C3"],
    ]));
    let r = refuse(
        &mut s,
        json!([{"op": "add_row", "block": "S!A2:D3", "values": {"Item": "Toner", "Amount": 3}}]),
    );
    assert_eq!(r.kind, RefusalKind::AmbiguousTarget);
    assert!(
        r.why.contains("the label 'Amount' names 2 columns") && r.why.contains("(B, C)"),
        "{}",
        r.why
    );
    // column letters, or an array, say it
    commit(
        &mut s,
        json!([{"op": "add_row", "block": "S!A2:D3", "values": {"Item": "Toner", "B": 3, "C": 7}}]),
    );
    assert_eq!(cell_value(&s, "S", "C4"), 7);
    assert_eq!(formula(&s, "S", "D4"), "=B4+C4");
}
