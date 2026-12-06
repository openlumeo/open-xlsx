use lumeo_core::agent::{FormatEngine, Session};
use lumeo_core::refusal::RefusalKind;
use lumeo_core::{save, Cause, Check, ItemChange, Package, Receipt, Refusal, Result};
use serde_json::{json, Value};
use std::io::{Cursor, Read};
use std::path::PathBuf;

fn corpus(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(sub)
}

fn office_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(corpus("paper-evals"))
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

/// Raw compressed bytes of every entry, by name.
fn raw_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index_raw(i).unwrap();
            let name = f.name().unwrap().to_string();
            let mut buf = vec![];
            f.read_to_end(&mut buf).unwrap();
            (name, buf)
        })
        .collect()
}

#[test]
fn opens_every_corpus_file_and_noop_save_is_identical() {
    for p in office_files() {
        let original = std::fs::read(&p).unwrap();
        let pkg = Package::open_bytes(original.clone())
            .unwrap_or_else(|r| panic!("{}: {r}", p.display()));
        assert!(!pkg.is_dirty());
        assert_eq!(pkg.to_bytes().unwrap(), original, "{}", p.display());
        // Every part reads and every relationship resolves in the originals.
        for n in pkg.part_names() {
            pkg.part(&n)
                .unwrap_or_else(|r| panic!("{} {n}: {r}", p.display()));
        }
        assert!(
            lumeo_core::rels::dangling_targets(&pkg).unwrap().is_empty(),
            "{}",
            p.display()
        );
    }
}

#[test]
fn editing_one_part_leaves_all_other_parts_byte_identical() {
    for p in office_files() {
        let original = std::fs::read(&p).unwrap();
        let mut pkg = Package::open_bytes(original.clone()).unwrap();
        let target = pkg
            .part_names()
            .into_iter()
            .find(|n| n == "[Content_Types].xml")
            .unwrap();
        let mut ct = pkg.part_str(&target).unwrap();
        ct.push_str("<!-- touched -->");
        pkg.set_part(&target, ct.into_bytes()).unwrap();
        let out = pkg.to_bytes().unwrap();
        let before: std::collections::HashMap<_, _> = raw_entries(&original).into_iter().collect();
        for (name, raw) in raw_entries(&out) {
            if name == target {
                continue;
            }
            assert_eq!(
                before.get(&name),
                Some(&raw),
                "{}: {name} changed",
                p.display()
            );
        }
        // Deterministic: same edit, same bytes.
        assert_eq!(out, pkg.to_bytes().unwrap());
    }
}

#[test]
fn hostile_files_are_refused_with_the_right_kind() {
    let cases = [
        (
            "suspicious_compression_ratio.zip",
            RefusalKind::SuspiciousCompressionRatio,
        ),
        ("unsafe_part_name.zip", RefusalKind::UnsafePartName),
        ("unsafe_part_name_absolute.zip", RefusalKind::UnsafePartName),
        ("duplicate_part_name.zip", RefusalKind::DuplicatePartName),
        // Regression (bench/office-h2h): the same name twice used to be accepted,
        // because the zip reader keeps one copy per name.
        (
            "duplicate_part_name_exact.zip",
            RefusalKind::DuplicatePartName,
        ),
        (
            "trailing_or_leading_bytes.zip",
            RefusalKind::TrailingOrLeadingBytes,
        ),
        ("not_a_zip.zip", RefusalKind::NotAZip),
    ];
    for (file, kind) in cases {
        let err = Package::open_path(corpus("hostile").join(file)).expect_err(file);
        assert_eq!(err.kind, kind, "{file}: {err}");
        assert!(!err.why.is_empty());
    }
    Package::open_path(corpus("hostile").join("valid_minimal.zip")).unwrap();
}

#[test]
fn refusal_json_shape() {
    let r = Refusal::new(RefusalKind::TargetNotFound, "no sheet named Q5")
        .at("Q5!A1")
        .with_option(lumeo_core::FixOption::ops(
            "Use Q4 instead",
            vec![json!({"op":"set","target":"Q4!A1"})],
        ));
    let v = r.to_json();
    assert_eq!(v["kind"], "target_not_found");
    assert_eq!(v["where"], "Q5!A1");
    assert_eq!(v["retryable"], false);
    assert_eq!(v["options"][0]["ops"][0]["op"], "set");
}

#[test]
fn atomic_save_refuses_changed_file_and_office_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.xlsx");
    std::fs::write(&path, b"v1").unwrap();
    let fp = lumeo_core::Fingerprint::of(b"v1");
    let guard = save::SaveGuard {
        expect_on_disk: Some(fp.clone()),
        respect_office_locks: true,
    };
    save::save_atomic(&path, b"v2", &guard).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"v2");
    // Someone else changed it: v2 on disk, but we expect v1.
    let err = save::save_atomic(&path, b"v3", &guard).unwrap_err();
    assert_eq!(err.kind, RefusalKind::FileChangedOnDisk);
    assert!(!err.options.is_empty());
    // Office lock file next to it.
    std::fs::write(dir.path().join("~$book.xlsx"), b"owner").unwrap();
    let g2 = save::SaveGuard {
        expect_on_disk: None,
        respect_office_locks: true,
    };
    let err = save::save_atomic(&path, b"v4", &g2).unwrap_err();
    assert_eq!(err.kind, RefusalKind::FileLockedByOffice);
    assert!(err.retryable);
}

/// Minimal engine: op {"op":"append_comment","part":..,"text":..} appends an XML comment.
#[derive(Clone)]
struct ToyEngine {
    pkg: Package,
}

impl FormatEngine for ToyEngine {
    fn format(&self) -> &'static str {
        "toy"
    }
    fn package(&self) -> &Package {
        &self.pkg
    }
    fn outline(&self, _b: usize) -> Result<Value> {
        Ok(json!({"parts": self.pkg.part_names()}))
    }
    fn read(&self, t: &str, _o: usize, _l: usize) -> Result<Value> {
        Ok(json!(self.pkg.part_str(t)?))
    }
    fn find(&self, _q: &str, _o: &Value) -> Result<Value> {
        Ok(json!([]))
    }
    fn explain(&self, _t: &str) -> Result<Value> {
        Ok(json!({}))
    }
    fn apply(&mut self, ops: &[Value], receipt: &mut Receipt) -> Result<()> {
        for (i, op) in ops.iter().enumerate() {
            match op["op"].as_str() {
                Some("append_comment") => {
                    let part = op["part"].as_str().unwrap();
                    let mut s = self.pkg.part_str(part)?;
                    s.push_str(&format!("<!--{}-->", op["text"].as_str().unwrap()));
                    self.pkg.set_part(part, s.into_bytes())?;
                    receipt.items.push(ItemChange {
                        location: part.into(),
                        what: "text".into(),
                        before: None,
                        after: Some(op["text"].clone()),
                        cause: Cause::Requested,
                        op: Some(i),
                    });
                }
                _ => {
                    return Err(
                        Refusal::new(RefusalKind::InvalidOp, "unknown op").at(format!("ops[{i}]"))
                    )
                }
            }
        }
        Ok(())
    }
    fn verify(&self) -> Result<Vec<Check>> {
        Ok(vec![])
    }
    fn op_schema(&self) -> Value {
        json!({})
    }
    fn box_clone(&self) -> Box<dyn FormatEngine> {
        Box::new(self.clone())
    }
}

#[test]
fn session_plan_commit_is_atomic_idempotent_and_undoable() {
    let p = office_files()
        .into_iter()
        .find(|p| p.extension().unwrap() == "xlsx")
        .unwrap();
    let pkg = Package::open_path(&p).unwrap();
    let mut s = Session::new(Box::new(ToyEngine { pkg }), None);
    let r0 = s.revision();

    // Plan does not change anything.
    let ops =
        vec![json!({"id":"a1","op":"append_comment","part":"[Content_Types].xml","text":"x"})];
    let plan = s.plan(&ops).unwrap();
    assert!(plan.dry_run);
    assert_eq!(plan.parts.len(), 1);
    assert_eq!(s.revision(), r0);

    // A batch with a bad op applies nothing.
    let bad = vec![ops[0].clone(), json!({"op":"explode"})];
    let err = s.commit(&bad, Some(&r0)).unwrap_err();
    assert_eq!(err.kind, RefusalKind::InvalidOp);
    assert!(!s.engine().package().is_dirty());

    // Commit with the right revision works; stale revision is refused.
    let rec = s.commit(&ops, Some(&r0)).unwrap();
    assert_eq!(rec.op_ids, vec!["a1"]);
    assert_eq!(
        s.commit(&ops, Some(&r0)).unwrap_err().kind,
        RefusalKind::StaleTarget
    );

    // Retrying the same op id is skipped, not applied twice.
    let again = s.commit(&ops, None).unwrap();
    assert_eq!(again.skipped_duplicate_ops, vec!["a1"]);
    assert!(again.parts.is_empty());
    let ct = s
        .engine()
        .package()
        .part_str("[Content_Types].xml")
        .unwrap();
    assert_eq!(ct.matches("<!--x-->").count(), 1);

    // Verify passes; undo restores the original state.
    assert!(s.verify().unwrap().passed);
    s.undo(2).unwrap();
    assert_eq!(s.revision(), r0);
    assert!(!s.engine().package().is_dirty());
}
