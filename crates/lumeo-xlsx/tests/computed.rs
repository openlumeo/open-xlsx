//! Formula cells the file has no saved value for: computed through the
//! installed calculation engine (a counting fake here; IronCalc is wired in
//! by lumeo-office and tested there), and the `errors` read target.

mod common;
use common::*;
use lumeo_core::{FormatEngine, Package, RefusalKind, Session};
use lumeo_xlsx::model::Val;
use lumeo_xlsx::{Computed, Computer, XlsxEngine};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A1 = 2; B1 `=A1*3` and B3 `=B1+1` have no saved value, B2 `=A1+1` has
/// one; B40 `=A1` (no saved value) is far down the sheet.
fn uncached_book() -> Vec<u8> {
    Book::new()
        .sheet(
            "S",
            &format!(
                r#"<sheetData><row r="1">{}<c r="B1"><f>A1*3</f></c></row><row r="2">{}<c r="B2"><f>A1+1</f><v>3</v></c></row><row r="3"><c r="B3"><f>B1+1</f><v/></c></row><row r="40"><c r="B40"><f>A1</f></c></row></sheetData>"#,
                numc("A1", 2.0),
                istr("A2", "saved"),
            ),
        )
        .build()
}

fn counting(out: Computed) -> (Computer, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    (
        Arc::new(move |_: &[u8]| {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(out.clone())
        }),
        calls,
    )
}

fn values(pairs: &[(&str, f64)]) -> Computed {
    Computed {
        values: pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Val::Num(*v)))
            .collect(),
        ..Default::default()
    }
}

#[test]
fn unsaved_formula_values_are_computed_once_and_only_when_shown() {
    let orig = uncached_book();
    let mut e = XlsxEngine::from_package(Package::open_bytes(orig.clone()).unwrap()).unwrap();
    let (computer, calls) = counting(values(&[("S!B1", 6.0), ("S!B3", 7.0), ("S!B40", 2.0)]));
    e.set_computer(computer);

    // nothing unsaved on the page: no calculation
    let v = e.read("S!A2:B2", 0, 0).unwrap();
    assert_eq!(find_cell(&v, "B2")["value"], 3);
    assert!(find_cell(&v, "B2").get("computed").is_none());
    let v = e.read("S", 1, 1).unwrap();
    assert_eq!(v["rows"][0]["row"], 2, "page 2 holds only the saved row");
    e.outline(2000).unwrap();
    e.read("pivots", 0, 0).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // an unsaved formula on the page: computed, and marked as such
    let v = e.read("S", 0, 0).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        find_cell(&v, "B1"),
        &json!({"addr": "B1", "value": 6, "type": "number", "formula": "=A1*3", "computed": true})
    );
    assert_eq!(find_cell(&v, "B3")["value"], 7);
    assert_eq!(find_cell(&v, "B40")["computed"], true);
    assert!(v.get("calc_note").is_none());
    // once per document state, shared with clones (Session::plan clones)
    e.read("S", 0, 0).unwrap();
    e.explain("S!B3").unwrap();
    let clone = e.box_clone();
    assert_eq!(
        clone.read("S!B1", 0, 0).unwrap()["rows"][0]["cells"][0]["value"],
        6
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // explain shows the computed value of the cell and of its precedents
    let x = e.explain("S!B3").unwrap();
    assert_eq!(x["cell"]["value"], 7);
    assert_eq!(
        x["precedents"][0]["values"][0],
        json!({"addr": "B1", "value": 6, "computed": true})
    );
    // find reports it too
    let f = e.find("B1+1", &json!({"in": "formulas"})).unwrap();
    assert_eq!(f["matches"][0]["value"], 7);
    assert_eq!(f["matches"][0]["computed"], true);

    // nothing was written
    assert!(!e.package().is_dirty());
    assert_eq!(e.to_bytes().unwrap(), orig);

    // an edit is a new document state: computed again on the next read
    let mut sess = Session::new(Box::new(e), None);
    commit(
        &mut sess,
        json!([{"op": "set", "target": "S!A2", "value": "x"}]),
    );
    sess.engine().read("S", 0, 0).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn the_outline_never_shows_an_unsaved_formula_as_empty() {
    let e = engine_bytes(uncached_book());
    let o = e.outline(2000).unwrap();
    assert_eq!(o["sheets"][0]["sample"]["rows"][0], json!([2, "=A1*3"]));
    assert_eq!(o["sheets"][0]["sample"]["rows"][1], json!(["saved", 3]));
}

#[test]
fn what_cannot_be_computed_says_so() {
    // no calculation engine attached (lumeo-xlsx on its own)
    let e = engine_bytes(uncached_book());
    let v = e.read("S", 0, 0).unwrap();
    assert_eq!(
        find_cell(&v, "B1"),
        &json!({"addr": "B1", "value": null, "type": "unknown", "formula": "=A1*3", "uncomputed": "workbook not recalculated"})
    );
    assert!(v["calc_note"]
        .as_str()
        .unwrap()
        .contains("no calculation engine"));
    // a page without such cells carries no note
    assert!(e.read("S!A2:B2", 0, 0).unwrap().get("calc_note").is_none());

    // the engine fails for the whole workbook
    let mut e = engine_bytes(uncached_book());
    e.set_computer(Arc::new(|_: &[u8]| {
        Err(lumeo_core::Refusal::new(
            RefusalKind::UnsupportedStructure,
            "the calculation engine could not load this workbook: boom. Keep the cached values",
        ))
    }));
    let v = e.read("S!B1", 0, 0).unwrap();
    assert_eq!(find_cell(&v, "B1")["type"], "unknown");
    assert_eq!(
        v["calc_note"],
        "formulas could not be recalculated (the calculation engine could not load this workbook: boom)"
    );

    // one cell the engine cannot evaluate: it and its dependents are unknown,
    // the rest is computed
    let mut e = engine_bytes(uncached_book());
    let mut out = values(&[("S!B1", 0.0), ("S!B3", 1.0), ("S!B40", 2.0)]);
    out.untrusted
        .insert("S!B1".into(), "IronCalc has no FOO".into());
    e.set_computer(counting(out).0);
    let v = e.read("S", 0, 0).unwrap();
    assert_eq!(find_cell(&v, "B1")["uncomputed"], "IronCalc has no FOO");
    assert_eq!(find_cell(&v, "B1")["value"], Value::Null);
    assert_eq!(
        find_cell(&v, "B3")["uncomputed"],
        "depends on a cell that could not be computed"
    );
    assert_eq!(find_cell(&v, "B40")["value"], 2);
    assert!(
        v.get("calc_note").is_none(),
        "per-cell reasons need no note"
    );

    // no value of the workbook can be trusted
    let mut e = engine_bytes(uncached_book());
    let mut out = values(&[("S!B1", 6.0)]);
    out.untrusted_workbook = Some("1904 dates".into());
    e.set_computer(counting(out).0);
    let v = e.read("S!B1", 0, 0).unwrap();
    assert_eq!(find_cell(&v, "B1")["value"], Value::Null);
    assert!(v["calc_note"].as_str().unwrap().contains("1904 dates"));
}

#[test]
fn fill_stale_writes_trusted_values_and_seeds_the_next_read() {
    let mut e = engine_bytes(uncached_book());
    let (computer, calls) = counting(values(&[]));
    e.set_computer(computer);
    let mut sess = Session::new(Box::new(e), None);
    commit(
        &mut sess,
        json!([{"op": "set", "target": "S!A1", "value": 4}]),
    );
    let mut out = values(&[
        ("S!B1", 12.0),
        ("S!B2", 5.0),
        ("S!B3", 13.0),
        ("S!B40", 4.0),
    ]);
    out.untrusted
        .insert("S!B1".into(), "IronCalc has no FOO".into());
    let mut outcome = None;
    sess.amend(|engine, r| {
        let any: &mut dyn std::any::Any = engine;
        let x = any.downcast_mut::<XlsxEngine>().unwrap();
        outcome = Some(x.fill_stale(out, r)?);
        Ok(())
    })
    .unwrap();
    let (filled, kept) = outcome.unwrap();
    // B1 is not trusted, so neither is B3 = B1+1
    assert_eq!(filled, vec!["S!B2".to_string(), "S!B40".to_string()]);
    assert_eq!(kept, vec!["S!B1".to_string(), "S!B3".to_string()]);
    let v = sess.engine().read("S", 0, 0).unwrap();
    assert_eq!(find_cell(&v, "B2")["value"], 5);
    assert!(
        find_cell(&v, "B2").get("computed").is_none(),
        "now saved in the file"
    );
    assert_eq!(find_cell(&v, "B40")["value"], 4);
    assert_eq!(find_cell(&v, "B1")["uncomputed"], "IronCalc has no FOO");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the read reused the values"
    );
}

/// Errors of every kind: saved, computed, in formula text only, and text
/// that merely mentions an error.
fn error_book() -> Vec<u8> {
    Book::new()
        .sheet(
            "Close",
            &format!(
                r#"<sheetData><row r="1">{}<c r="B1" t="e"><v>#DIV/0!</v></c></row><row r="2"><c r="B2"><f>SUM(#REF!,1)</f><v/></c></row><row r="3"><c r="B3" t="e"><f>A9/0</f><v>#DIV/0!</v></c></row><row r="4"><c r="B4" t="str"><f>"see #REF! in the guide"</f><v>see #REF! in the guide</v></c></row><row r="5"><c r="B5"><f>IFERROR(Gone!#REF!,0)</f><v>0</v></c></row><row r="6"><c r="B6"><f>NOSUCHFN(1)</f></c></row><row r="7">{}</row><row r="8"><c r="B8"><f>1+1</f><v>2</v></c></row></sheetData>"#,
                istr("A1", "Check"),
                istr("B7", "Example: #N/A"),
            ),
        )
        .sheet(
            "Other Sheet",
            r#"<sheetData><row r="1"><c r="A1"><f>#N/A</f></c></row></sheetData>"#,
        )
        .build()
}

#[test]
fn errors_lists_saved_computed_and_formula_errors() {
    let mut e = engine_bytes(error_book());
    let (computer, calls) = counting(Computed {
        values: [
            ("Close!B2".to_string(), Val::Err("#REF!".into())),
            ("Close!B6".to_string(), Val::Err("#NAME?".into())),
            ("Other Sheet!A1".to_string(), Val::Err("#N/A".into())),
        ]
        .into_iter()
        .collect(),
        untrusted: [(
            "Close!B6".to_string(),
            "IronCalc has no NOSUCHFN".to_string(),
        )]
        .into_iter()
        .collect(),
        untrusted_workbook: None,
    });
    e.set_computer(computer);
    let v = e.read("errors", 0, 0).unwrap();
    assert_eq!(
        v["errors"],
        json!([
            {"addr": "Close!B1", "error": "#DIV/0!", "from": "cached"},
            {"addr": "Close!B2", "error": "#REF!", "from": "computed", "formula": "=SUM(#REF!,1)"},
            {"addr": "Close!B3", "error": "#DIV/0!", "from": "cached", "formula": "=A9/0"},
            {"addr": "Close!B5", "error": "#REF!", "from": "formula", "formula": "=IFERROR(Gone!#REF!,0)", "value": 0},
            {"addr": "Close!B6", "error": "#NAME?", "from": "formula", "formula": "=NOSUCHFN(1)", "uncomputed": "IronCalc has no NOSUCHFN"},
            {"addr": "'Other Sheet'!A1", "error": "#N/A", "from": "computed", "formula": "=#N/A"},
        ]),
        "{v}"
    );
    assert_eq!(v["count"], 6);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // one sheet, and paging
    let o = e.read("errors:Other Sheet", 0, 0).unwrap();
    assert_eq!(o["count"], 1);
    let p = e.read("errors", 4, 1).unwrap();
    assert_eq!(p["errors"][0]["addr"], "Close!B6");
    assert_eq!(p["next_offset"], 5);
    // the cell read agrees
    let c = e.read("Close!B5:B6", 0, 0).unwrap();
    assert_eq!(find_cell(&c, "B5")["formula_error"], "#REF!");
    assert_eq!(find_cell(&c, "B5")["value"], 0);
    assert_eq!(find_cell(&c, "B6")["formula_error"], "#NAME?");
    assert!(find_cell(&e.read("Close!B2", 0, 0).unwrap(), "B2")
        .get("formula_error")
        .is_none());

    // without any calculation: literal error tokens are still reported
    let e = engine_bytes(error_book());
    let v = e.read("errors", 0, 0).unwrap();
    let got: Vec<(&str, &str, &str)> = v["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["addr"].as_str().unwrap(),
                x["error"].as_str().unwrap(),
                x["from"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("Close!B1", "#DIV/0!", "cached"),
            ("Close!B2", "#REF!", "formula"),
            ("Close!B3", "#DIV/0!", "cached"),
            ("Close!B5", "#REF!", "formula"),
            ("Close!B6", "#NAME?", "formula"),
            ("'Other Sheet'!A1", "#N/A", "formula"),
        ]
    );
    assert_eq!(v["errors"][1]["uncomputed"], "workbook not recalculated");
    assert!(v["calc_note"]
        .as_str()
        .unwrap()
        .contains("no calculation engine"));
    assert!(!e.package().is_dirty());

    // a sheet called "Errors" is read as the sheet; "errors:" is the listing
    let e = engine_bytes(
        Book::new()
            .sheet(
                "Errors",
                r#"<sheetData><row r="1"><c r="A1" t="e"><v>#N/A</v></c></row></sheetData>"#,
            )
            .build(),
    );
    assert_eq!(e.read("errors", 0, 0).unwrap()["sheet"], "Errors");
    assert_eq!(e.read("errors:", 0, 0).unwrap()["count"], 1);
}
