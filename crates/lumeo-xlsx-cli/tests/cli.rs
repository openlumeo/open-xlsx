//! Commands, arguments and exit codes. Most assertions here look at the
//! engine's complete report (`--full`); the compact default output has its own
//! tests in compact.rs.

use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn corpus(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus")
        .join(name)
}

const XLSX: &str = "paper-evals/revenue-plan-row-insertion--revenue-plan.xlsx";
const DOCX: &str = "paper-evals/rich-block-insertion--eval_fixture_03_structured_surfaces.docx";
const PPTX: &str = "paper-evals/freeze-autofit-with-explicit-sizing--eval_fixture_02_text.pptx";

/// Run the binary; returns (exit code, parsed stdout JSON or Null).
fn run(args: &[&str], stdin: Option<&str>) -> (i32, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumeo-xlsx"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(s) = stdin {
        child.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (out.status.code().unwrap(), v)
}

fn p(name: &str) -> String {
    corpus(name).display().to_string()
}

/// Run the binary; returns (exit code, stdout, stderr).
fn text(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_lumeo-xlsx"))
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// The formats built in (cargo features of this crate).
fn built() -> Vec<&'static str> {
    [
        (cfg!(feature = "xlsx"), "xlsx"),
        (cfg!(feature = "docx"), "docx"),
        (cfg!(feature = "pptx"), "pptx"),
    ]
    .into_iter()
    .filter_map(|(on, f)| on.then_some(f))
    .collect()
}

/// Help, usage hints and `schema` speak of the formats built in and of no
/// other, under the program's own name.
#[test]
fn help_hints_and_schema_name_only_the_formats_built_in() {
    let program = lumeo_core::program();
    let (code, help, _) = text(&["--help"]);
    assert_eq!(code, 0);
    assert!(
        help.starts_with(&format!("{program}: read and edit .")),
        "{help}"
    );
    let (_, version, _) = text(&["--version"]);
    assert!(version.starts_with(&format!("{program} ")), "{version}");
    let (code, _, read_hint) = text(&["read", &p(XLSX)]);
    assert_eq!(code, 1);
    let (_, _, ops_hint) = text(&["apply", &p(XLSX)]);
    let (_, _, find_hint) = text(&["find", &p(XLSX)]);
    let (_, new_help, _) = text(&["new", "--help"]);
    let (_, find_help, _) = text(&["find", "--help"]);
    for (what, out) in [
        ("--help", &help),
        ("read", &read_hint),
        ("apply", &ops_hint),
        ("find", &find_hint),
    ] {
        assert!(
            out.contains(&format!("{program} ")) || out.starts_with(program),
            "{what}: {out}"
        );
        for f in ["xlsx", "docx", "pptx"] {
            if !built().contains(&f) {
                assert!(!out.contains(&format!(".{f}")), "{what} names .{f}: {out}");
                assert!(!out.contains(&format!("schema {f}")), "{what}: {out}");
            }
        }
    }
    // flags of a format that is not built in are hidden
    assert_eq!(
        find_help.contains("--story"),
        built().contains(&"docx"),
        "{find_help}"
    );
    assert_eq!(
        find_help.contains("--slide"),
        built().contains(&"pptx"),
        "{find_help}"
    );
    assert_eq!(
        new_help.contains("--sheet"),
        built().contains(&"xlsx"),
        "{new_help}"
    );
    // `schema` with no argument shows the first format built in; a format
    // that is not built in has no schema
    let (code, v) = run(&["schema"], None);
    assert_eq!(code, 0);
    assert_eq!(v["format"], built()[0]);
    for f in ["xlsx", "docx", "pptx"] {
        let (code, v) = run(&["schema", f], None);
        if built().contains(&f) {
            assert_eq!((code, v["format"].as_str()), (0, Some(f)));
        } else {
            assert_eq!(code, 2, "{v}");
            assert_eq!(v["refusal"]["kind"], "unsupported_structure");
            assert!(!v["refusal"]["why"]
                .as_str()
                .unwrap()
                .split("supported extensions: ")
                .nth(1)
                .unwrap()
                .contains(f));
        }
    }
}

#[test]
fn check_exit_codes() {
    for f in [XLSX, DOCX, PPTX] {
        let (code, v) = run(&["check", &p(f)], None);
        assert_eq!(code, 0, "{f}: {v}");
        assert_eq!(v["ok"], true);
    }
    let (code, v) = run(&["check", &p("hostile/duplicate_part_name.zip")], None);
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "duplicate_part_name");
    let (code, v) = run(&["check", "/definitely/not/here.xlsx"], None);
    assert_eq!(code, 1);
    assert_eq!(v["refusal"]["kind"], "io_error");
}

#[test]
fn outline_read_find_explain() {
    let (code, v) = run(&["outline", &p(DOCX), "--budget", "500", "--full"], None);
    assert_eq!(code, 0);
    assert_eq!(v["format"], "docx");
    assert!(v["revision"].as_str().unwrap().ends_with("-r0"));
    assert!(serde_json::to_string(&v["outline"]).unwrap().len() / 4 <= 500);
    if cfg!(feature = "docx") {
        // docx has an engine: the compact outline is the same map, in reading order
        let (code, c) = run(&["outline", &p(DOCX), "--budget", "500"], None);
        assert_eq!(code, 0);
        assert_eq!(c["format"], "docx");
        assert_eq!(c["stories"], v["outline"]["stories"]);
        assert_eq!(c["headings"], v["outline"]["headings"]);
    }
    if cfg!(feature = "pptx") {
        // pptx has an engine: the compact outline is its slide map
        let (_, full) = run(&["outline", &p(PPTX), "--budget", "500", "--full"], None);
        let (code, c) = run(&["outline", &p(PPTX), "--budget", "500"], None);
        assert_eq!(code, 0);
        assert_eq!(c["format"], "pptx");
        assert_eq!(c["slides"], full["outline"]["slides"]);
        assert!(serde_json::to_string(&full["outline"]).unwrap().len() / 4 <= 500);
    }

    let (code, v) = run(
        &[
            "read",
            &p(DOCX),
            "word/document.xml",
            "--offset",
            "10",
            "--limit",
            "20",
        ],
        None,
    );
    assert_eq!(code, 0);
    assert_eq!(v["offset"], 10);
    assert_eq!(v["returned_chars"], 20);

    let (code, v) = run(&["find", &p(PPTX), "MERIDIAN"], None);
    assert_eq!(code, 0);
    // the deck's engine counts matches; without it the package parts are searched
    assert!(
        v["count"].as_u64().or(v["total"].as_u64()).unwrap() >= 1,
        "{v}"
    );
    if cfg!(feature = "xlsx") {
        // xlsx goes through the real engine: formula search returns cells with values.
        let (code, v) = run(
            &["find", &p(XLSX), "SUM(", "--in", "formulas", "--full"],
            None,
        );
        assert_eq!(code, 0);
        assert_eq!(v["count"], 2);
        assert_eq!(v["matches"][0]["addr"], "'Revenue Plan'!B7");
        let (code, v) = run(&["find", &p(XLSX), "SUM(", "--in", "formulas"], None);
        assert_eq!(code, 0);
        assert_eq!(v["count"], 2);
        assert_eq!(v["matches"]["'Revenue Plan'!B7"]["v"], 1750);
    }

    // Part-level explain is the generic engine's job (docx).
    let (code, v) = run(&["explain", &p(DOCX), "word/document.xml"], None);
    assert_eq!(code, 0);
    assert_eq!(v["relationships_in"][0]["type"], "officeDocument");

    if cfg!(feature = "xlsx") {
        let (code, v) = run(&["read", &p(XLSX), "Sheet1!A1"], None);
        assert_eq!(code, 2);
        assert_eq!(v["refusal"]["kind"], "target_not_found");
    }
}

#[test]
fn plan_and_apply_refuse_edits_without_an_engine() {
    let dir = tempfile::tempdir().unwrap();
    let ops = dir.path().join("ops.json");
    std::fs::write(
        &ops,
        r#"{"ops":[{"op":"set_value","target":"Sheet1!B5","value":5}]}"#,
    )
    .unwrap();
    let (code, v) = run(&["plan", &p(XLSX), "--ops", ops.to_str().unwrap()], None);
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    assert_eq!(v["refusal"]["where"], "ops[0]");

    let out = dir.path().join("out.xlsx");
    let (code, v) = run(
        &[
            "apply",
            &p(XLSX),
            "--ops",
            "-",
            "--out",
            out.to_str().unwrap(),
        ],
        Some(r#"[{"op":"set_value","target":"Sheet1!B5","value":5}]"#),
    );
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    assert!(!out.exists(), "nothing saved on refusal");

    // Stale revision is refused before anything runs.
    let (code, v) = run(
        &[
            "apply",
            &p(XLSX),
            "--ops",
            "-",
            "--expect",
            "abc-r9",
            "--out",
            out.to_str().unwrap(),
        ],
        Some("[]"),
    );
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "stale_target");

    // Bad JSON is a refusal, missing ops file is an I/O error.
    let (code, v) = run(&["plan", &p(XLSX), "--ops", "-"], Some("not json"));
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    let (code, _) = run(&["plan", &p(XLSX), "--ops", "/no/such/ops.json"], None);
    assert_eq!(code, 1);
}

#[test]
fn empty_apply_saves_an_identical_copy_and_diff_agrees() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("copy.docx");
    let (_, o) = run(&["outline", &p(DOCX), "--full"], None);
    let rev = o["revision"].as_str().unwrap().to_string();
    let (code, v) = run(
        &[
            "apply",
            &p(DOCX),
            "--ops",
            "-",
            "--expect",
            &rev,
            "--out",
            out.to_str().unwrap(),
        ],
        Some("[]"),
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["verify"], "passed");
    assert_eq!(v["saved"], out.display().to_string());
    assert_eq!(
        std::fs::read(&out).unwrap(),
        std::fs::read(corpus(DOCX)).unwrap()
    );
    let (code, v) = run(&["diff", &p(DOCX), out.to_str().unwrap()], None);
    assert_eq!(code, 0);
    assert_eq!(v["identical"], true);

    let (code, v) = run(&["diff", &p(XLSX), &p(DOCX)], None);
    assert_eq!(code, 0);
    assert_eq!(v["identical"], false);
    assert!(v["changes"].as_array().unwrap().len() > 3);
}

#[test]
fn verify_and_schema() {
    let (code, v) = run(&["verify", &p(PPTX), "--pretty", "--full"], None);
    assert_eq!(code, 0);
    assert_eq!(v["passed"], true);
    assert!(v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "package.relationships"));
    let (code, v) = run(&["verify", &p(PPTX), "--pretty"], None);
    assert_eq!(code, 0);
    assert_eq!(v, serde_json::json!({"passed": true}));
    let (code, v) = run(&["schema", "xlsx"], None);
    if cfg!(feature = "xlsx") {
        assert_eq!(code, 0);
        assert_eq!(v["format"], "xlsx");
    } else {
        // a build without the Excel engine has no xlsx ops to list
        assert_eq!(code, 2);
        assert_eq!(v["refusal"]["kind"], "unsupported_structure");
    }
    let (code, v) = run(&["schema", &p(DOCX)], None);
    assert_eq!(code, 0);
    assert_eq!(v["format"], "docx");
    let (code, v) = run(&["schema", "odt"], None);
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "unsupported_structure");
}

#[cfg(feature = "xlsx")]
#[test]
fn new_creates_workbooks_and_refuses_to_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("book.xlsx");
    let o = out.display().to_string();
    let (code, v) = run(&["new", &o, "--sheet", "Summary", "--sheet", "Data"], None);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["verify"], "passed");
    assert_eq!(v["saved"], o);
    assert_eq!(v["sheets"], serde_json::json!(["Summary", "Data"]));
    // second time: refused, file untouched
    let before = std::fs::read(&out).unwrap();
    let (code, v) = run(&["new", &o], None);
    assert_eq!(code, 2, "{v}");
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    let (code, _) = run(&["new", &o, "--ops", "-"], Some("[]"));
    assert_eq!(code, 2);
    assert_eq!(std::fs::read(&out).unwrap(), before);

    // with ops, overwriting; formula values are filled
    let ops = r#"[{"op":"set_range","target":"Summary!A1:B2","values":[["Units",4],["Price",2.5]]},
                  {"op":"set_formula","target":"Summary!B3","formula":"=B1*B2"},
                  {"op":"set_number_format","target":"Summary!B2:B3","format":"currency"},
                  {"op":"add_chart","sheet":"Summary","anchor":"D2","type":"column","series":[{"values":"Summary!B1:B2"}]}]"#;
    let (code, v) = run(
        &[
            "new",
            &o,
            "--sheet",
            "Summary",
            "--ops",
            "-",
            "--overwrite",
            "--full",
        ],
        Some(ops),
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["outline"]["sheets"][0]["name"], "Summary");
    assert!(v["receipt"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["location"] == "Summary!B3" && i["after"] == 10));
    let (code, v) = run(&["read", &o, "Summary!B3"], None);
    assert_eq!(code, 0);
    assert!(v.to_string().contains("10"), "{v}");

    // a refused op leaves no file behind
    let other = dir.path().join("other.xlsx");
    let (code, v) = run(
        &["new", &other.display().to_string(), "--ops", "-"],
        Some(
            r#"[{"op":"add_chart","sheet":"Sheet1","anchor":"A1","type":"donut","series":[{"values":"A1:A2"}]}]"#,
        ),
    );
    assert_eq!(code, 2, "{v}");
    assert!(!other.exists());
    let (code, v) = run(
        &["new", &dir.path().join("x.pptx").display().to_string()],
        None,
    );
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "unsupported_structure");
}

/// Forms that agents guessed in the benchmark are accepted (bench/agent-ab AUDIT T1/T5).
#[cfg(feature = "xlsx")]
#[test]
fn guessed_argument_forms_are_accepted() {
    let x = p(XLSX);
    // `open` = outline; --target / --query = the positional arguments
    let (code, v) = run(&["open", &x], None);
    assert_eq!(code, 0);
    assert_eq!(v["sheets"][0]["name"], "Revenue Plan");
    let (_, v) = run(&["open", &x, "--full"], None);
    let rev = v["revision"].as_str().unwrap().to_string();
    assert_eq!(v["outline"]["sheets"][0]["name"], "Revenue Plan");
    let (_, positional) = run(&["read", &x, "'Revenue Plan'!A5:B5"], None);
    let (code, v) = run(&["read", &x, "--target", "'Revenue Plan'!A5:B5"], None);
    assert_eq!(code, 0);
    assert_eq!(v, positional);
    let (code, v) = run(&["explain", &x, "--target", "'Revenue Plan'!D7"], None);
    assert_eq!(code, 0, "{v}");
    let (code, v) = run(&["find", &x, "--query", "Starter"], None);
    assert_eq!(code, 0);
    assert_eq!(v["count"], 1);
    // the same value twice is fine, two different ones are a usage error
    let (code, _) = run(&["find", &x, "Starter", "--query", "Starter"], None);
    assert_eq!(code, 0);
    let (code, _) = run(&["find", &x, "Starter", "--query", "Growth"], None);
    assert_eq!(code, 1);
    let (code, _) = run(&["read", &x], None);
    assert_eq!(code, 1);
    // `op_schema` = schema; xlsx is the default
    let (code, v) = run(&["op_schema"], None);
    assert_eq!(code, 0);
    assert_eq!(v["format"], "xlsx");

    // ops as a positional file, as inline JSON, and through --ops
    let dir = tempfile::tempdir().unwrap();
    let ops = r#"[{"op":"set","target":"'Revenue Plan'!B5","value":1100}]"#;
    let file = dir.path().join("ops.json");
    std::fs::write(&file, ops).unwrap();
    let (code, by_file) = run(&["plan", &x, file.to_str().unwrap(), "--full"], None);
    assert_eq!(code, 0, "{by_file}");
    let (code, inline) = run(&["plan", &x, ops, "--full"], None);
    assert_eq!(code, 0);
    let (code, flag) = run(&["plan", &x, "--ops", ops, "--full"], None);
    assert_eq!(code, 0);
    assert_eq!(by_file, inline);
    assert_eq!(by_file, flag);
    assert_eq!(by_file["items"][0]["location"], "'Revenue Plan'!B5");
    let one = r#"{"op":"set","target":"Summary!A9","value":1}"#;
    let (code, v) = run(&["plan", &x, one], None);
    assert_eq!(code, 0, "{v}");
    let (code, _) = run(&["plan", &x], None);
    assert_eq!(code, 1);

    // --expect on plan: checked, never required
    let (code, v) = run(&["plan", &x, ops, "--expect", &rev], None);
    assert_eq!(code, 0, "{v}");
    let (code, v) = run(&["plan", &x, ops, "--expect", "abc-r9"], None);
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "stale_target");
    assert!(v["refusal"]["why"].as_str().unwrap().contains(&rev));

    // --out into a folder that does not exist yet
    let out = dir.path().join("evals/task-1/output.xlsx");
    let (code, v) = run(&["apply", &x, ops, "--out", out.to_str().unwrap()], None);
    assert_eq!(code, 0, "{v}");
    assert!(out.is_file());
    assert_eq!(v["verify"], "passed");
    // -o is --out
    let short = dir.path().join("short/output.xlsx");
    let (code, v) = run(&["apply", &x, ops, "-o", short.to_str().unwrap()], None);
    assert_eq!(code, 0, "{v}");
    assert!(short.is_file());
    let fresh = dir.path().join("new/place/book.xlsx");
    let (code, v) = run(&["new", fresh.to_str().unwrap(), "--sheet", "Data"], None);
    assert_eq!(code, 0, "{v}");
    let other = dir.path().join("new/other/book.xlsx");
    let set = r#"[{"op":"set","target":"Sheet1!A1","value":1}]"#;
    let (code, v) = run(&["new", other.to_str().unwrap(), set], None);
    assert_eq!(code, 0, "{v}");
    assert!(fresh.is_file() && other.is_file());
}

/// `sheet` + `cell` / `range` is another way to write a sheet-qualified target.
#[cfg(feature = "xlsx")]
#[test]
fn sheet_plus_cell_or_range_is_a_target() {
    let x = p(XLSX);
    let plan = |ops: &str| run(&["plan", &x, ops, "--full"], None);
    let canonical = plan(r#"[{"op":"set","target":"'Revenue Plan'!B5","value":7}]"#).1;
    for form in [
        r#"[{"op":"set","sheet":"Revenue Plan","cell":"B5","value":7}]"#,
        r#"[{"op":"set","sheet":"Revenue Plan","target":"B5","value":7}]"#,
        r#"[{"op":"set","cell":"'Revenue Plan'!B5","value":7}]"#,
        r#"[{"op":"set","sheet":"revenue plan","target":"'Revenue Plan'!B5","cell":"$B$5","value":7}]"#,
    ] {
        let (code, v) = plan(form);
        assert_eq!(code, 0, "{form}: {v}");
        assert_eq!(v["items"], canonical["items"], "{form}");
    }
    let (code, v) = plan(
        r#"[{"op":"set_range","sheet":"Summary","range":"A6:B6","values":[["a",1]]},
            {"op":"set_formula","sheet":"Summary","cell":"B7","formula":"=B6*2"},
            {"op":"set_font","sheet":"Summary","range":"A6:B6","bold":true},
            {"op":"copy_format","sheet":"Revenue Plan","from":"D5","to":"D6:D7"}]"#,
    );
    assert_eq!(code, 0, "{v}");
    assert!(v["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["location"] == "Summary!B7" && i["what"] == "formula"));

    // the two forms disagree: refused, with both readings as ready-to-run ops
    let (code, v) =
        plan(r#"[{"op":"set","sheet":"Summary","target":"'Revenue Plan'!B5","value":7}]"#);
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    assert_eq!(v["refusal"]["where"], "ops[0]: sheet");
    let (code, v) = plan(r#"[{"op":"set","target":"Summary!B5","cell":"B6","value":7}]"#);
    assert_eq!(code, 2);
    let opts = v["refusal"]["options"].as_array().unwrap();
    assert_eq!(opts.len(), 2, "{v}");
    assert_eq!(opts[0]["ops"][0]["target"], "Summary!B5");
    assert_eq!(opts[1]["ops"][0]["target"], "B6");
    assert!(opts[1]["ops"][0].get("cell").is_none());
    let (code, _) = plan(r#"[{"op":"set","sheet":"Summary","cell":"B5","range":"B6","value":7}]"#);
    assert_eq!(code, 2);
    // ops that already own `sheet` / `cell` keep their meaning
    let (code, v) = plan(r#"[{"op":"freeze_panes","sheet":"Summary","cell":"A2"}]"#);
    assert_eq!(code, 0, "{v}");
}
