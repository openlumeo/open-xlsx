//! The compact default output: size budgets (so it cannot grow back), and
//! proof that compacting loses nothing an agent needs: every cell of a read,
//! every consequence and warning of an edit, every failed check.
//! (`apply` and its destination: destination.rs.)
//!
//! Token cost of an agent run is roughly turns x accumulated context: every
//! character printed here is re-read on each later turn (bench/agent-ab
//! AUDIT T3, fixes F3 / F4 / F6 / F8).

#![cfg(feature = "xlsx")]

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn corpus(name: &str) -> PathBuf {
    repo().join("tests/corpus/paper-evals").join(name)
}

const REVENUE: &str = "revenue-plan-row-insertion--revenue-plan.xlsx";
const CLOSE: &str = "formula-error-review--monthly-close.xlsx";
const INTAKE: &str = "formula-repair-with-x14-validation--intake-and-summary.xlsx";

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
    json: Value,
}

/// Run the binary in `dir` (so paths in the output are short and fixed).
fn run_in(dir: &Path, args: &[&str]) -> Out {
    let out = Command::new(env!("CARGO_BIN_EXE_lumeo-xlsx"))
        .args(args)
        .current_dir(dir)
        .env_remove("LUMEO_BLOCKS")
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

/// A scratch folder holding `book.xlsx`, a copy of a corpus fixture.
fn scratch(fixture: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(corpus(fixture), dir.path().join("book.xlsx")).unwrap();
    dir
}

fn chars(s: &str) -> usize {
    s.trim_end().chars().count()
}

/// The three ops of the benchmark's row-insert task (bench/office-h2h).
fn row_insert_ops(dir: &Path) {
    let spec: Value = serde_json::from_str(
        &std::fs::read_to_string(
            repo().join("bench/office-h2h/tasks/revenue-plan-row-insertion/lumeo.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(spec["ops"].as_array().unwrap().len(), 3);
    std::fs::write(dir.join("ops.json"), spec["ops"].to_string()).unwrap();
}

/// Every xlsx fixture of the corpus, with its task id.
fn xlsx_fixtures() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = std::fs::read_dir(corpus(""))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "xlsx"))
        .map(|p| {
            let name = p.file_name().unwrap().to_str().unwrap();
            (name.split("--").next().unwrap().to_string(), p.clone())
        })
        .collect();
    out.sort();
    assert!(out.len() >= 17);
    out
}

// ---------------------------------------------------------------- budgets

/// Output budgets. A number here may only go up with a stated reason: the
/// same characters are paid for on every later turn of an agent run.
/// (Before compact output: outline 840, read 1,122 plain and 2,577 with
/// `--pretty`, apply about 4,800, verify 1,018, schema 5,837.)
#[test]
fn output_stays_within_its_budgets() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    row_insert_ops(d);
    let size = |args: &[&str]| {
        let o = run_in(d, args);
        assert_eq!(o.code, 0, "{args:?}: {}{}", o.stdout, o.stderr);
        assert_eq!(o.stdout.trim_end().lines().count(), 1, "{args:?}: one line");
        assert!(o.json.is_object(), "{args:?}: JSON");
        chars(&o.stdout)
    };
    let within = |what: &str, got: usize, max: usize| {
        assert!(got <= max, "{what} is {got} characters (budget {max})");
        // a budget far above the output would not catch growth
        assert!(got >= max / 4, "{what} is {got}: lower its budget of {max}");
    };
    within("outline", size(&["outline", "book.xlsx"]), 600);
    // 16 cells: 4 columns x 4 rows, with formulas and number formats
    within(
        "read of 16 cells",
        size(&["read", "book.xlsx", "'Revenue Plan'!A4:D7"]),
        700,
    );
    within(
        "apply of the 3-op row insert",
        size(&["apply", "book.xlsx", "ops.json", "--out", "out/book.xlsx"]),
        1300,
    );
    within(
        "plan of the 3-op row insert",
        size(&["plan", "book.xlsx", "ops.json"]),
        1300,
    );
    let o = run_in(d, &["verify", "out/book.xlsx"]);
    assert_eq!(o.code, 0);
    assert!(chars(&o.stdout) <= 200, "passing verify: {}", o.stdout);
    let schema = size(&["schema", "xlsx"]);
    assert!(
        schema <= 1800,
        "schema xlsx is {schema} characters (budget 1800)"
    );
    assert_eq!(schema, size(&["schema"]));
    // 1500 until docx became the second editable format: its targets, find
    // flags and op names take five more lines (about 290 characters)
    let help = run_in(d, &["--help"]);
    assert!(
        chars(&help.stdout) <= 3000,
        "--help is {} characters (budget 3000)",
        chars(&help.stdout)
    );
}

/// On every fixture the compact outline and reads are smaller than the full
/// ones, and still list every sheet.
#[test]
fn compact_is_never_larger_than_full() {
    let mut truncated = 0;
    for (task, path) in xlsx_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let file = path.to_str().unwrap();
        let full = run_in(dir.path(), &["outline", file, "--full"]);
        let compact = run_in(dir.path(), &["outline", file]);
        assert_eq!((full.code, compact.code), (0, 0), "{task}");
        assert!(
            chars(&compact.stdout) < chars(&full.stdout),
            "{task} outline"
        );
        let sheets = full.json["outline"]["sheets"].as_array().unwrap();
        for (i, s) in sheets.iter().enumerate() {
            assert_eq!(compact.json["sheets"][i]["name"], s["name"], "{task}");
            for key in ["used_range", "header_row", "headers", "tables", "protected"] {
                if !s[key].is_null() {
                    assert_eq!(compact.json["sheets"][i][key], s[key], "{task} {key}");
                }
            }
        }
        for key in ["names", "charts", "images", "tables"] {
            assert_eq!(compact.json[key], full.json["outline"][key], "{task} {key}");
        }
        // an outline cut to fit a small budget says so, in the CLI's own terms
        let args = ["outline", file, "--budget", "40"];
        let full = run_in(dir.path(), &[&args[..], &["--full"]].concat());
        let tiny = run_in(dir.path(), &args);
        assert_eq!((full.code, tiny.code), (0, 0), "{task}");
        assert!(chars(&tiny.stdout) <= chars(&full.stdout), "{task}");
        if full.json["outline"]["truncated"] == true {
            truncated += 1;
            let said = tiny.json["truncated"].as_str().unwrap();
            assert!(said.contains("--budget 40"), "{task}: {}", tiny.stdout);
            assert!(tiny.json.get("hint").is_none());
        } else {
            assert!(tiny.json.get("truncated").is_none(), "{task}");
        }
    }
    assert!(
        truncated >= 10,
        "{truncated} outlines were cut at --budget 40"
    );
}

// ---------------------------------------------------------------- read

fn col_index(letters: &str) -> u32 {
    letters
        .bytes()
        .fold(0, |n, b| n * 26 + (b - b'A') as u32 + 1)
}

fn col_letters(mut n: u32) -> String {
    let mut s = vec![];
    while n > 0 {
        s.push(b'A' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    s.reverse();
    String::from_utf8(s).unwrap()
}

fn split_addr(addr: &str) -> (u32, u32) {
    let digits = addr.find(|c: char| c.is_ascii_digit()).unwrap();
    (addr[digits..].parse().unwrap(), col_index(&addr[..digits]))
}

/// address -> what the compact read states about the cell: value, formula,
/// date, an error named in the formula text, and how the value was obtained
/// (saved in the file, computed on read, or not computable and why). The last
/// comes from the per-read lists `computed_not_saved` and `uncomputed`.
fn cells_of_compact(v: &Value) -> BTreeMap<String, Value> {
    let range = v["range"].as_str().unwrap();
    let first: String = range
        .split(':')
        .next()
        .unwrap()
        .chars()
        .filter(char::is_ascii_uppercase)
        .collect();
    let c1 = match v.get("first_col").and_then(Value::as_str) {
        Some(c) => col_index(c),
        None => col_index(&first),
    };
    let computed = v["computed_not_saved"].as_str().unwrap_or_default();
    let unpack = |addr: &str, cell: &Value| -> Value {
        let o = cell.as_object().filter(|o| {
            ["f", "v", "date", "formula_error"]
                .iter()
                .any(|k| o.contains_key(*k))
        });
        let why = v["uncomputed"].as_object().and_then(|u| {
            u.iter()
                .find(|(_, cells)| in_ranges(cells.as_str().unwrap(), addr))
                .map(|(why, _)| why.clone())
        });
        let get = |k: &str| o.and_then(|o| o.get(k)).cloned().unwrap_or(Value::Null);
        json!({
            "value": if o.is_some() { get("v") } else { cell.clone() },
            "formula": get("f"),
            "iso": get("date"),
            "formula_error": get("formula_error"),
            "computed": !computed.is_empty() && in_ranges(computed, addr),
            "uncomputed": why,
        })
    };
    let mut out = BTreeMap::new();
    for (row, cells) in v["rows"].as_object().unwrap() {
        match cells {
            Value::Array(a) => {
                for (i, cell) in a.iter().enumerate().filter(|(_, c)| !c.is_null()) {
                    let addr = format!("{}{row}", col_letters(c1 + i as u32));
                    out.insert(addr.clone(), unpack(&addr, cell));
                }
            }
            Value::Object(o) => {
                for (col, cell) in o {
                    let addr = format!("{col}{row}");
                    out.insert(addr.clone(), unpack(&addr, cell));
                }
            }
            other => panic!("row {row}: {other}"),
        }
    }
    out
}

fn cells_of_full(v: &Value) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for r in v["rows"].as_array().unwrap() {
        for c in r["cells"].as_array().unwrap() {
            // every field the engine puts on a cell is accounted for here
            for key in c.as_object().unwrap().keys() {
                assert!(
                    [
                        "addr",
                        "value",
                        "type",
                        "formula",
                        "iso",
                        "number_format",
                        "computed",
                        "uncomputed",
                        "formula_error"
                    ]
                    .contains(&key.as_str()),
                    "a cell field the compact read does not know: {key}"
                );
            }
            out.insert(
                c["addr"].as_str().unwrap().to_string(),
                json!({
                    "value": c["value"],
                    "formula": c["formula"],
                    "iso": c["iso"],
                    "formula_error": c["formula_error"],
                    "computed": c["computed"] == true,
                    "uncomputed": c["uncomputed"],
                }),
            );
        }
    }
    out
}

fn in_ranges(ranges: &str, addr: &str) -> bool {
    let (r, c) = split_addr(addr);
    ranges.split(',').any(|part| {
        let (a, b) = part.split_once(':').unwrap_or((part, part));
        let ((r1, c1), (r2, c2)) = (split_addr(a), split_addr(b));
        (r1..=r2).contains(&r) && (c1..=c2).contains(&c)
    })
}

/// Addresses are implied by position in the compact read, so prove the
/// positions: on every sheet of every fixture (and for column, row and
/// partial ranges) the compact read states exactly the cells, values,
/// formulas, number formats and computed / uncomputed marks of the full read.
#[test]
fn compact_read_states_every_cell_of_the_full_read() {
    let mut checked = 0;
    let mut computed = 0;
    for (task, path) in xlsx_fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let file = path.to_str().unwrap();
        let outline = run_in(dir.path(), &["outline", file, "--full"]);
        for s in outline.json["outline"]["sheets"].as_array().unwrap() {
            let name = s["name"].as_str().unwrap();
            let sheet = format!("'{}'", name.replace('\'', "''"));
            for target in [
                sheet.clone(),
                format!("{sheet}!B:C"),
                format!("{sheet}!2:4"),
                format!("{sheet}!B2:D5"),
            ] {
                let args = ["read", file, target.as_str(), "--limit", "10000"];
                let full = run_in(dir.path(), &[&args[..], &["--full"]].concat());
                let compact = run_in(dir.path(), &args);
                assert_eq!(full.code, compact.code, "{task} {target}");
                if full.code != 0 {
                    assert_eq!(
                        full.json["refusal"]["kind"],
                        compact.json["refusal"]["kind"]
                    );
                    continue;
                }
                let (a, b) = (cells_of_full(&full.json), cells_of_compact(&compact.json));
                assert_eq!(a, b, "{task} {target}\n{}", compact.stdout);
                assert_eq!(compact.json["sheet"], name);
                assert_eq!(compact.json["calc_note"], full.json["calc_note"]);
                for r in full.json["rows"].as_array().unwrap() {
                    for c in r["cells"].as_array().unwrap() {
                        checked += 1;
                        computed += (c["computed"] == true) as usize;
                        if let Some(code) = c["number_format"].as_str() {
                            let ranges = compact.json["number_formats"][code]
                                .as_str()
                                .unwrap_or_else(|| panic!("{task} {target}: format {code}"));
                            assert!(
                                in_ranges(ranges, c["addr"].as_str().unwrap()),
                                "{task} {target}: {} has format {code}, listed {ranges}",
                                c["addr"]
                            );
                        }
                    }
                }
                assert!(
                    chars(&compact.stdout) <= chars(&full.stdout),
                    "{task} {target}"
                );
            }
        }
    }
    assert!(
        checked > 1000 && computed > 50,
        "{checked} cells, {computed} computed on read"
    );
}

/// A formula whose result is not saved in the file is never shown as empty
/// (AUDIT A1: `=SUM(#REF!,1)` read as an empty cell): the engine computes it,
/// and the read says once which values were computed and not saved.
#[test]
fn values_that_are_not_saved_in_the_file_are_marked() {
    let dir = scratch(CLOSE);
    let o = run_in(dir.path(), &["read", "book.xlsx", "Close!A1:B8"]);
    assert_eq!(o.code, 0);
    assert_eq!(
        o.json["rows"]["3"][1],
        json!({"f": "=SUM(#REF!,1)", "v": {"error": "#REF!"}})
    );
    assert_eq!(o.json["rows"]["7"][1], json!({"f": "=1+1", "v": 2}));
    // B2 holds a saved error value: it is not in the list
    assert_eq!(o.json["rows"]["2"][1], json!({"error": "#DIV/0!"}));
    assert_eq!(o.json["computed_not_saved"], "B3,B5:B7");
    assert!(o.json.get("uncomputed").is_none());
    // explain marks the cell itself
    let e = run_in(dir.path(), &["explain", "book.xlsx", "Close!B5"]);
    assert_eq!(
        e.json["cell"],
        json!({"f": "=#VALUE!", "v": {"error": "#VALUE!"}, "computed": true})
    );
    // a workbook whose values are all saved has no such list
    let dir = scratch(REVENUE);
    let o = run_in(dir.path(), &["read", "book.xlsx", "'Revenue Plan'"]);
    assert!(o.json.get("computed_not_saved").is_none(), "{}", o.stdout);
    assert_eq!(o.json["rows"]["5"][3], json!({"f": "=B5*C5", "v": 10000}));
}

#[test]
fn read_pages_with_next_offset() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    let page = |offset: &str| {
        let args = [
            "read",
            "book.xlsx",
            "'Revenue Plan'",
            "--limit",
            "2",
            "--offset",
            offset,
        ];
        run_in(d, &args).json
    };
    let first = page("0");
    assert_eq!(first["rows"].as_object().unwrap().len(), 2);
    assert_eq!(first["next_offset"], 2);
    assert_eq!(first["total_rows"], 5);
    let last = page("4");
    assert_eq!(
        last["rows"].as_object().unwrap().keys().next().unwrap(),
        "7"
    );
    assert!(last.get("next_offset").is_none(), "{last}");
}

// ---------------------------------------------------------------- apply, plan

/// The benchmark solutions (bench/office-h2h/tasks/*/lumeo.json): the compact
/// `apply` report keeps every repaired and side-effect change and every
/// warning of the full receipt, and the counts add up.
#[test]
fn apply_report_keeps_every_consequence_and_warning() {
    let mut tasks = 0;
    let (mut repaired_seen, mut side_seen, mut warnings_seen) = (0, 0, 0);
    for (task, path) in xlsx_fixtures() {
        let spec = repo().join(format!("bench/office-h2h/tasks/{task}/lumeo.json"));
        let Ok(spec) = std::fs::read_to_string(spec) else {
            continue;
        };
        let spec: Value = serde_json::from_str(&spec).unwrap();
        let Some(ops) = spec["ops"].as_array().filter(|o| !o.is_empty()) else {
            continue;
        };
        if ops.iter().any(|o| o.get("path").is_some()) {
            continue; // needs the task's picture file
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::copy(&path, d.join("book.xlsx")).unwrap();
        std::fs::write(d.join("ops.json"), Value::Array(ops.clone()).to_string()).unwrap();
        let full = run_in(
            d,
            &[
                "apply",
                "book.xlsx",
                "ops.json",
                "--out",
                "a.xlsx",
                "--full",
            ],
        );
        let compact = run_in(d, &["apply", "book.xlsx", "ops.json", "--out", "b.xlsx"]);
        assert_eq!(
            (full.code, compact.code),
            (0, 0),
            "{task}: {}",
            compact.stdout
        );
        assert_eq!(
            std::fs::read(d.join("a.xlsx")).unwrap(),
            std::fs::read(d.join("b.xlsx")).unwrap(),
            "{task}: --full changes the report, never the file"
        );
        tasks += 1;
        let c = &compact.json;
        assert_eq!(c["saved"], "b.xlsx", "{task}");
        assert!(!compact.stdout.contains("\"refusal\""), "{task}");
        let items = full.json["receipt"]["items"].as_array().unwrap();
        let by_cause =
            |cause: &str| -> Vec<&Value> { items.iter().filter(|i| i["cause"] == cause).collect() };
        let text = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        // every repaired / side-effect item is one line that names where and
        // what it became
        for (cause, key) in [("repaired", "repaired"), ("side_effect", "side_effects")] {
            let want = by_cause(cause);
            let empty = vec![];
            let got = c["changed"][key].as_array().unwrap_or(&empty);
            assert_eq!(got.len(), want.len(), "{task} {key}: {}", compact.stdout);
            for (line, item) in got.iter().zip(&want) {
                let line = line.as_str().unwrap();
                let loc = item["location"].as_str().unwrap();
                let sheet = loc.rsplit_once('!').map_or(loc, |(s, _)| s);
                assert!(line.contains(sheet), "{task}: {line} names {loc}");
                if item["after"].is_string() || item["after"].is_number() {
                    assert!(
                        line.ends_with(&text(&item["after"])),
                        "{task}: {line} ends with the new value of {item}"
                    );
                    if !item["before"].is_null() {
                        let arrow = format!("{} -> ", text(&item["before"]));
                        assert!(line.contains(&arrow), "{task}: {line}");
                    }
                }
                if cause == "repaired" {
                    repaired_seen += 1;
                } else {
                    side_seen += 1;
                }
            }
        }
        // counts: requested per kind, shifted and recalculated with "+N more"
        let requested: u64 = c["changed"]["requested"]
            .as_object()
            .map(|o| {
                o.values()
                    .map(|v| {
                        v.as_u64()
                            .unwrap_or_else(|| v.as_array().unwrap().len() as u64)
                    })
                    .sum()
            })
            .unwrap_or(0);
        assert_eq!(requested as usize, by_cause("requested").len(), "{task}");
        for cause in ["shifted", "recalculated"] {
            let empty = vec![];
            let lines = c["changed"][cause].as_array().unwrap_or(&empty);
            let more: usize = lines
                .last()
                .and_then(|l| {
                    l.as_str()?
                        .strip_prefix('+')?
                        .strip_suffix(" more")?
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            let listed = lines.len() - (more > 0) as usize;
            assert_eq!(listed + more, by_cause(cause).len(), "{task} {cause}");
            assert!(listed <= 4, "{task}: {cause} is a few examples");
        }
        // every warning survives; only the two bookkeeping lines are left out
        let empty = vec![];
        let got: Vec<&str> = c["warnings"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .map(|w| w.as_str().unwrap())
            .collect();
        let mut want = 0;
        for w in full.json["receipt"]["warnings"].as_array().unwrap() {
            let w = w.as_str().unwrap();
            if w.starts_with("new revision: ") || w.ends_with("formula value(s) with IronCalc") {
                assert!(!got.iter().any(|g| g.contains("new revision")), "{task}");
                continue;
            }
            want += 1;
            let head: String = w.chars().take(20).collect();
            assert!(
                got.iter().any(|g| g.starts_with(&head)),
                "{task}: warning lost: {w}\n{got:?}"
            );
            warnings_seen += 1;
        }
        assert_eq!(got.len(), want, "{task}: {got:?}");
        // no revision: the session's "-r1" is not the saved file's revision
        assert!(
            c.get("revision").is_none() && !compact.stdout.contains("-r1"),
            "{task}"
        );
        assert!(
            c["verify"] == "passed" || c["verify"]["passed"] == true,
            "{task}: {}",
            c["verify"]
        );
    }
    assert!(tasks >= 14, "{tasks} task solutions applied");
    assert!(
        repaired_seen >= 30 && side_seen >= 3 && warnings_seen >= 4,
        "{repaired_seen} repaired, {side_seen} side effects, {warnings_seen} warnings"
    );
}

/// Without `grow_adjacent` the ranges that end just above the new row are
/// NOT extended. That warning is the only place they are named, so every
/// name must survive shortening, with the fix.
#[test]
fn the_not_extended_warning_keeps_every_range() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    let ops = r#"[{"op":"insert_rows","sheet":"Revenue Plan","before":7}]"#;
    let full = run_in(d, &["plan", "book.xlsx", ops, "--full"]);
    let compact = run_in(d, &["plan", "book.xlsx", ops]);
    assert_eq!((full.code, compact.code), (0, 0));
    let long = full.json["warnings"][0].as_str().unwrap();
    let short = compact.json["warnings"][0].as_str().unwrap();
    assert!(long.contains("NOT extended") && short.contains("NOT extended"));
    for name in [
        "formula 'Revenue Plan'!B7 (=SUM(B5:B6))",
        "formula 'Revenue Plan'!D7 (=SUM(D5:D6))",
        "conditional format 'Revenue Plan'!D5:D6",
        "data validation 'Revenue Plan'!B5:B6",
        "name RevenuePlanRows ('Revenue Plan'!$A$5:$D$6)",
        "chart:xl/charts/chart1.xml/series:0/cat",
        "chart:xl/charts/chart1.xml/series:0/val",
        "7 range(s) end on row 6",
        "\"grow_adjacent\":true",
    ] {
        assert!(
            long.replace("\": true", "\":true").contains(name),
            "full: {name}"
        );
        assert!(short.contains(name), "compact lost {name}: {short}");
    }
    assert!(
        short.len() * 10 <= long.len() * 7,
        "{} vs {}",
        short.len(),
        long.len()
    );
    assert!(chars(&compact.stdout) <= 900, "{}", compact.stdout);
}

/// `plan` prints what `apply` would, says unmistakably that nothing was
/// written and what to run next, and names no revision (AUDIT T5: agents
/// passed a plan's revision to `apply --expect` and were refused).
#[test]
fn plan_is_a_dry_run_that_says_so() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    row_insert_ops(d);
    let before = std::fs::read(d.join("book.xlsx")).unwrap();
    let plan = run_in(d, &["plan", "book.xlsx", "ops.json"]);
    assert_eq!(plan.code, 0, "{}", plan.stdout);
    // the first thing in the output
    assert!(
        plan.stdout.starts_with(&format!(
            "{{\"dry_run\":\"NOTHING WAS WRITTEN. To make this edit run: {} apply book.xlsx ops.json --out OUTPUT.xlsx\"",
            lumeo_core::program()
        )),
        "{}",
        plan.stdout
    );
    assert!(plan.json.get("saved").is_none() && plan.json.get("verify").is_none());
    assert!(!plan.stdout.contains("revision") && !plan.stdout.contains("-r0"));
    assert_eq!(std::fs::read(d.join("book.xlsx")).unwrap(), before);
    assert_eq!(
        std::fs::read_dir(d).unwrap().count(),
        2,
        "nothing was written"
    );
    // --out is accepted and used in the command to run
    let named = run_in(
        d,
        &["plan", "book.xlsx", "ops.json", "--out", "my out/x.xlsx"],
    );
    assert!(named.json["dry_run"]
        .as_str()
        .unwrap()
        .ends_with("apply book.xlsx ops.json --out 'my out/x.xlsx'"));
    let o = run_in(d, &["plan", "book.xlsx", "ops.json", "--in-place"]);
    assert!(o.json["dry_run"]
        .as_str()
        .unwrap()
        .ends_with("apply book.xlsx ops.json --in-place"));
    assert_eq!(std::fs::read(d.join("book.xlsx")).unwrap(), before);
    // inline ops are not echoed back
    let inline = run_in(
        d,
        &[
            "plan",
            "book.xlsx",
            r#"[{"op":"set","target":"Summary!A9","value":1}]"#,
        ],
    );
    assert!(inline.json["dry_run"]
        .as_str()
        .unwrap()
        .ends_with("apply book.xlsx OPS --out OUTPUT.xlsx"));

    // the same report as apply; only values that need a recalculation differ
    let apply = run_in(
        d,
        &["apply", "book.xlsx", "ops.json", "--out", "out/book.xlsx"],
    );
    assert_eq!(apply.code, 0, "{}", apply.stdout);
    for key in ["requested", "shifted", "repaired", "side_effects"] {
        assert_eq!(
            plan.json["would_change"][key], apply.json["changed"][key],
            "{key}"
        );
    }
    assert_eq!(plan.json["warnings"], apply.json["warnings"]);
    assert_eq!(
        plan.json["would_change"]["recalculated"][0],
        "'Revenue Plan'!B8 1750 -> ?"
    );
    assert_eq!(
        apply.json["changed"]["recalculated"][0],
        "'Revenue Plan'!B8 1750 -> 3000"
    );
    // apply needs no plan and no --expect; with --expect it takes the
    // revision `outline --full` prints, for the input and for the saved copy
    for file in ["book.xlsx", "out/book.xlsx"] {
        let rev = run_in(d, &["outline", file, "--full"]).json["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let set = r#"[{"op":"set","target":"Summary!A9","value":1}]"#;
        let o = run_in(
            d,
            &[
                "apply",
                file,
                set,
                "--expect",
                &rev,
                "--out",
                "out/again.xlsx",
            ],
        );
        assert_eq!(o.code, 0, "{file}: {}", o.stdout);
        assert!(!run_in(d, &["outline", file]).stdout.contains("revision"));
    }
}

// ---------------------------------------------------------------- verify

/// A passing verify is one short field; a failing one shows every failed
/// check with its locations, and the fixes to run.
#[test]
fn a_failing_verify_shows_every_failed_check() {
    let dir = scratch(CLOSE);
    let d = dir.path();
    let full = run_in(d, &["verify", "book.xlsx", "--full"]);
    let compact = run_in(d, &["verify", "book.xlsx"]);
    assert_eq!((full.code, compact.code), (2, 2));
    assert_eq!(compact.json["passed"], false);
    let failed: Vec<&Value> = full.json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["status"] == "fail" || c["status"] == "warn")
        .collect();
    assert!(!failed.is_empty());
    let shown = compact.json["checks"].as_array().unwrap();
    assert_eq!(shown.len(), failed.len());
    for (a, b) in shown.iter().zip(failed) {
        assert_eq!(
            a, b,
            "a failed check is shown exactly as the engine reports it"
        );
    }
    assert_eq!(shown[0]["locations"].as_array().unwrap().len(), 4);
    assert!(chars(&compact.stdout) * 3 < chars(&full.stdout));

    // apply: refused, nothing saved, every failed check with its locations;
    // the fix ops are in refusal.options, once
    let dir = scratch(INTAKE);
    let d = dir.path();
    let o = run_in(d, &["apply", "book.xlsx", "[]", "--out", "out.xlsx"]);
    assert_eq!(o.code, 2, "{}", o.stdout);
    assert!(o.stdout.starts_with("{\"refusal\":{"), "{}", o.stdout);
    assert!(o.json["saved"].is_null() && !d.join("out.xlsx").exists());
    assert_eq!(o.json["verify"]["passed"], false);
    let check = &o.json["verify"]["checks"][0];
    assert_eq!(check["name"], "xlsx.formula_errors");
    assert_eq!(
        check["locations"],
        json!(["Summary!N18: #NAME?", "Summary!N22: #NAME?"])
    );
    let fixes: Vec<&Value> = o.json["refusal"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["ops"].is_array())
        .collect();
    assert_eq!(fixes.len(), 2);
    assert_eq!(
        o.stdout
            .matches("replace unknown function SUL with SUM")
            .count(),
        2
    );
    // run one fix as it is: saved, and the error that was already in the file
    // is a warning that names its cell
    let fix = fixes[0]["ops"].to_string();
    let o = run_in(d, &["apply", "book.xlsx", &fix, "--out", "out.xlsx"]);
    assert_eq!(o.code, 0, "{}", o.stdout);
    assert_eq!(o.json["verify"]["passed"], true);
    let warning = o.json["verify"]["warnings"][0].as_str().unwrap();
    assert!(
        warning.starts_with("xlsx.formula_errors: ") && warning.contains("Summary!N22: #NAME?"),
        "{warning}"
    );
    // --force saves anyway and still shows the failed check
    let o = run_in(
        d,
        &[
            "apply",
            "book.xlsx",
            "[]",
            "--out",
            "forced.xlsx",
            "--force",
        ],
    );
    assert_eq!(o.code, 0, "{}", o.stdout);
    assert_eq!(o.json["saved"], "forced.xlsx");
    assert_eq!(
        o.json["verify"]["checks"][0]["locations"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

// ---------------------------------------------------------------- flags, schema, refusals

/// Agents add `--pretty` about nine times per run out of habit: it must not
/// multiply the default output. `--json` is accepted too.
#[test]
fn pretty_and_json_do_not_change_the_default_output() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    row_insert_ops(d);
    for args in [
        &["outline", "book.xlsx"][..],
        &["read", "book.xlsx", "Summary"][..],
        &["find", "book.xlsx", "Total"][..],
        &["explain", "book.xlsx", "'Revenue Plan'!D7"][..],
        &["plan", "book.xlsx", "ops.json"][..],
        &["verify", "book.xlsx"][..],
        &["schema"][..],
        &["schema", "set"][..],
        &["check", "book.xlsx"][..],
        &["read", "book.xlsx", "NoSuchSheet!A1"][..],
    ] {
        let plain = run_in(d, args);
        for flag in ["--pretty", "--json"] {
            let with = run_in(d, &[args, &[flag]].concat());
            assert_eq!(with.stdout, plain.stdout, "{args:?} {flag}");
            assert_eq!(with.code, plain.code);
        }
        assert_eq!(plain.stdout.trim_end().lines().count(), 1, "{args:?}");
        assert!(plain.json.is_object(), "{args:?}: {}", plain.stdout);
        // --full --pretty is the indented complete report
        let full = run_in(d, &[args, &["--full"]].concat());
        let pretty = run_in(d, &[args, &["--full", "--pretty"]].concat());
        assert_eq!(full.json, pretty.json, "{args:?}");
        assert_eq!(full.stdout.trim_end().lines().count(), 1, "{args:?}");
        // (a refusal may be longer by default: its fixes are spelled as commands)
        assert!(
            plain.code != 0 || chars(&plain.stdout) <= chars(&full.stdout),
            "{args:?}"
        );
        if !args.contains(&"set") {
            assert!(pretty.stdout.lines().count() > 1, "{args:?}");
        }
    }
}

#[test]
fn schema_is_one_line_per_op() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = run_in(d, &["schema"]);
    assert_eq!(s.code, 0);
    let lines: Vec<&str> = s.json["ops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    let engine: Vec<_> = lumeo_xlsx::op_fields()
        .into_iter()
        .filter(|(n, _, _)| !["add_row", "add_col"].contains(n))
        .collect();
    assert_eq!(lines.len(), engine.len());
    for (name, req, opt) in &engine {
        let line = lines
            .iter()
            .find(|l| l.split([' ', '*']).next() == Some(name))
            .unwrap_or_else(|| panic!("schema lists {name}"));
        let ack = opt.contains(&"acknowledge_protection");
        let fields: Vec<String> = req
            .iter()
            .map(|f| f.to_string())
            .chain(
                opt.iter()
                    .filter(|f| **f != "acknowledge_protection")
                    .map(|f| format!("{f}?")),
            )
            .collect();
        let want = format!(
            "{name}{} {{{}}}",
            if ack { "*" } else { "" },
            fields.join(", ")
        );
        assert_eq!(*line, want);
    }
    assert!(s.json["notes"]
        .as_str()
        .unwrap()
        .contains(&format!("{} schema OP", lumeo_core::program())));
    // one op in detail, by either spelling; aliases keep working
    let one = run_in(d, &["schema", "insert_rows"]);
    assert_eq!(one.code, 0, "{}", one.stdout);
    assert_eq!(one.json["op"], "insert_rows");
    assert_eq!(one.json["required"], json!(["sheet", "before"]));
    assert_eq!(
        one.json["optional"],
        json!(["count", "format_from", "grow_adjacent"])
    );
    assert_eq!(one.json["example"]["op"], "insert_rows");
    assert!(one.json["note"].as_str().unwrap().contains("grow_adjacent"));
    assert!(chars(&one.stdout) <= 900);
    for args in [
        &["schema", "xlsx", "insert_rows"][..],
        &["op_schema", "insert_rows"][..],
        &["schema", "insert_rows", "--full"][..],
    ] {
        assert_eq!(run_in(d, args).stdout, one.stdout, "{args:?}");
    }
    let set = run_in(d, &["schema", "set"]);
    assert!(set.json["acknowledge_protection"]
        .as_str()
        .unwrap()
        .contains("protected"));
    // escape flags: explained with the op, absent from the one-line signatures
    // (a refusal offers one when it applies)
    let escapes = lumeo_xlsx::op_escape_flags();
    assert!(!escapes.is_empty());
    for (op, flags) in &escapes {
        let one = run_in(d, &["schema", op]);
        for flag in flags {
            assert!(
                one.json["escape_flags"][*flag].as_str().unwrap().len() > 20,
                "{op} {flag}: {}",
                one.stdout
            );
            assert!(!s.stdout.contains(flag), "{flag} is not in the summary");
        }
    }
    let plain = run_in(d, &["schema", "rename_sheet"]);
    assert!(plain.json.get("escape_flags").is_none());
    // an unknown op lists the ops; an unknown format is the old refusal
    let bad = run_in(d, &["schema", "xlsx", "set_value"]);
    assert_eq!(bad.code, 2);
    assert_eq!(bad.json["refusal"]["kind"], "invalid_op");
    assert!(bad.json["refusal"]["why"]
        .as_str()
        .unwrap()
        .contains("set_formula"));
    let bad = run_in(d, &["schema", "odt"]);
    assert_eq!(bad.json["refusal"]["kind"], "unsupported_structure");
    // --full is the engine's complete schema, as before
    let full = run_in(d, &["schema", "--full"]);
    assert_eq!(full.json["ops"][0]["op"], "set");
    assert!(full.json["common"].is_object() && full.json["targets"].is_object());
    assert!(chars(&full.stdout) > 3 * chars(&s.stdout));
}

/// The refusal envelope and the exit codes are what bench/agent-ab's metrics
/// detect: they are the same with and without `--full`, and a successful
/// command never prints the word.
#[test]
fn refusals_and_exit_codes_are_unchanged() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    for args in [
        &["read", "book.xlsx", "Sheet1!A1"][..],
        &["read", "book.xlsx", "nonsense:thing"][..],
        &[
            "plan",
            "book.xlsx",
            r#"[{"op":"set_value","target":"Summary!B5","value":5}]"#,
        ][..],
        &[
            "plan",
            "book.xlsx",
            r#"[{"op":"set","cell":"Summary!B5","target":"Summary!B6","value":5}]"#,
        ][..],
        &[
            "apply",
            "book.xlsx",
            "[]",
            "--expect",
            "abc-r9",
            "--out",
            "o.xlsx",
        ][..],
        &["apply", "book.xlsx", "[not json", "--out", "o.xlsx"][..],
        &["schema", "odt"][..],
    ] {
        let compact = run_in(d, args);
        let full = run_in(d, &[args, &["--full"]].concat());
        assert_eq!(
            compact.code, 2,
            "{args:?}: {}{}",
            compact.stdout, compact.stderr
        );
        assert_eq!(full.code, 2);
        for key in ["kind", "where", "why", "retryable"] {
            assert_eq!(
                compact.json["refusal"][key], full.json["refusal"][key],
                "{args:?} {key}"
            );
        }
        assert!(
            compact.stdout.starts_with("{\"refusal\":{"),
            "{}",
            compact.stdout
        );
        let r = compact.json["refusal"].as_object().unwrap();
        for key in r.keys() {
            assert!(
                ["kind", "where", "why", "retryable", "options"].contains(&key.as_str()),
                "{args:?}: unexpected refusal field {key}"
            );
        }
        assert!(r["kind"].is_string() && r["why"].is_string() && r["retryable"].is_boolean());
        assert!(!d.join("o.xlsx").exists());
    }
    // I/O errors exit 1; a usage error is clap's, on stderr
    let o = run_in(d, &["outline", "missing.xlsx"]);
    assert_eq!(
        (o.code, o.json["refusal"]["kind"].as_str()),
        (1, Some("io_error"))
    );
    let o = run_in(d, &["read", "book.xlsx", "--range", "A1"]);
    assert_eq!(o.code, 2);
    assert!(
        o.stderr.contains("error: unexpected argument '--range'"),
        "{}",
        o.stderr
    );
    let o = run_in(d, &["read", "book.xlsx"]);
    assert_eq!(o.code, 1);
    assert!(
        o.stderr
            .starts_with(&format!("{}: read needs TARGET", lumeo_core::program())),
        "{}",
        o.stderr
    );
    // success never looks like a refusal
    for args in [
        &["outline", "book.xlsx"][..],
        &["read", "book.xlsx", "names"][..],
        &["read", "book.xlsx", "validations"][..],
        &["read", "book.xlsx", "charts"][..],
        &["find", "book.xlsx", "Total"][..],
        &["explain", "book.xlsx", "'Revenue Plan'!B5"][..],
        &["schema"][..],
        &["schema", "set"][..],
        &["verify", "book.xlsx"][..],
        &["--help"][..],
    ] {
        let o = run_in(d, args);
        assert_eq!(o.code, 0, "{args:?}");
        assert!(!o.stdout.contains("\"refusal\""), "{args:?}: {}", o.stdout);
    }
}

/// Reads of lists (names, validations, charts...) lose only the echo of the
/// target and the hint; find and explain keep what they found.
#[test]
fn other_reads_keep_their_content() {
    let dir = scratch(REVENUE);
    let d = dir.path();
    for (name, fixture) in [
        (
            "pivot.xlsx",
            "formula-fed-pivot-update--formula-pivot-sales.xlsx",
        ),
        ("close.xlsx", CLOSE),
        (
            "forecast.xlsx",
            "forecast-quarter-column-insertion--quarterly-forecast.xlsx",
        ),
    ] {
        std::fs::copy(corpus(fixture), d.join(name)).unwrap();
    }
    for (file, target) in [
        ("book.xlsx", "names"),
        ("book.xlsx", "validations"),
        ("book.xlsx", "conditional_formats"),
        ("book.xlsx", "charts"),
        ("book.xlsx", "chart:1"),
        ("book.xlsx", "images"),
        ("book.xlsx", "tables"),
        ("book.xlsx", "errors"),
        ("book.xlsx", "parts"),
        ("book.xlsx", "part:xl/workbook.xml"),
        ("book.xlsx", "styles:'Revenue Plan'!A1:D7"),
        ("pivot.xlsx", "pivots"),
        ("pivot.xlsx", "pivots:Pivot"),
        ("close.xlsx", "errors"),
    ] {
        let full = run_in(d, &["read", file, target, "--full"]);
        let compact = run_in(d, &["read", file, target]);
        assert_eq!((full.code, compact.code), (0, 0), "{target}");
        // everything but the echo of the target and the hint
        let mut want = full.json.clone();
        let o = want.as_object_mut().unwrap();
        o.remove("target");
        o.remove("hint");
        assert!(!o.is_empty());
        assert_eq!(compact.json, want, "{target}");
    }
    // the pivot listing keeps its rule, the error listing every cell
    let pivots = run_in(d, &["read", "pivot.xlsx", "pivots"]).json;
    assert_eq!(pivots["pivots"][0]["source"], "Source!A1:B3");
    assert!(pivots["note"].as_str().unwrap().contains("never the pivot"));
    let errors = run_in(d, &["read", "close.xlsx", "errors"]).json;
    assert_eq!(errors["count"], 4);
    assert_eq!(errors["errors"][1]["addr"], "Close!B3");
    // and the outline names the pivots
    let outline = run_in(d, &["outline", "pivot.xlsx"]).json;
    assert_eq!(outline["pivots"][0]["range"], "Pivot!A1:B4");
    let find = run_in(d, &["find", "book.xlsx", "SUM("]);
    assert_eq!(
        find.json,
        json!({"count": 2, "matches": {
            "'Revenue Plan'!B7": {"f": "=SUM(B5:B6)", "v": 1750},
            "'Revenue Plan'!D7": {"f": "=SUM(D5:D6)", "v": 20500}}})
    );
    let e = run_in(d, &["explain", "book.xlsx", "'Revenue Plan'!B5"]).json;
    assert_eq!(e["cell"], 1000);
    assert_eq!(
        e["dependents"]["direct"],
        json!(["'Revenue Plan'!D5", "'Revenue Plan'!B7"])
    );
    assert_eq!(
        e["dependents"]["indirect"],
        json!(["'Revenue Plan'!D7", "Summary!B4"])
    );
    assert_eq!(e["validation"][0]["applies_to"], "B5:B6");
    assert_eq!(e["in_names"][0]["name"], "RevenuePlanRows");
    // precedents computed on read are listed once per range
    let e = run_in(d, &["explain", "forecast.xlsx", "Forecast!F3"]).json;
    assert_eq!(e["cell"]["computed"], true);
    assert_eq!(e["precedents"][0]["values"]["B3"], 62);
    assert_eq!(e["precedents"][0]["computed_not_saved"], "B3:E3");
    let e = run_in(d, &["explain", "book.xlsx", "'Revenue Plan'!D7"]).json;
    assert_eq!(e["cell"], json!({"f": "=SUM(D5:D6)", "v": 20500}));
    assert_eq!(
        e["precedents"][0]["values"],
        json!({"D5": 10000, "D6": 10500})
    );
    // diff and check
    let o = run_in(
        d,
        &[
            "apply",
            "book.xlsx",
            r#"[{"op":"set","target":"Summary!A9","value":1}]"#,
            "--out",
            "o.xlsx",
        ],
    );
    assert_eq!(o.code, 0);
    let diff = run_in(d, &["diff", "book.xlsx", "o.xlsx"]).json;
    assert_eq!(diff["identical"], false);
    assert!(diff["changes"][0]
        .as_str()
        .unwrap()
        .starts_with("modified xl/"));
    assert_eq!(
        run_in(d, &["diff", "book.xlsx", "book.xlsx"]).json,
        json!({"identical": true})
    );
    assert_eq!(
        run_in(d, &["check", "book.xlsx"]).json,
        json!({"ok": true, "format": "xlsx"})
    );
}

/// The engine words a fix that is not a list of ops as a tool call, the way
/// an MCP client makes it. By default the CLI prints the command to run
/// instead; `--full` keeps the engine's wording. Fix ops are never touched.
#[test]
fn fix_options_are_commands_to_run() {
    let dir = scratch("formula-fed-pivot-update--formula-pivot-sales.xlsx");
    let d = dir.path();
    // an unknown read target: the engine suggests other reads
    let full = run_in(d, &["read", "book.xlsx", "pivotz", "--full"]);
    let o = run_in(d, &["read", "book.xlsx", "pivotz"]);
    assert_eq!((full.code, o.code), (2, 2), "{}", o.stdout);
    let calls = full.json["refusal"]["options"].as_array().unwrap();
    let commands = o.json["refusal"]["options"].as_array().unwrap();
    assert!(!calls.is_empty() && calls.len() == commands.len());
    for (call, command) in calls.iter().zip(commands) {
        assert_eq!(call["call"]["tool"], "read");
        assert_eq!(call["label"], command["label"]);
        let target = call["call"]["target"].as_str().unwrap();
        assert_eq!(
            command["call"],
            json!({"command": format!("{} read book.xlsx {target}", lumeo_core::program())})
        );
    }
    // the suggested command runs as it is
    let run: Vec<&str> = commands[0]["call"]["command"]
        .as_str()
        .unwrap()
        .split(' ')
        .skip(1)
        .collect();
    assert_eq!(run_in(d, &run).code, 0);
    // a write into a pivot's range: refused, with the read that shows its source
    let o = run_in(
        d,
        &[
            "plan",
            "book.xlsx",
            r#"[{"op":"set","target":"Pivot!B2","value":1}]"#,
        ],
    );
    assert_eq!(o.code, 2, "{}", o.stdout);
    assert_eq!(o.json["refusal"]["kind"], "protected_content");
    let options = o.json["refusal"]["options"].as_array().unwrap();
    assert!(
        options
            .iter()
            .any(|x| x["call"]["command"]
                == format!("{} read book.xlsx pivots", lumeo_core::program())),
        "{}",
        o.stdout
    );
    assert!(!o.stdout.contains("\"tool\""), "{}", o.stdout);
    // a stale --expect: read the outline again
    let o = run_in(
        d,
        &[
            "apply",
            "book.xlsx",
            "[]",
            "--expect",
            "abc-r9",
            "--out",
            "o.xlsx",
        ],
    );
    assert_eq!(o.json["refusal"]["kind"], "stale_target");
    assert!(!o.stdout.contains("\"tool\""), "{}", o.stdout);
    // a failed verify: "undo" has no meaning here (nothing was saved), the fix
    // ops stay exactly as the engine gives them
    let dir = scratch(INTAKE);
    let d = dir.path();
    let full = run_in(
        d,
        &["apply", "book.xlsx", "[]", "--out", "o.xlsx", "--full"],
    );
    let o = run_in(d, &["apply", "book.xlsx", "[]", "--out", "o.xlsx"]);
    let fixes = |v: &Value| -> Vec<Value> {
        v["refusal"]["options"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["ops"].is_array())
            .cloned()
            .collect()
    };
    assert_eq!(fixes(&o.json), fixes(&full.json));
    assert!(full.stdout.contains("\"undo\"") && !o.stdout.contains("\"undo\""));
}

/// The compact `styles` read keeps what an agent decides on: one rectangle
/// only for cells stored with the same format, what the attributes leave out
/// (`also`), and the rule that an exact copy is `copy_format`. The case: on
/// this fixture an agent rebuilt B2's look on B3:B4 with set_style, read one
/// rectangle B2:B4 and stopped; the fonts and fills in the file differed.
#[test]
fn styles_read_shows_a_rebuilt_look_apart_from_a_copied_one() {
    let dir = scratch("protected-input-format-update--protected-inputs.xlsx");
    let d = dir.path();
    let rule = "to copy a cell's exact formatting use copy_format {from,to}, not set_style";
    let target = "styles:Inputs!B2:B4";
    let before = run_in(d, &["read", "book.xlsx", target]);
    assert_eq!(before.code, 0, "{}", before.stdout);
    assert_eq!(before.json["note"], rule);
    assert_eq!(
        before.json["styles"],
        json!([
            {"range": "B2", "fill": "00FFF2CC", "font_color": "000000FF", "number_format": "$#,##0",
             "locked": false, "hidden": false, "also": "font: no name, size; fill: no bgColor"},
            {"range": "B3:B4", "locked": false, "hidden": false},
        ])
    );
    // budget: this read was 169 characters before the rule (84 with its
    // key), `also` (47) and the two stated `hidden` (15 each) were added
    let got = chars(&before.stdout);
    assert!((85..=340).contains(&got), "styles read is {got} characters");
    let rebuild = r##"[{"op":"set_style","target":"Inputs!B3:B4","fill":"00FFF2CC","font_color":"000000FF","number_format":"$#,##0","locked":false,"acknowledge_protection":true}]"##;
    let o = run_in(d, &["apply", "book.xlsx", rebuild, "--out", "rebuilt.xlsx"]);
    assert_eq!(o.code, 0, "{}", o.stdout);
    let rebuilt = run_in(d, &["read", "rebuilt.xlsx", target]);
    let list = rebuilt.json["styles"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{}", rebuilt.stdout);
    assert_eq!(list[0], before.json["styles"][0]);
    assert_eq!(
        list[1],
        json!({"range": "B3:B4", "fill": "00FFF2CC", "font_color": "000000FF", "number_format": "$#,##0",
               "locked": false, "hidden": false})
    );
    let copy = r#"[{"op":"copy_format","from":"Inputs!B2","to":"Inputs!B3:B4","acknowledge_protection":true}]"#;
    let o = run_in(d, &["apply", "book.xlsx", copy, "--out", "copied.xlsx"]);
    assert_eq!(o.code, 0, "{}", o.stdout);
    let copied = run_in(d, &["read", "copied.xlsx", target]);
    let mut want = before.json["styles"][0].clone();
    want["range"] = json!("B2:B4");
    assert_eq!(copied.json["styles"], json!([want]), "{}", copied.stdout);
    // the rule is also where set_style is described, and only there: the
    // one-line listing does not grow
    let one = run_in(d, &["schema", "set_style"]);
    assert!(one.json["note"].as_str().unwrap().ends_with(rule));
    assert!(chars(&one.stdout) <= 1000, "{}", chars(&one.stdout));
    assert!(!run_in(d, &["schema"]).stdout.contains("exact formatting"));
}
