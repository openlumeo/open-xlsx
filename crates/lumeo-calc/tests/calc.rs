//! End-to-end tests on generated workbooks (see tests/fixtures/gen_fixtures.py)
//! and the MIT-licensed Paper Office eval corpus.

use lumeo_calc::{certify, evaluate, recalc, CalcValue, Divergence};
use lumeo_core::{Package, RefusalKind};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> Vec<u8> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn corpus_files() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/paper-evals");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus directory")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "xlsx"))
        .collect();
    v.sort();
    assert!(!v.is_empty(), "no corpus files found in {}", dir.display());
    v
}

fn num(n: f64) -> CalcValue {
    CalcValue::Number(n)
}

#[test]
fn recalc_computes_every_formula_cell() {
    let r = recalc(&fixture("whatif.xlsx")).unwrap();
    let v = &r.values;
    assert_eq!(v.len(), 17, "{v:?}");
    assert!(v["Inputs!B3"].matches(&num(100.0)));
    assert!(v["Inputs!B4"].matches(&num(10.0)));
    assert!(v["Inputs!B5"].matches(&num(90.0)));
    // Shared formula children (E2:E5 have no formula text of their own).
    for r in 1..=5 {
        assert!(
            v[&format!("Inputs!E{r}")].matches(&num(r as f64 * 10.0)),
            "E{r}"
        );
    }
    assert!(v["Summary Q1!A1"].matches(&num(108.0)));
    assert!(v["Summary Q1!A2"].matches(&num(15.43)));
    assert_eq!(v["Summary Q1!A3"], CalcValue::Text("Net: 90.00".into()));
    assert_eq!(v["Summary Q1!A4"], CalcValue::Bool(true));
    assert_eq!(v["Summary Q1!A5"], CalcValue::Error("#DIV/0!".into()));
    // Stale cache (999) and missing cache are both recomputed.
    assert!(v["Summary Q1!A7"].matches(&num(101.0)));
    assert!(v["Summary Q1!A8"].matches(&num(200.0)));
    assert!(v["Summary Q1!A9"].matches(&num(150.0)));

    assert_eq!(
        r.unsupported_functions.iter().cloned().collect::<Vec<_>>(),
        vec!["FILTERXML".to_string()]
    );
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("Summary Q1!A6") && w.contains("FILTERXML")),
        "{:?}",
        r.warnings
    );
}

#[test]
fn certify_reports_matches_divergences_and_missing_caches() {
    let r = certify(&fixture("whatif.xlsx")).unwrap();
    assert_eq!(r.formula_cells, 17);
    assert_eq!(r.matched, 14);
    assert_eq!(r.no_cached_value, vec!["Summary Q1!A8".to_string()]);
    assert_eq!(
        r.diverged,
        vec![
            Divergence {
                cell: "Summary Q1!A6".into(),
                cached: num(5.0),
                computed: CalcValue::Error("#NAME?".into()),
            },
            Divergence {
                cell: "Summary Q1!A7".into(),
                cached: num(999.0),
                computed: num(101.0),
            },
        ]
    );
    assert!(r.unsupported_functions.contains("FILTERXML"));
    // The report serializes with the documented value encoding.
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(
        json["diverged"][0]["computed"],
        serde_json::json!({"error": "#NAME?"})
    );
}

#[test]
fn certify_function_coverage_against_python_oracle() {
    // 56 formulas whose cached values were computed in Python. The two
    // divergences are IronCalc gaps, pinned so a change shows up here.
    let r = certify(&fixture("functions.xlsx")).unwrap();
    assert_eq!(r.formula_cells, 56);
    assert!(r.no_cached_value.is_empty());
    let cells: Vec<&str> = r.diverged.iter().map(|d| d.cell.as_str()).collect();
    assert_eq!(
        cells,
        vec![
            "Funcs!B34", // TEXTJOIN(",",TRUE,"a","","b"): IronCalc keeps the empty string
            "Funcs!B53", // Data!C1*Rate with Rate a constant defined name: #NAME?
        ],
        "{:#?}",
        r.diverged
    );
    assert_eq!(r.matched, 54);
}

#[test]
fn evaluate_what_if_changes_dependents_only_in_memory() {
    let bytes = fixture("whatif.xlsx");
    let before = bytes.clone();
    let outputs = vec![
        "Inputs!B3".to_string(),
        "Inputs!B5".to_string(),
        "'Summary Q1'!A1".to_string(),
        "Summary Q1!A3".to_string(),
        "Inputs!B2".to_string(),
    ];
    let base = evaluate(&bytes, &[], &outputs).unwrap();
    assert!(base["'Summary Q1'!A1"].matches(&num(108.0)));

    // Qty 8 -> 10: total 125, discount 12.5, net 112.5, summary 135.
    let out = evaluate(&bytes, &[("Inputs!B2".into(), num(10.0))], &outputs).unwrap();
    assert!(out["Inputs!B3"].matches(&num(125.0)), "{out:?}");
    assert!(out["Inputs!B5"].matches(&num(112.5)));
    assert!(out["'Summary Q1'!A1"].matches(&num(135.0)));
    assert_eq!(out["Summary Q1!A3"], CalcValue::Text("Net: 112.50".into()));
    assert!(out["Inputs!B2"].matches(&num(10.0)));

    // Below the discount threshold the IF branch flips.
    let out = evaluate(
        &bytes,
        &[
            ("Inputs!B1".into(), num(5.0)),
            ("Inputs!B2".into(), num(2.0)),
        ],
        &["Inputs!B4".to_string(), "Inputs!B5".to_string()],
    )
    .unwrap();
    assert!(out["Inputs!B4"].matches(&num(0.0)));
    assert!(out["Inputs!B5"].matches(&num(10.0)));

    // Text and empty inputs propagate as Excel would.
    let out = evaluate(
        &bytes,
        &[("Inputs!B1".into(), CalcValue::Text("n/a".into()))],
        &["Inputs!B3".to_string()],
    )
    .unwrap();
    assert_eq!(out["Inputs!B3"], CalcValue::Error("#VALUE!".into()));
    let out = evaluate(
        &bytes,
        &[("Inputs!B1".into(), CalcValue::Empty)],
        &["Inputs!B3".to_string()],
    )
    .unwrap();
    assert!(out["Inputs!B3"].matches(&num(0.0)));

    assert_eq!(bytes, before, "evaluate must not touch the input");
}

#[test]
fn evaluate_refuses_bad_targets() {
    let bytes = fixture("whatif.xlsx");
    let e = evaluate(&bytes, &[], &["Nope!A1".to_string()]).unwrap_err();
    assert_eq!(e.kind, RefusalKind::TargetNotFound);
    assert!(e.why.contains("'Inputs'"), "{}", e.why);
    let e = evaluate(&bytes, &[("B2".into(), num(1.0))], &[]).unwrap_err();
    assert_eq!(e.kind, RefusalKind::InvalidOp);
    let e = evaluate(&bytes, &[("Inputs!B2".into(), num(f64::NAN))], &[]).unwrap_err();
    assert_eq!(e.kind, RefusalKind::InvalidOp);
}

#[test]
fn ironcalc_panic_becomes_refusal() {
    // IronCalc indexes sheets by localSheetId without a bounds check.
    let mut pkg = Package::open_bytes(fixture("whatif.xlsx")).unwrap();
    let wb = pkg.part_str("xl/workbook.xml").unwrap();
    let wb = wb.replace(
        "</sheets>",
        r#"</sheets><definedNames><definedName name="X" localSheetId="9">Inputs!$A$1</definedName></definedNames>"#,
    );
    pkg.set_part("xl/workbook.xml", wb.into_bytes()).unwrap();
    let bytes = pkg.to_bytes().unwrap();
    for e in [
        recalc(&bytes).unwrap_err(),
        certify(&bytes).unwrap_err(),
        evaluate(&bytes, &[], &[]).unwrap_err(),
    ] {
        assert_eq!(e.kind, RefusalKind::UnsupportedStructure, "{e}");
        assert!(e.why.contains("IronCalc"), "{}", e.why);
    }
}

#[test]
fn non_workbook_packages_are_refused() {
    let e = recalc(b"PK\x03\x04 definitely not a zip").unwrap_err();
    assert_eq!(e.kind, RefusalKind::NotAZip);
    let docx = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/paper-evals/rich-block-insertion--eval_fixture_03_structured_surfaces.docx"),
    )
    .unwrap();
    let e = recalc(&docx).unwrap_err();
    assert_eq!(e.kind, RefusalKind::UnsupportedStructure, "{e}");
    assert!(e.why.contains("not an Excel workbook"), "{}", e.why);
}

#[test]
fn corpus_never_panics_and_matches_fidelity_md() {
    let (mut cells, mut matched, mut diverged, mut missing) = (0, 0, 0, 0);
    for path in corpus_files() {
        let bytes = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let r = certify(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let calc = recalc(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(calc.values.len(), r.formula_cells, "{name}");
        assert_eq!(
            r.matched + r.diverged.len() + r.no_cached_value.len(),
            r.formula_cells,
            "{name}"
        );
        cells += r.formula_cells;
        matched += r.matched;
        diverged += r.diverged.len();
        missing += r.no_cached_value.len();
    }
    // These totals are the ones published in FIDELITY.md. If they change,
    // regenerate it: cargo run -q -p lumeo-calc --example fidelity -- tests/corpus/paper-evals
    assert_eq!(
        (cells, matched, diverged, missing),
        (74, 20, 5, 49),
        "corpus fidelity changed; update FIDELITY.md"
    );
}

#[test]
fn corpus_cells_without_cache_compute_hand_checked_values() {
    // Spot checks of values verified by hand against the sheet inputs.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/paper-evals");
    let r =
        recalc(&std::fs::read(dir.join("regional-hiring-input-update--hiring-plan.xlsx")).unwrap())
            .unwrap();
    assert!(r.values["Overview!B5"].matches(&num(284.0)));
    assert!(r.values["FY2028 Outlook!E7"].matches(&num(303.0)));
    let r = recalc(
        &std::fs::read(dir.join("forecast-quarter-column-insertion--quarterly-forecast.xlsx"))
            .unwrap(),
    )
    .unwrap();
    assert!(r.values["Forecast!F3"].matches(&num(296.36)));
    assert!(r.values["Summary!B3"].matches(&num(140.0)));
    let r = recalc(&std::fs::read(dir.join("formula-error-review--monthly-close.xlsx")).unwrap())
        .unwrap();
    assert_eq!(r.values["Close!B3"], CalcValue::Error("#REF!".into()));
    assert!(r.values["Close!B7"].matches(&num(2.0)));
}
