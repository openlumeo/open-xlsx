//! `lumeo_office::create`: new workbooks and documents on disk, overwrite
//! protection, and formula values filled by recalculation after authoring ops.

use lumeo_office::{create, create_in_memory, CreateOptions, RefusalKind};
#[cfg(any(feature = "xlsx", feature = "docx"))]
use lumeo_office::{open, Limits};
#[cfg(any(feature = "xlsx", feature = "docx"))]
use serde_json::json;

fn err(r: lumeo_office::Result<lumeo_office::Session>) -> lumeo_office::Refusal {
    match r {
        Err(e) => e,
        Ok(_) => panic!("expected a refusal"),
    }
}

#[cfg(feature = "xlsx")]
#[test]
fn create_writes_a_file_and_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.xlsx");
    let mut s = create(
        &path,
        "xlsx",
        &["Summary", "Data"],
        &CreateOptions::default(),
    )
    .unwrap();
    assert!(path.exists());
    assert_eq!(s.path(), Some(path.as_path()));
    let o = s.engine().outline(500).unwrap();
    assert_eq!(o["sheets"][0]["name"], "Summary");
    assert!(s.verify().unwrap().passed);

    let r = err(create(&path, "", &[], &CreateOptions::default()));
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert_eq!(r.options[0].call.as_ref().unwrap()["tool"], "open");

    // edits, recalculation and save back to the same path
    let receipt = lumeo_office::commit(
        &mut s,
        &[
            json!({"op": "set_range", "target": "Summary!A1:B1", "values": [[2, 3]]}),
            json!({"op": "set_formula", "target": "Summary!C1", "formula": "=A1*B1"}),
        ],
        None,
    )
    .unwrap();
    assert!(receipt
        .items
        .iter()
        .any(|i| i.location == "Summary!C1" && i.after == Some(json!(6))));
    s.save(None).unwrap();
    let again = open(&path, Limits::default()).unwrap();
    let cell = again.engine().read("Summary!C1", 0, 10).unwrap();
    assert!(cell.to_string().contains('6'), "{cell}");

    // overwrite: a fresh blank replaces it
    let s2 = create(
        &path,
        "xlsx",
        &["Only"],
        &CreateOptions {
            overwrite: true,
            created: Some("2026-11-20T09:30:00Z".into()),
        },
    )
    .unwrap();
    assert_eq!(
        s2.engine().outline(300).unwrap()["sheets"][0]["name"],
        "Only"
    );
}

#[test]
fn create_refuses_other_formats_and_mismatched_paths() {
    let dir = tempfile::tempdir().unwrap();
    // presentations and macro-enabled files cannot be made from nothing
    for name in ["a.pptx", "a.docm", "a.xlsm"] {
        let r = err(create(
            &dir.path().join(name),
            "",
            &[],
            &CreateOptions::default(),
        ));
        assert_eq!(r.kind, RefusalKind::UnsupportedStructure, "{name}");
        assert!(!dir.path().join(name).exists());
        // the refusal names what this build can create, and nothing else
        assert_eq!(
            r.why.contains("xlsx workbooks"),
            cfg!(feature = "xlsx"),
            "{}",
            r.why
        );
        assert_eq!(
            r.why.contains("docx documents"),
            cfg!(feature = "docx"),
            "{}",
            r.why
        );
    }
    let r = err(create(
        &dir.path().join("a.docx"),
        "xlsx",
        &[],
        &CreateOptions::default(),
    ));
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    if cfg!(feature = "xlsx") {
        let r = err(create_in_memory("xlsx", &["Bad[1]"], None));
        assert_eq!(r.kind, RefusalKind::InvalidOp);
        assert!(create_in_memory("xlsx", &[], None).is_ok());
    } else {
        // a build without the Excel engine makes no workbooks
        let r = err(create_in_memory("xlsx", &[], None));
        assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
    }
}

#[cfg(feature = "docx")]
#[test]
fn create_writes_a_word_document_that_can_be_authored_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memo.docx");
    let mut s = create(
        &path,
        "",
        &[],
        &CreateOptions {
            overwrite: false,
            created: Some("2026-11-20T09:30:00Z".into()),
        },
    )
    .unwrap();
    assert!(path.exists());
    assert_eq!(s.engine().format(), "docx");
    assert!(s.verify().unwrap().passed);
    lumeo_office::commit(
        &mut s,
        &[
            json!({"op": "insert_blocks", "at": "end", "blocks": [{"type": "title", "text": "Memo"}, "First paragraph."]}),
        ],
        None,
    )
    .unwrap();
    s.save(None).unwrap();
    let again = open(&path, Limits::default()).unwrap();
    let body = again.engine().read("body", 0, 10).unwrap();
    assert_eq!(body["paragraphs"][0]["text"], "Memo", "{body}");
    assert_eq!(body["paragraphs"][1]["text"], "First paragraph.", "{body}");
    let core = again.engine().read("part:docProps/core.xml", 0, 0).unwrap();
    assert!(core.to_string().contains("2026-11-20T09:30:00Z"), "{core}");
    // sheets are for workbooks; a bad date is refused before anything is written
    let r = err(create_in_memory("docx", &["Data"], None));
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    let r = err(create(
        &dir.path().join("dated.docx"),
        "",
        &[],
        &CreateOptions {
            overwrite: false,
            created: Some("yesterday".into()),
        },
    ));
    assert_eq!(r.kind, RefusalKind::InvalidOp);
    assert!(!dir.path().join("dated.docx").exists());
}
