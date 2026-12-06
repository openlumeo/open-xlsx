//! Every op on the Paper Office eval corpus, checked by our own parser, raw
//! byte comparison of untouched parts, and (when uv is available) openpyxl.

mod common;
use common::*;
use lumeo_core::{Cause, FormatEngine, RefusalKind};
use serde_json::json;

#[test]
fn no_panics_on_any_corpus_file() {
    for p in corpus_xlsx() {
        let e = engine(&p);
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        for budget in [20, 80, 300, 4000] {
            let o = e.outline(budget).unwrap();
            let toks = serde_json::to_string(&o).unwrap().len().div_ceil(4);
            assert!(
                toks <= budget.max(20),
                "{name}: outline {toks} tokens > budget {budget}"
            );
        }
        for s in e.workbook().sheet_names() {
            let q = format!("'{}'", s.replace('\'', "''"));
            e.read(&q, 0, 100).unwrap();
            e.read(&format!("{q}!A1:Z50"), 0, 5).unwrap();
            e.explain(&format!("{q}!A1")).unwrap();
        }
        for (si, s) in e.workbook().sheets.iter().enumerate() {
            for (&(r, c), cell) in &s.data.cells {
                if cell.formula.is_some() {
                    e.explain(&lumeo_xlsx::addr::qcell(
                        &e.workbook().sheets[si].name,
                        r,
                        c,
                    ))
                    .unwrap();
                }
            }
        }
        for t in &e.workbook().tables {
            e.read(&format!("table:{}", t.name), 0, 10).unwrap();
        }
        e.find("a", &json!({})).unwrap();
        e.find("SUM", &json!({"in": "formulas"})).unwrap();
        e.find("^[A-Z]", &json!({"regex": true, "limit": 3}))
            .unwrap();
        let checks = e.verify().unwrap();
        assert_eq!(checks.len(), 6, "{name}");
        // a no-op session writes the original bytes back
        assert_eq!(e.to_bytes().unwrap(), std::fs::read(&p).unwrap(), "{name}");
    }
}

#[test]
fn forecast_quarter_column_insertion() {
    let p = corpus("forecast-quarter-column-insertion");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_cols","sheet":"Forecast","before":"E","count":1}]),
    );
    let f = part(&s, "xl/worksheets/sheet2.xml");
    assert!(f.contains(r#"<dimension ref="A1:G5"/>"#), "{f}");
    assert!(f.contains("<c r=\"G2\"><f>SUM(B2:F2)</f></c>"), "{f}");
    assert!(f.contains("<c r=\"F3\"><f>F2*Drivers!$B$4</f></c>"), "{f}");
    assert!(f.contains("<c r=\"D3\"><f>D2*Drivers!$B$4</f></c>"), "{f}");
    assert!(!f.contains("r=\"E3\""), "the new column is empty");
    assert!(f.contains(r#"<autoFilter ref="A1:G4"/>"#));
    assert!(f.contains(r#"<conditionalFormatting sqref="B4:F4">"#));
    assert!(f.contains(r#"<dataValidation sqref="B6:F6""#));
    assert!(f.contains(r#"topLeftCell="B2""#), "frozen pane unchanged");
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains("<definedName name=\"ForecastQuarters\">Forecast!$B$1:$F$4</definedName>"),
        "{wb}"
    );
    assert!(wb.contains("'Forecast'!$A$1:$G$4</definedName>"), "{wb}");
    assert!(
        wb.contains("Drivers!$B$2</definedName>"),
        "names on other sheets untouched"
    );
    let sm = part(&s, "xl/worksheets/sheet3.xml");
    assert!(sm.contains("<f>Forecast!G2</f>"), "{sm}");
    assert!(
        sm.contains("<f>INDEX(Forecast!B2:F2,1,COLUMNS(Forecast!B2:F2))</f>"),
        "{sm}"
    );
    let ch = part(&s, "xl/charts/chart1.xml");
    assert!(
        ch.contains("<f>'Forecast'!$B$1:$F$1</f>") && ch.contains("<f>'Forecast'!$B$4:$F$4</f>"),
        "{ch}"
    );
    // only the parts that reference the shifted sheet changed
    let out = bytes(&s);
    assert_eq!(
        changed_entries(&orig, &out),
        [
            "xl/charts/chart1.xml",
            "xl/drawings/drawing1.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet2.xml",
            "xl/worksheets/sheet3.xml"
        ],
        "the chart anchored right of the insert moves with its columns"
    );
    assert!(part(&s, "xl/drawings/drawing1.xml").contains("<col>"));
    // receipt says what moved and why
    assert!(r
        .items
        .iter()
        .any(|i| i.what == "cols_inserted" && i.cause == Cause::Requested));
    assert!(items(&r, "chart_ref").len() == 2);
    assert!(items(&r, "defined_name")
        .iter()
        .all(|i| i.cause == Cause::Repaired));
    assert!(r
        .items
        .iter()
        .any(|i| i.location == "Summary!B1" && i.what == "formula"));
    oracle(
        &out,
        json!({
            "cells": {"Forecast!G2": {"formula": "=SUM(B2:F2)"}, "Summary!B1": {"formula": "=Forecast!G2"}, "Forecast!F2": {"value": 140}},
            "names": {"ForecastQuarters": "Forecast!$B$1:$F$4", "VolumeGrowth": "Drivers!$B$2"},
            "validations": {"Forecast": ["B6:F6"]},
            "cf": {"Forecast": ["B4:F4"]}
        }),
    );
}

#[test]
fn revenue_plan_row_insertion_expands_ranges_inside() {
    let p = corpus("revenue-plan-row-insertion");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Revenue Plan","before":6,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains("<f>SUM(B5:B7)</f>") && x.contains("<f>SUM(D5:D7)</f>"),
        "{x}"
    );
    assert!(
        x.contains(r#"<c r="D7" s="4"><f>B7*C7</f><v>10500</v></c>"#),
        "untouched dependency keeps its cache: {x}"
    );
    assert!(
        x.contains(r#"<conditionalFormatting sqref="D5:D7">"#) && x.contains(r#"sqref="B5:B7""#)
    );
    assert!(x.contains(r#"<dimension ref="A1:D8"/>"#));
    let wb = part(&s, "xl/workbook.xml");
    assert!(wb.contains("'Revenue Plan'!$A$5:$D$7"), "{wb}");
    let ch = part(&s, "xl/charts/chart1.xml");
    assert!(
        ch.contains("<c:f>'Revenue Plan'!$A$5:$A$7</c:f>")
            && ch.contains("<c:f>'Revenue Plan'!$D$5:$D$7</c:f>")
    );
    let sm = part(&s, "xl/worksheets/sheet2.xml");
    assert!(sm.contains("<f>'Revenue Plan'!D8</f>"), "{sm}");
    // only totals (whose range grew) and their dependents lost caches
    assert_eq!(
        recalculated(&r),
        ["'Revenue Plan'!B8", "'Revenue Plan'!D8", "Summary!B4"]
    );
    let out = bytes(&s);
    assert_eq!(
        changed_entries(&orig, &out),
        [
            "xl/charts/chart1.xml",
            "xl/drawings/drawing1.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/sheet2.xml"
        ],
        "the chart anchored below the insert moves down with its rows"
    );
    assert!(part(&s, "xl/drawings/drawing1.xml").contains("<xdr:row>8</xdr:row>"));
    oracle(
        &out,
        json!({
            "cells": {"'Revenue Plan'!B8": {"formula": "=SUM(B5:B7)", "cached": null}, "'Revenue Plan'!D7": {"formula": "=B7*C7", "cached": 10500}, "Summary!B4": {"formula": "='Revenue Plan'!D8"}},
            "names": {"RevenuePlanRows": "'Revenue Plan'!$A$5:$D$7"},
            "validations": {"Revenue Plan": ["B5:B7"]},
            "cf": {"Revenue Plan": ["D5:D7"]}
        }),
    );
}

#[test]
fn discontinued_product_row_deletion() {
    let p = corpus("discontinued-product-row-deletion");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Product Plan","start":3,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(!x.contains("Legacy"));
    assert!(
        x.contains(r#"<c r="D3" s="2"><f>B3*C3</f><v>2000</v></c>"#),
        "{x}"
    );
    assert!(x.contains("<f>SUM(D2:D3)</f>") && x.contains("<f>SUM(B2:B3)</f>"));
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains("'Product Plan'!$A$2:$D$3") && wb.contains("'Product Plan'!$D$2:$D$3"),
        "{wb}"
    );
    let sm = part(&s, "xl/worksheets/sheet2.xml");
    assert!(sm.contains("<f>'Product Plan'!D4</f>"), "{sm}");
    let ch = part(&s, "xl/charts/chart1.xml");
    assert!(ch.contains("'Product Plan'!$A$2:$A$3") && ch.contains("'Product Plan'!$D$2:$D$3"));
    assert_eq!(
        recalculated(&r),
        [
            "'Product Plan'!B4",
            "'Product Plan'!D4",
            "Summary!B1",
            "Summary!B2"
        ]
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            "xl/charts/chart1.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/sheet2.xml"
        ]
    );
    oracle(
        &bytes(&s),
        json!({
            "cells": {"'Product Plan'!D4": {"formula": "=SUM(D2:D3)"}, "'Product Plan'!A3": {"value": "Enterprise"}, "Summary!B1": {"formula": "='Product Plan'!D4"}},
            "names": {"ProductRevenue": "'Product Plan'!$D$2:$D$3"}
        }),
    );
}

#[test]
fn deleting_referenced_row_is_refused_with_options() {
    let p = corpus("discontinued-product-row-deletion");
    let mut s = session(&p);
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Product Plan","start":5,"count":1}]),
    );
    assert_eq!(rf.kind, RefusalKind::WouldBreakReferences);
    assert!(rf.why.contains("Summary!B1"), "{}", rf.why);
    assert!(rf.options.len() >= 2);
    let allow = &rf.options[0].ops[0];
    assert_eq!(allow["allow_ref_errors"], true);
    let clear = &rf.options[1].ops[0];
    assert_eq!(clear["op"], "set_range");
    assert!(!s.engine().package().is_dirty(), "nothing applied");
    // the clear option runs as-is
    commit(&mut s, json!([clear.clone()]));
    // and the allow option runs as-is and leaves #REF! that verify flags
    let mut s2 = session(&p);
    let r = commit(&mut s2, json!([allow.clone()]));
    assert!(r.warnings.iter().any(|w| w.contains("#REF!")));
    assert_eq!(
        cell_formula(&s2, "Summary", "B1").unwrap(),
        "='Product Plan'!#REF!"
    );
    let v = s2.verify().unwrap();
    let fe = v
        .checks
        .iter()
        .find(|c| c.name == "xlsx.formula_errors")
        .unwrap();
    assert_eq!(fe.status, lumeo_core::CheckStatus::Fail);
}

#[test]
fn operating_model_sheet_rename() {
    let p = corpus("operating-model-sheet-rename");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Ops Model","to":"Operations"}]),
    );
    let wb = part(&s, "xl/workbook.xml");
    assert!(wb.contains(r#"name="Operations""#));
    assert!(
        wb.contains("<definedName name=\"OpsQuarter\">'Operations'!$A$1:$E$4</definedName>"),
        "{wb}"
    );
    assert!(wb.contains("localSheetId=\"0\">'Operations'!$A$1:$E$4</definedName>"));
    let d = part(&s, "xl/worksheets/sheet2.xml");
    assert!(d.contains("<f>'Operations'!E2</f>") && d.contains("<f>'Operations'!E4</f>"));
    assert!(d.contains(r#"location="'Operations'!A1""#), "{d}");
    let ch = part(&s, "xl/charts/chart1.xml");
    assert!(ch.contains("'Operations'!$B$2:$D$2"));
    assert!(recalculated(&r).is_empty(), "renaming changes no values");
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            "xl/charts/chart1.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet2.xml"
        ],
        "the renamed sheet's own part is untouched (its formulas are unqualified)"
    );
    oracle(
        &bytes(&s),
        json!({
            "sheetnames": ["Operations", "Dashboard"],
            "cells": {"Dashboard!B1": {"formula": "='Operations'!E2"}},
            "names": {"OpsQuarter": "'Operations'!$A$1:$E$4"},
            "print_area": {"Operations": "'Operations'!$A$1:$E$4"},
            "hyperlinks": {"Dashboard": [["A4", "'Operations'!A1"]]}
        }),
    );
    // refusals for bad names carry a fixed name
    let rf = refuse(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Operations","to":"Q3/Q4"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["to"], "Q3Q4");
    let rf = refuse(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Operations","to":"dashboard"}]),
    );
    assert_eq!(rf.options[0].ops[0]["to"], "dashboard (2)");
    let rf = refuse(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Ops Model","to":"X"}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert!(
        rf.options.iter().any(|o| o.ops[0]["sheet"] == "Operations"),
        "{:?}",
        rf.options
    );
}

#[test]
fn x14_validation_moves_with_rows_and_formula_repair_is_guided() {
    let p = corpus("formula-repair-with-x14-validation");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    // verify spots the typo'd function and offers a ready fix
    let v = s.verify().unwrap();
    let fe = v
        .checks
        .iter()
        .find(|c| c.name == "xlsx.formula_errors")
        .unwrap();
    assert_eq!(fe.status, lumeo_core::CheckStatus::Fail);
    assert!(fe.locations.iter().any(|l| l.starts_with("Summary!N18")));
    assert_eq!(fe.options[0].ops[0]["formula"], "=SUM(B18:M18)");
    // writing the typo is refused with options
    let rf = refuse(
        &mut s,
        json!([{"op":"set_formula","target":"Summary!N22","formula":"=SUL(B22:M22)"}]),
    );
    assert_eq!(rf.kind, RefusalKind::InvalidOp);
    assert_eq!(rf.options[0].ops[0]["formula"], "=SUM(B22:M22)");
    let fix = rf.options[0].ops[0].clone();
    let r = commit(&mut s, json!([fix, fe.options[0].ops[0].clone()]));
    assert_eq!(items(&r, "formula").len(), 2);
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<c r="N22" s="3"><f>SUM(B22:M22)</f></c>"#),
        "{x}"
    );
    // structural edit on the sheet with the x14 validation
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Intake","before":2,"count":2}]),
    );
    let i = part(&s, "xl/worksheets/sheet2.xml");
    assert!(i.contains("<xm:sqref>B5:B6</xm:sqref>"), "{i}");
    assert!(i.contains(
        r#"<x14:formula1><xm:f>"West,East,Central,International"</xm:f></x14:formula1>"#
    ));
    assert!(
        i.contains(r#"xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main""#)
    );
    assert!(items(&r, "validation_ref")
        .iter()
        .any(|i| i.after == Some(json!("B5:B6"))));
    // deleting the validated rows drops the x14 validation and its count
    let mut s2 = session(&p);
    commit(
        &mut s2,
        json!([{"op":"delete_rows","sheet":"Intake","start":3,"count":2}]),
    );
    let i = part(&s2, "xl/worksheets/sheet2.xml");
    assert!(!i.contains("x14:dataValidation "), "{i}");
    assert!(i.contains("<extLst>"), "extension container kept");
    let _ = orig;
}

#[test]
fn chart_series_follow_rows_and_stale_range_heuristic() {
    let p = corpus("chart-series-update");
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Model","before":3,"count":1}]),
    );
    let ch = part(&s, "xl/charts/chart1.xml");
    assert!(
        ch.contains("<f>'Model'!A4</f>") && ch.contains("<f>'Model'!$B$4:$E$4</f>"),
        "{ch}"
    );
    assert!(
        ch.contains("<f>'Model'!$B$2:$E$2</f>"),
        "series above the insert unchanged"
    );
    // add a Q5 column of data the chart does not cover -> stale_ranges warns
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"set_range","target":"Model!F1:F3","values":[["Q5"],[140],[80]]}]),
    );
    let v = s.verify().unwrap();
    let st = v
        .checks
        .iter()
        .find(|c| c.name == "xlsx.stale_ranges")
        .unwrap();
    assert_eq!(st.status, lumeo_core::CheckStatus::Warn, "{st:?}");
    assert!(
        st.locations.iter().any(|l| l.contains("F2")),
        "{:?}",
        st.locations
    );
}

#[test]
fn structured_reference_cache_invalidation() {
    let p = corpus("structured-reference-cache-invalidation");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Inputs!B2","value":150}]),
    );
    assert_eq!(
        recalculated(&r),
        ["Inputs!C2", "Inputs!D2", "Inputs!D4", "Inputs!D5"]
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains("<c r=\"C3\"><f>[@Amount]*2</f><v>400</v></c>"),
        "other rows keep caches"
    );
    assert!(
        x.contains("<c r=\"D3\"><f>History!B2</f><v>280</v></c>"),
        "unrelated formula keeps its cache"
    );
    assert!(x.contains("<c r=\"C2\"><f>[@Amount]*2</f></c>"), "{x}");
    // calcPr already had fullCalcOnLoad: workbook.xml untouched
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/worksheets/sheet1.xml"]
    );
    let eng = s.engine();
    let _ = eng;
    let v = s.verify().unwrap();
    assert_eq!(
        v.checks
            .iter()
            .find(|c| c.name == "xlsx.calc_flag")
            .unwrap()
            .status,
        lumeo_core::CheckStatus::Pass
    );
}

#[test]
fn write_cached_values_fills_stale_cells() {
    let p = corpus("structured-reference-cache-invalidation");
    let mut e = engine(&p);
    let mut receipt =
        lumeo_core::Receipt::new("xlsx", false, e.package().source_fingerprint().clone());
    e.apply(
        &[json!({"op":"set","target":"Inputs!B2","value":150})],
        &mut receipt,
    )
    .unwrap();
    assert_eq!(
        e.stale_formula_cells(),
        ["Inputs!C2", "Inputs!D2", "Inputs!D4", "Inputs!D5"]
    );
    let mut vals = std::collections::BTreeMap::new();
    vals.insert("Inputs!C2".to_string(), json!(300));
    vals.insert("Inputs!D2".to_string(), json!(350));
    vals.insert("Inputs!D4".to_string(), json!({"error": "#DIV/0!"}));
    vals.insert("Inputs!D5".to_string(), json!("n/a"));
    let mut r2 = lumeo_core::Receipt::new("xlsx", false, e.package().source_fingerprint().clone());
    e.write_cached_values(&vals, &mut r2).unwrap();
    assert!(e.stale_formula_cells().is_empty());
    assert_eq!(r2.items.len(), 4);
    assert!(r2
        .items
        .iter()
        .all(|i| i.cause == Cause::Recalculated && i.what == "cached_value"));
    let x = e.package().part_str("xl/worksheets/sheet1.xml").unwrap();
    assert!(
        x.contains("<c r=\"C2\"><f>[@Amount]*2</f><v>300</v></c>"),
        "{x}"
    );
    assert!(
        x.contains(
            "<c r=\"D4\" t=\"e\"><f>SUM(InputsTable[[#Data],[Amount]])</f><v>#DIV/0!</v></c>"
        ),
        "{x}"
    );
    assert!(x.contains("<c r=\"D5\" t=\"str\">"), "{x}");
    // non-formula cells are refused
    let mut bad = std::collections::BTreeMap::new();
    bad.insert("Inputs!B2".to_string(), json!(1));
    let err = e.write_cached_values(&bad, &mut r2).unwrap_err();
    assert_eq!(err.kind, RefusalKind::TargetNotFound);
}

#[test]
fn append_table_row_extends_table_and_copies_calculated_columns() {
    let p = corpus("structured-reference-cache-invalidation");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"append_table_row","table":"InputsTable","values":{"Item":"C","Amount":50}}]),
    );
    let t = part(&s, "xl/tables/table1.xml");
    assert!(
        t.contains(r#"ref="A1:C4""#) && t.contains(r#"<autoFilter ref="A1:C4" />"#),
        "{t}"
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains(r#"<c r="A4" t="inlineStr"><is><t>C</t></is></c><c r="B4"><v>50</v></c><c r="C4"><f>[@Amount]*2</f></c><c r="D4">"#), "{x}");
    let rec = recalculated(&r);
    assert!(
        rec.contains(&"Inputs!D2".to_string()) && rec.contains(&"Inputs!D5".to_string()),
        "{rec:?}"
    );
    assert!(!rec.contains(&"Inputs!C3".to_string()) && !rec.contains(&"Inputs!D3".to_string()));
    assert!(
        engine_bytes(bytes(&s))
            .workbook()
            .table("InputsTable")
            .unwrap()
            .rect
            .r2
            == 4
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/tables/table1.xml", "xl/worksheets/sheet1.xml"]
    );
    oracle(
        &bytes(&s),
        json!({"tables": {"InputsTable": {"ref": "A1:C4"}}, "cells": {"Inputs!C4": {"formula": "=[@Amount]*2"}, "Inputs!B4": {"value": 50}}}),
    );
    // unknown column -> options with the closest column
    let rf = refuse(
        &mut s,
        json!([{"op":"append_table_row","table":"InputsTable","values":{"Amont":5}}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["values"]["Amount"], 5);
    let rf = refuse(
        &mut s,
        json!([{"op":"append_table_row","table":"InputTable","values":{"Amount":5}}]),
    );
    assert_eq!(rf.options[0].ops[0]["table"], "InputsTable");
}

#[test]
fn only_dependent_caches_are_cleared() {
    let p = corpus("data-only-formula-custody");
    let mut s = session(&p);
    let r = commit(&mut s, json!([{"op":"set","target":"Model!B3","value":8}]));
    assert_eq!(recalculated(&r), ["Model!C3"]);
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains("<c r=\"C2\"><f>B2*2</f><v>200</v></c>"), "{x}");
    assert!(x.contains("<c r=\"C3\"><f>B2+B3</f></c>"));
    assert_eq!(
        s.engine().find("8", &json!({"in":"values"})).unwrap()["count"],
        1
    );
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Model!B2","value":101}]),
    );
    assert_eq!(recalculated(&r), ["Model!C2"], "C3 was already cleared");
}

#[test]
fn protected_inputs_only_unlocked_cells_are_writable() {
    let p = corpus("protected-input-format-update");
    let mut s = session(&p);
    let rf = refuse(&mut s, json!([{"op":"set","target":"Inputs!C2","value":1}]));
    assert_eq!(rf.kind, RefusalKind::ProtectedContent);
    assert!(rf.why.contains("B2"), "{}", rf.why);
    assert_eq!(rf.options[0].ops[0]["target"], "Inputs!B2");
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Inputs!B2","value":1200}]),
    );
    assert_eq!(recalculated(&r), Vec::<String>::new(), "C2 had no cache");
    let mut e = engine(&p);
    let mut rc = lumeo_core::Receipt::new("xlsx", false, e.package().source_fingerprint().clone());
    e.apply(
        &[json!({"op":"set","target":"Inputs!B2","value":1200})],
        &mut rc,
    )
    .unwrap();
    assert_eq!(e.stale_formula_cells(), ["Inputs!C2"]);
    let rf = refuse(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Inputs","before":2}]),
    );
    assert_eq!(rf.kind, RefusalKind::ProtectedContent);
}

#[test]
fn validation_source_follows_rename_and_delete_is_refused() {
    let p = corpus("validation-guided-input");
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Workflow Stages","to":"Stages"}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains("<formula1>'Stages'!$A$2:$A$4</formula1>"), "{x}");
    let rf = refuse(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Stages","start":2,"count":3}]),
    );
    assert_eq!(rf.kind, RefusalKind::WouldBreakReferences);
    assert!(rf.why.contains("data validation"), "{}", rf.why);
    // partial deletion shrinks the list source instead
    commit(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Stages","start":3,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(x.contains("<formula1>'Stages'!$A$2:$A$3</formula1>"), "{x}");
}

#[test]
fn comments_hyperlinks_and_validations_move_together() {
    let p = corpus("copy-format-extension");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Inputs","before":3,"count":1}]),
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(
            r#"<row r="5" ht="27" customHeight="1"><c r="B5"><f>B4*2</f><v>154</v></c></row>"#
        ),
        "{x}"
    );
    assert!(x.contains(r#"sqref="B4:B6""#) && x.contains(r#"<hyperlink ref="B6" r:id="rId1" />"#));
    let c = part(&s, "xl/comments/comment1.xml");
    assert!(c.contains(r#"<comment ref="B5""#), "{c}");
    let v = part(&s, "xl/drawings/commentsDrawing1.vml");
    assert!(v.contains("<ns2:Row>4</ns2:Row>"), "{v}");
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            "xl/comments/comment1.xml",
            "xl/drawings/commentsDrawing1.vml",
            "xl/worksheets/sheet1.xml"
        ]
    );
}

#[test]
fn regional_hiring_semantic_target_and_cross_sheet_dependents() {
    let p = corpus("regional-hiring-input-update");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"set","target":{"sheet":"FY2027 Plan","row":"EMEA","col":"Planned hires"},"value":12}]),
    );
    assert_eq!(r.items[0].location, "'FY2027 Plan'!C4");
    // dependents have no caches in this file, but they are tracked as stale
    let st: Vec<String> = {
        let any = s.engine().explain("'FY2027 Plan'!C4").unwrap();
        any["dependents"]["transitive"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    assert!(st.contains(&"Overview!B6".to_string()), "{st:?}");
    // wrong label -> options with closest labels
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":{"sheet":"FY2027 Plan","row":"EMEA","col":"Planed hires"},"value":12}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["target"]["col"], "Planned hires");
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":{"sheet":"FY2027 Plan","row":"EMEAA","col":"Planned hires"},"value":12}]),
    );
    assert_eq!(rf.options[0].ops[0]["target"]["row"], "EMEA");
    let rf = refuse(
        &mut s,
        json!([{"op":"set","target":"FY2027 Plann!C4","value":12}]),
    );
    assert_eq!(rf.kind, RefusalKind::TargetNotFound);
    assert_eq!(rf.options[0].ops[0]["target"], "'FY2027 Plan'!C4");
}

#[test]
fn pivot_source_rename_updates_cache_definition() {
    let p = corpus("pivot-source-edit-with-stale-cache");
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"rename_sheet","sheet":"Source","to":"Raw Data"}]),
    );
    let pc = part(&s, "xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(pc.contains(r#"sheet="Raw Data""#), "{pc}");
}

#[test]
fn formula_error_review_flags_real_errors_not_text() {
    let p = corpus("formula-error-review");
    let e = engine(&p);
    let checks = e.verify().unwrap();
    let fe = checks
        .iter()
        .find(|c| c.name == "xlsx.formula_errors")
        .unwrap();
    assert_eq!(fe.status, lumeo_core::CheckStatus::Fail);
    let locs = fe.locations.join("|");
    assert!(
        locs.contains("Close!B3: #REF!")
            && locs.contains("Close!B2: #DIV/0!")
            && locs.contains("Close!B5: #VALUE!")
    );
    assert!(
        !locs.contains("Close!B6") && !locs.contains("Close!B8"),
        "text mentioning errors is not an error: {locs}"
    );
}
