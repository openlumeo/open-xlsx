use lumeo_core::{Package, Session};
use lumeo_office::{open_bytes, FormatEngine, GenericEngine, Limits, RefusalKind};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// These tests cover GenericEngine on every format, so they force it even for
/// xlsx (which `lumeo_office::open` now routes to the real Excel engine).
fn open(p: &Path, limits: Limits) -> lumeo_core::Result<Session> {
    let pkg = Package::open_path_with(p, limits)?;
    let ext: &'static str = match p.extension().and_then(|e| e.to_str()) {
        Some("xlsx") => "xlsx",
        Some("docx") => "docx",
        Some("pptx") => "pptx",
        _ => "zip",
    };
    Ok(Session::new(
        Box::new(GenericEngine::new(pkg, ext)),
        Some(p.to_path_buf()),
    ))
}

fn corpus(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/paper-evals")
        .join(name)
}

fn office_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(corpus(""))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("xlsx" | "docx" | "pptx")
            )
        })
        .collect();
    v.sort();
    assert!(v.len() >= 19, "corpus missing");
    v
}

fn tokens(v: &Value) -> usize {
    serde_json::to_string(v).unwrap().len().div_ceil(4)
}

const DOCX: &str = "rich-block-insertion--eval_fixture_03_structured_surfaces.docx";
const PPTX: &str = "freeze-autofit-with-explicit-sizing--eval_fixture_02_text.pptx";
const XLSX: &str = "revenue-plan-row-insertion--revenue-plan.xlsx";

#[test]
fn outline_respects_budget_on_every_corpus_file() {
    for p in office_files() {
        let s = open(&p, Limits::default()).unwrap_or_else(|r| panic!("{}: {r}", p.display()));
        let ext = p.extension().unwrap().to_str().unwrap();
        assert_eq!(s.engine().format(), ext);
        for budget in [300, 1500, 20_000] {
            let o = s
                .engine()
                .outline(budget)
                .unwrap_or_else(|r| panic!("{} @{budget}: {r}", p.display()));
            assert!(
                tokens(&o) <= budget,
                "{} @{budget}: {} tokens",
                p.display(),
                tokens(&o)
            );
            assert_eq!(o["editable"], false);
        }
        let big = s.engine().outline(100_000).unwrap();
        assert_eq!(big["omitted_parts"], 0, "{}", p.display());
        // The main document part is listed first.
        let main = big["main_part"].as_str().unwrap();
        assert_eq!(big["parts"][0]["part"], main);
        // Every part can be read or reports itself as binary.
        for part in big["parts"].as_array().unwrap() {
            let name = part["part"].as_str().unwrap();
            let r = s.engine().read(name, 0, 50).unwrap();
            assert!(r["binary"] == true || r["text"].is_string(), "{name}");
        }
    }
}

#[test]
fn tiny_budget_is_refused_with_a_fix() {
    let s = open(&corpus(DOCX), Limits::default()).unwrap();
    let err = s.engine().outline(10).unwrap_err();
    assert_eq!(err.kind, RefusalKind::InvalidOp);
    assert_eq!(err.options[0].call.as_ref().unwrap()["tool"], "outline");
}

#[test]
fn read_pages_by_characters() {
    let s = open(&corpus(DOCX), Limits::default()).unwrap();
    let e = s.engine();
    let first = e.read("word/document.xml", 0, 100).unwrap();
    assert_eq!(first["returned_chars"], 100);
    assert_eq!(first["next_offset"], 100);
    let total = first["total_chars"].as_u64().unwrap() as usize;
    let second = e.read("/WORD/document.xml", 100, 100_000).unwrap();
    assert_eq!(
        second["returned_chars"].as_u64().unwrap() as usize,
        total - 100
    );
    assert!(second["next_offset"].is_null());
    let text = format!(
        "{}{}",
        first["text"].as_str().unwrap(),
        second["text"].as_str().unwrap()
    );
    assert_eq!(
        text,
        e.package().part_str("word/document.xml").unwrap(),
        "pages concatenate to the part"
    );
    let bin = e.read("docProps/thumbnail.jpeg", 0, 10).unwrap();
    assert_eq!(bin["binary"], true);
    let err = e.read("document.xml", 0, 10).unwrap_err();
    assert_eq!(err.kind, RefusalKind::TargetNotFound);
    assert_eq!(
        err.options[0].call.as_ref().unwrap()["target"],
        "word/document.xml"
    );
}

#[test]
fn find_strips_tags_across_formats() {
    let s = open(&corpus(DOCX), Limits::default()).unwrap();
    let r = s.engine().find("review meeting", &Value::Null).unwrap();
    assert!(r["total"].as_u64().unwrap() >= 1);
    assert_eq!(r["matches"][0]["part"], "word/document.xml");
    assert!(r["matches"][0]["snippet"]
        .as_str()
        .unwrap()
        .contains("review meeting"));

    let s = open(&corpus(PPTX), Limits::default()).unwrap();
    let r = s.engine().find("meridian review", &json!({})).unwrap();
    assert!(r["total"].as_u64().unwrap() >= 1);
    let r = s
        .engine()
        .find("meridian review", &json!({"case_sensitive": true}))
        .unwrap();
    assert_eq!(r["total"], 0);

    let s = open(&corpus(XLSX), Limits::default()).unwrap();
    let e = s.engine();
    let f = e.find("SUM(B5", &json!({"in": "formulas"})).unwrap();
    assert_eq!(f["matches"][0]["part"], "xl/worksheets/sheet1.xml");
    let v = e.find("SUM(B5", &json!({"in": "values"})).unwrap();
    assert_eq!(v["total"], 0);
    let v = e
        .find("Starter", &json!({"in": "values", "limit": 1}))
        .unwrap();
    assert_eq!(v["matches"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.find("x", &json!({"bogus": 1})).unwrap_err().kind,
        RefusalKind::InvalidOp
    );
    assert_eq!(
        e.find("", &Value::Null).unwrap_err().kind,
        RefusalKind::InvalidOp
    );
}

#[test]
fn explain_reports_relationships_both_ways() {
    let s = open(&corpus(XLSX), Limits::default()).unwrap();
    let e = s.engine();
    let x = e.explain("xl/worksheets/sheet1.xml").unwrap();
    assert_eq!(x["relationships_in"][0]["from"], "xl/workbook.xml");
    assert_eq!(x["relationships_out"][0]["type"], "drawing");
    assert_eq!(x["relationships_out"][0]["exists"], true);
    let root = e.explain("/").unwrap();
    assert_eq!(root["part"], "(package root)");
    assert!(root["relationships_out"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["type"] == "officeDocument"));
}

#[test]
fn every_edit_is_refused_and_nothing_changes() {
    for name in [DOCX, PPTX, XLSX] {
        let mut s = open(&corpus(name), Limits::default()).unwrap();
        let r0 = s.revision();
        let ops = vec![json!({"op": "set_value", "target": "A1", "value": 1})];
        let err = s.plan(&ops).unwrap_err();
        assert_eq!(err.kind, RefusalKind::InvalidOp);
        assert!(err.options.is_empty());
        assert!(err.why.contains("no edit engine"), "{}", err.why);
        let err = s.commit(&ops, Some(&r0)).unwrap_err();
        assert_eq!(err.kind, RefusalKind::InvalidOp);
        assert_eq!(s.revision(), r0);
        assert!(!s.engine().package().is_dirty());
        let v = s.verify().unwrap();
        assert!(v.passed);
        assert_eq!(s.engine().op_schema()["editable"], false);
    }
}

#[test]
fn open_bytes_and_hostile_input() {
    let bytes = std::fs::read(corpus(DOCX)).unwrap();
    let s = open_bytes(bytes, "").unwrap();
    assert_eq!(s.engine().format(), "docx");
    assert!(s.path().is_none());
    let hostile = corpus("../hostile/not_a_zip.zip");
    assert_eq!(
        open(&hostile, Limits::default()).err().unwrap().kind,
        RefusalKind::NotAZip
    );
    let txt = std::fs::read(corpus("LICENSE-paper-office-evals")).unwrap();
    assert_eq!(
        open_bytes(txt, "txt").err().unwrap().kind,
        RefusalKind::NotAZip
    );
}

#[test]
fn engine_trait_object_is_clonable() {
    let s = open(&corpus(XLSX), Limits::default()).unwrap();
    let c: Box<dyn FormatEngine> = s.engine().box_clone();
    assert_eq!(c.format(), "xlsx");
}
