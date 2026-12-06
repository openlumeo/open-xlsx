//! More corpus scenarios: pivots, column deletion, sibling-part identity.

mod common;
use common::*;
use serde_json::json;

#[test]
fn formula_fed_pivot_update_clears_caches_and_flags_only_its_pivot() {
    let p = corpus("formula-fed-pivot-update");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Local!B2","value":120}]),
    );
    assert_eq!(recalculated(&r), ["Source!B2"]);
    let pc1 = part(&s, "xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(pc1.contains(r#"refreshOnLoad="1""#), "{pc1}");
    assert!(r.items.iter().any(|i| i.what == "pivot_refresh"));
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        [
            "xl/pivotCache/pivotCacheDefinition1.xml",
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/sheet2.xml"
        ],
        "the Costs pivot cache and every other part are untouched"
    );
}

#[test]
fn forecast_column_deletion_shrinks_every_range() {
    let p = corpus("forecast-quarter-column-insertion");
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"delete_cols","sheet":"Forecast","start":"C","count":1}]),
    );
    let f = part(&s, "xl/worksheets/sheet2.xml");
    assert!(f.contains("<c r=\"E2\"><f>SUM(B2:D2)</f></c>"), "{f}");
    assert!(f.contains("<c r=\"C3\"><f>C2*Drivers!$B$4</f></c>"), "{f}");
    assert!(
        f.contains(r#"<autoFilter ref="A1:E4"/>"#)
            && f.contains(r#"sqref="B4:D4""#)
            && f.contains(r#"sqref="B6:D6""#)
    );
    assert!(!f.contains(">Q2<"));
    let wb = part(&s, "xl/workbook.xml");
    assert!(
        wb.contains("Forecast!$B$1:$D$4") && wb.contains("'Forecast'!$A$1:$E$4"),
        "{wb}"
    );
    let sm = part(&s, "xl/worksheets/sheet3.xml");
    assert!(
        sm.contains("<f>Forecast!E2</f>")
            && sm.contains("INDEX(Forecast!B2:D2,1,COLUMNS(Forecast!B2:D2))"),
        "{sm}"
    );
    assert!(part(&s, "xl/charts/chart1.xml").contains("'Forecast'!$B$4:$D$4"));
    assert!(r.items.iter().any(|i| i.what == "cols_deleted"));
    oracle(
        &bytes(&s),
        json!({"cells": {"Forecast!E2": {"formula": "=SUM(B2:D2)"}, "Forecast!C1": {"value": "Q3"}, "Summary!B2": {"formula": "=Forecast!E4"}}, "names": {"ForecastQuarters": "Forecast!$B$1:$D$4"}}),
    );
}

#[test]
fn editing_one_sheet_leaves_x14_sheet_byte_identical() {
    let p = corpus("formula-repair-with-x14-validation");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    commit(
        &mut s,
        json!([{"op":"set_formula","target":"Summary!N22","formula":"=SUM(B22:M22)"}]),
    );
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/worksheets/sheet1.xml"]
    );
    let x = part(&s, "xl/worksheets/sheet1.xml");
    assert!(
        x.contains(r#"<c r="N18" s="3"><f>SUL(B18:M18)</f><v>220</v></c>"#),
        "unrelated cache kept: {x}"
    );
}

#[test]
fn cover_and_threaded_review_set_keeps_other_parts() {
    let p = corpus("cover-update-with-threaded-review");
    let orig = std::fs::read(&p).unwrap();
    let mut s = session(&p);
    let r = commit(
        &mut s,
        json!([{"op":"set","target":"Cover!D6","value":"Jordan Lee"}]),
    );
    assert_eq!(r.items[0].location, "Cover!D6");
    assert_eq!(
        changed_entries(&orig, &bytes(&s)),
        ["xl/worksheets/sheet1.xml"]
    );
    assert_eq!(cell_value(&s, "Cover", "D6"), "Jordan Lee");
    assert_eq!(cell_value(&s, "Cover", "D8"), "Maya Patel");
    // threaded comments on Review Log move with their cells
    let r = commit(
        &mut s,
        json!([{"op":"insert_rows","sheet":"Review Log","before":2,"count":1}]),
    );
    let tc = part(&s, "xl/threadedComments/threadedComment1.xml");
    assert!(
        tc.contains(r#"ref="B5""#) && !tc.contains(r#"ref="B3""#),
        "{tc}"
    );
    assert_eq!(tc.matches(r#"ref="B4""#).count(), 2, "{tc}");
    assert!(r.items.iter().any(|i| i.what == "rows_inserted"));
}

#[test]
fn plan_is_dry_and_batches_are_atomic() {
    let p = corpus("revenue-plan-row-insertion");
    let mut s = session(&p);
    let ops = vec![
        json!({"id":"a","op":"insert_rows","sheet":"Revenue Plan","before":6,"count":1}),
        json!({"id":"b","op":"set","target":"'Revenue Plan'!A6","value":"Scale"}),
    ];
    let plan = s.plan(&ops).unwrap();
    assert!(plan.dry_run);
    assert!(plan
        .parts
        .iter()
        .any(|p| p.part == "xl/worksheets/sheet1.xml"));
    assert!(!s.engine().package().is_dirty());
    // a failing op later in the batch leaves nothing applied
    let mut bad = ops.clone();
    bad.push(json!({"op":"set","target":"Nope!A1","value":1}));
    let err = s.commit(&bad, None).unwrap_err();
    assert_eq!(err.kind, lumeo_core::RefusalKind::TargetNotFound);
    assert!(
        err.location.as_deref().unwrap_or("").starts_with("ops[2]"),
        "{err}"
    );
    assert!(!s.engine().package().is_dirty());
    let r = s.commit(&ops, None).unwrap();
    assert_eq!(r.op_ids, ["a", "b"]);
    assert_eq!(cell_value(&s, "Revenue Plan", "A6"), "Scale");
    assert_eq!(
        cell_formula(&s, "Revenue Plan", "D8").unwrap(),
        "=SUM(D5:D7)"
    );
    let v = s.verify().unwrap();
    assert!(v.passed, "{v:?}");
}

/// Regression (bench/office-h2h): an error already in the file must not block
/// saving an unrelated edit, while errors the edit creates still fail verify.
#[test]
fn preexisting_errors_do_not_fail_verify_but_new_ones_do() {
    let p = corpus("formula-repair-with-x14-validation");
    let mut s = session(&p);
    // Before any edit the file's own #NAME? cells fail verify (unchanged).
    assert!(!s.verify().unwrap().passed);
    // Repair N18 only; N22 keeps its pre-existing SUL() typo as asked.
    commit(
        &mut s,
        json!([{"op":"set_formula","target":"Summary!N18","formula":"=SUM(B18:M18)"}]),
    );
    let v = s.verify().unwrap();
    assert!(v.passed, "{v:?}");
    let fe = v
        .checks
        .iter()
        .find(|c| c.name == "xlsx.formula_errors")
        .unwrap();
    assert_eq!(fe.status, lumeo_core::CheckStatus::Warn);
    assert_eq!(
        fe.locations,
        ["Summary!N22: #NAME? (already in the file before this edit)"]
    );
    assert!(!fe.options.is_empty(), "the fix is still offered");

    // A #REF! created by the edit itself still fails.
    let p = corpus("discontinued-product-row-deletion");
    let mut s = session(&p);
    assert!(s.verify().unwrap().passed);
    commit(
        &mut s,
        json!([{"op":"delete_rows","sheet":"Product Plan","start":5,"count":1,"allow_ref_errors":true}]),
    );
    let v = s.verify().unwrap();
    assert!(!v.passed, "{v:?}");
    let fe = v
        .checks
        .iter()
        .find(|c| c.name == "xlsx.formula_errors")
        .unwrap();
    assert!(
        fe.locations
            .iter()
            .any(|l| l.starts_with("Summary!B1: #REF!")),
        "{fe:?}"
    );
}
