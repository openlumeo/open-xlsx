//! `apply` never picks the destination itself.
//!
//! In the agent benchmark a run failed because `apply` without `--out`
//! silently overwrote the user's input file (bench/agent-ab AUDIT, failure A2,
//! fix F8). `apply` now needs `--out PATH` or an explicit `--in-place`;
//! without either it is a refusal that gives the corrected command, and
//! nothing is written.

#![cfg(feature = "xlsx")]

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
    json: Value,
}

fn run_in(dir: &Path, args: &[&str]) -> Out {
    let out = Command::new(env!("CARGO_BIN_EXE_lumeo-xlsx"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    Out {
        code: out.status.code().unwrap(),
        json: serde_json::from_str(stdout.trim()).unwrap_or(Value::Null),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        stdout,
    }
}

/// A scratch folder with `book.xlsx` (a corpus workbook) and `ops.json` (the
/// benchmark's three-op row insert).
fn scratch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(
        repo().join("tests/corpus/paper-evals/revenue-plan-row-insertion--revenue-plan.xlsx"),
        dir.path().join("book.xlsx"),
    )
    .unwrap();
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(
            repo().join("bench/office-h2h/tasks/revenue-plan-row-insertion/lumeo.json"),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(dir.path().join("ops.json"), spec["ops"].to_string()).unwrap();
    dir
}

#[test]
fn apply_without_a_destination_is_refused_and_writes_nothing() {
    let dir = scratch();
    let d = dir.path();
    let before = std::fs::read(d.join("book.xlsx")).unwrap();
    for args in [
        &["apply", "book.xlsx", "ops.json"][..],
        &["apply", "book.xlsx", "--ops", "ops.json", "--force"][..],
        &["apply", "book.xlsx", "ops.json", "--full", "--pretty"][..],
    ] {
        let o = run_in(d, args);
        assert_eq!(o.code, 2, "{args:?}: {}", o.stdout);
        let r = &o.json["refusal"];
        assert_eq!(r["kind"], "invalid_op");
        assert_eq!(r["where"], "apply");
        let why = r["why"].as_str().unwrap();
        assert!(
            why.contains("nothing was written") && why.contains("--out PATH"),
            "{why}"
        );
        assert!(why.contains("--in-place"), "{why}");
        // the corrected command, ready to run
        assert_eq!(
            r["options"][0]["call"]["command"],
            format!(
                "{} apply book.xlsx ops.json --out OUTPUT.xlsx",
                lumeo_core::program()
            )
        );
        assert_eq!(
            r["options"][1]["call"]["command"],
            format!(
                "{} apply book.xlsx ops.json --in-place",
                lumeo_core::program()
            )
        );
        assert_eq!(std::fs::read(d.join("book.xlsx")).unwrap(), before);
        assert_eq!(
            std::fs::read_dir(d).unwrap().count(),
            2,
            "nothing was written"
        );
    }
    // refused before the ops are even read: the destination comes first
    // (inline ops are not echoed back)
    let o = run_in(d, &["apply", "book.xlsx", "[not json"]);
    assert_eq!(o.code, 2);
    assert_eq!(o.json["refusal"]["where"], "apply");
    assert_eq!(
        o.json["refusal"]["options"][0]["call"]["command"],
        format!(
            "{} apply book.xlsx OPS --out OUTPUT.xlsx",
            lumeo_core::program()
        )
    );
    // the suggested output keeps the input's extension (macros need .xlsm),
    // and a path with a space is quoted
    std::fs::copy(d.join("book.xlsx"), d.join("macro book.xlsm")).unwrap();
    let o = run_in(d, &["apply", "macro book.xlsm", "ops.json"]);
    assert_eq!(
        o.json["refusal"]["options"][0]["call"]["command"],
        format!(
            "{} apply 'macro book.xlsm' ops.json --out OUTPUT.xlsm",
            lumeo_core::program()
        )
    );
}

#[test]
fn out_leaves_the_input_untouched_and_in_place_overwrites_it() {
    let dir = scratch();
    let d = dir.path();
    let before = std::fs::read(d.join("book.xlsx")).unwrap();
    // --out: the input stays byte-identical
    let o = run_in(
        d,
        &["apply", "book.xlsx", "ops.json", "--out", "out/book.xlsx"],
    );
    assert_eq!(o.code, 0, "{}", o.stdout);
    assert_eq!(std::fs::read(d.join("book.xlsx")).unwrap(), before);
    assert_ne!(std::fs::read(d.join("out/book.xlsx")).unwrap(), before);
    // --out and --in-place together: a usage error, nothing written
    let o = run_in(
        d,
        &[
            "apply",
            "book.xlsx",
            "ops.json",
            "--out",
            "x.xlsx",
            "--in-place",
        ],
    );
    assert_eq!(o.code, 2);
    assert!(
        o.stdout.is_empty() && o.stderr.contains("cannot be used with"),
        "{}",
        o.stderr
    );
    assert!(!d.join("x.xlsx").exists());
    assert_eq!(std::fs::read(d.join("book.xlsx")).unwrap(), before);
    // --in-place: the explicit way to overwrite
    let o = run_in(d, &["apply", "book.xlsx", "ops.json", "--in-place"]);
    assert_eq!(o.code, 0, "{}", o.stdout);
    assert_eq!(o.json["saved"], "book.xlsx");
    assert_eq!(
        std::fs::read(d.join("book.xlsx")).unwrap(),
        std::fs::read(d.join("out/book.xlsx")).unwrap()
    );
}
