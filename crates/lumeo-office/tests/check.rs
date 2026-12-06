//! `check` accepts exactly what opening the file and building its outline
//! (the start of every read and edit) accepts, and refuses the rest with the
//! same refusal.

// every case starts from a new, blank file
#![cfg(any(feature = "xlsx", feature = "docx"))]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use lumeo_office::{check, create, open, CreateOptions, Limits};
use serde_json::{json, Value};

/// A copy of `src` with part `name` rewritten by `edit`.
fn rewrite(src: &Path, dst: &Path, name: &str, edit: impl Fn(&str) -> String) {
    let mut zin = zip::ZipArchive::new(std::fs::File::open(src).unwrap()).unwrap();
    let mut zout = zip::ZipWriter::new(std::fs::File::create(dst).unwrap());
    for i in 0..zin.len() {
        let mut f = zin.by_index(i).unwrap();
        let mut bytes = vec![];
        f.read_to_end(&mut bytes).unwrap();
        let part = f.name().unwrap().to_string();
        if part == name {
            bytes = edit(std::str::from_utf8(&bytes).unwrap()).into_bytes();
        }
        zout.start_file(part, zip::write::SimpleFileOptions::default())
            .unwrap();
        zout.write_all(&bytes).unwrap();
    }
    zout.finish().unwrap();
}

fn blank(dir: &Path, name: &str, fmt: &str) -> PathBuf {
    let p = dir.join(name);
    create(&p, fmt, &[], &CreateOptions::default()).unwrap();
    p
}

/// What `check` says, and the refusal `open` + `outline` give (null if both
/// succeed).
fn both(p: &Path) -> (Value, Value) {
    let c = match check(p, Limits::default()) {
        Ok(v) => v,
        Err(r) => json!({"refusal": r}),
    };
    let o = match open(p, Limits::default()).and_then(|s| s.engine().outline(2000)) {
        Ok(_) => Value::Null,
        Err(r) => json!({"refusal": r}),
    };
    (c, o)
}

fn assert_same_refusal(p: &Path, kind: &str) {
    let (c, o) = both(p);
    assert_eq!(o["refusal"]["kind"], kind, "{}: open gave {o}", p.display());
    assert_eq!(c, o, "{}: check and outline differ", p.display());
}

/// The untouched file opens, and check says so.
fn assert_opens(p: &Path, fmt: &str) {
    let (c, o) = both(p);
    assert_eq!(o, Value::Null);
    assert_eq!(c["ok"], true, "{c}");
    assert_eq!(c["format"], fmt);
}

/// A well-formed package with no document or workbook in it.
fn assert_minimal_is_refused(dir: &Path, ext: &str) {
    let minimal =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/hostile/valid_minimal.zip");
    let p = dir.join(format!("valid_minimal.{ext}"));
    std::fs::copy(&minimal, &p).unwrap();
    assert_same_refusal(&p, "missing_part");
}

#[cfg(feature = "docx")]
#[test]
fn check_refuses_what_open_and_outline_refuse() {
    let dir = tempfile::tempdir().unwrap();
    let docx = blank(dir.path(), "base.docx", "docx");
    assert_opens(&docx, "docx");

    // a DOCTYPE with an entity declaration in the main document part
    let dtd = dir.path().join("dtd.docx");
    rewrite(&docx, &dtd, "word/document.xml", |x| {
        let at = x.find("<w:document").unwrap();
        format!(
            "{}<!DOCTYPE w:document [<!ENTITY a \"aaaa\">]>{}",
            &x[..at],
            &x[at..]
        )
    });
    assert_same_refusal(&dtd, "invalid_xml");

    // the same in a part the Word engine parses on first use, not on open
    let styles = dir.path().join("styles.docx");
    rewrite(&docx, &styles, "word/styles.xml", |x| {
        let at = x.find("<w:styles").unwrap();
        format!(
            "{}<!DOCTYPE w:styles [<!ENTITY a \"aaaa\">]>{}",
            &x[..at],
            &x[at..]
        )
    });
    assert_same_refusal(&styles, "invalid_xml");

    // nesting far deeper than the parser's cap
    let deep = dir.path().join("deep.docx");
    rewrite(&docx, &deep, "word/document.xml", |x| {
        let at = x.find("<w:body>").unwrap() + "<w:body>".len();
        let n = 20_000;
        format!(
            "{}{}<w:p/>{}{}",
            &x[..at],
            "<w:sdt><w:sdtContent>".repeat(n),
            "</w:sdtContent></w:sdt>".repeat(n),
            &x[at..]
        )
    });
    assert_same_refusal(&deep, "invalid_xml");
    assert_minimal_is_refused(dir.path(), "docx");
}

#[cfg(feature = "xlsx")]
#[test]
fn check_opens_what_the_xlsx_reader_opens() {
    let dir = tempfile::tempdir().unwrap();
    let xlsx = blank(dir.path(), "base.xlsx", "xlsx");
    assert_opens(&xlsx, "xlsx");

    // the same DOCTYPE as in a .docx, in a worksheet: the xlsx reader opens it
    // (it expands no entities), and check says the same
    let sheet = dir.path().join("dtd.xlsx");
    rewrite(&xlsx, &sheet, "xl/worksheets/sheet1.xml", |x| {
        let at = x.find("<worksheet").unwrap();
        format!(
            "{}<!DOCTYPE worksheet [<!ENTITY a \"aaaa\">]>{}",
            &x[..at],
            &x[at..]
        )
    });
    let (c, o) = both(&sheet);
    assert_eq!((c["ok"].clone(), o), (json!(true), Value::Null));
    assert_minimal_is_refused(dir.path(), "xlsx");
}
