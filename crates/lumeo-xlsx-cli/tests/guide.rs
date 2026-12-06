//! docs/SKILL.md is the guide every agent gets, so everything it teaches is
//! executed here:
//! - every command in its `sh` block runs (exit 0, one line of JSON) on a real
//!   workbook, with the guide's own `ops.json`;
//! - every read target it lists exists;
//! - every op signature lists exactly the fields the engine accepts, and
//!   runnable examples (guide-examples.json) use every one of those fields;
//! - it teaches nothing experimental, and it holds no word or answer from a
//!   benchmark task.

#![cfg(feature = "xlsx")]

mod guide_common;
use guide_common::*;
use serde_json::Value;
use std::collections::BTreeSet;

/// Hard limit: the guide is re-sent with every request of an agent run.
const GUIDE_MAX: usize = 3500;
/// Hard limit for `--help` (agents look it up about twice per run).
/// 1500 until docx became the second editable format: its targets, find
/// flags and op names take five more lines (about 290 characters).
const HELP_MAX: usize = 3000;

#[test]
fn guide_fits_and_every_command_runs() {
    let md = default_guide();
    assert!(
        md.chars().count() <= GUIDE_MAX,
        "docs/SKILL.md is {} characters (max {GUIDE_MAX})",
        md.chars().count()
    );
    assert!(run_guide_commands(&md, false) >= 6);
    // the commands an edit needs are all shown
    let cmds = commands(&md).join("\n");
    for sub in ["outline", "read", "find", "explain", "apply", "new"] {
        assert!(
            cmds.contains(&format!("lumeo-xlsx {sub} ")),
            "the guide shows `{sub}`"
        );
    }
    // apply always says where to save
    for c in commands(&md).iter().filter(|c| c.contains(" apply ")) {
        assert!(c.contains(" --out ") || c.contains(" --in-place"), "{c}");
    }
    // `plan` takes the same arguments as the `apply` line, as the guide says
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(experiment("guide-book.xlsx"), dir.path().join("book.xlsx")).unwrap();
    let ops = md.split("```json\n").nth(1).unwrap();
    std::fs::write(
        dir.path().join("ops.json"),
        ops.split("```").next().unwrap(),
    )
    .unwrap();
    let apply = commands(&md)
        .into_iter()
        .find(|c| c.contains(" apply "))
        .unwrap();
    let (code, out) = run_in(dir.path(), false, &apply.replace(" apply ", " plan "));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("NOTHING WAS WRITTEN"), "{out}");
    assert!(!dir.path().join("out").exists());
}

#[test]
fn guide_lists_every_op_with_its_exact_fields() {
    check_ops(&default_guide());
}

/// Every read target the guide lists is a real target: a target the engine
/// does not have cannot be taught.
#[test]
fn every_read_target_in_the_guide_exists() {
    let md = default_guide();
    let line = md
        .lines()
        .find(|l| l.starts_with("`read` targets:"))
        .expect("the guide has a `read` targets line");
    let targets: Vec<String> = code_spans(line).into_iter().skip(1).collect();
    assert!(targets.len() >= 14, "{targets:?}");
    for t in [
        "pivots",
        "errors",
        "styles:Sheet!A1:D9",
        "tables",
        "parts",
        "part:NAME",
    ] {
        assert!(targets.iter().any(|x| x == t), "the guide lists `{t}`");
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(experiment("guide-book.xlsx"), dir.path().join("book.xlsx")).unwrap();
    // the neutral workbook has no table; any workbook with one will do here
    std::fs::copy(
        fixture("structured-reference-cache-invalidation--structured-cache.xlsx"),
        dir.path().join("table.xlsx"),
    )
    .unwrap();
    for t in &targets {
        let (file, target) = match t.as_str() {
            "table:Name" => ("table.xlsx", "table:InputsTable".to_string()),
            "part:NAME" => ("book.xlsx", "part:xl/workbook.xml".to_string()),
            "name:Name" => ("book.xlsx", "name:OrderRows".to_string()),
            other => (
                "book.xlsx",
                other
                    .replace("Sheet!", "'Order Log'!")
                    .replace(":Sheet", ":Order Log")
                    .replace("Sheet", "'Order Log'"),
            ),
        };
        let (code, out) = run_in(
            dir.path(),
            false,
            &format!("lumeo-xlsx read {file} \"{target}\""),
        );
        assert_eq!(code, 0, "read target `{t}` (as {target}) failed: {out}");
    }
}

#[test]
fn guide_teaches_only_the_default_interface() {
    let md = default_guide();
    // block features stay experimental, behind LUMEO_BLOCKS
    for word in ["add_row", "add_col", "block"] {
        assert!(!md.contains(word), "the guide mentions {word}");
    }
    // escape flags are offered by the refusal that needs one, not taught
    let escapes = lumeo_xlsx::op_escape_flags();
    assert!(!escapes.is_empty());
    for flag in escapes.iter().flat_map(|(_, flags)| flags) {
        assert!(!md.contains(flag), "the guide mentions {flag}");
    }
    // the MCP loop lives in the MCP server's own tool descriptions
    for word in ["doc_id", "commit", "op_schema", "undo"] {
        assert!(!md.contains(word), "the guide mentions the MCP term {word}");
    }
    // no flag the CLI does not take
    let (_, help) = run_in(
        tempfile::tempdir().unwrap().path(),
        false,
        "lumeo-xlsx apply --help",
    );
    for span in code_spans(&md) {
        for flag in span.split_whitespace().filter(|w| w.starts_with("--")) {
            let flag = flag.trim_end_matches([':', ',', ')']);
            assert!(
                help.contains(flag) || flag == "--sheet",
                "the guide uses {flag}"
            );
        }
    }
}

fn is_word(text: &str, token: &str) -> bool {
    let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    text.match_indices(token).any(|(i, _)| {
        boundary(text[..i].chars().next_back()) && boundary(text[i + token.len()..].chars().next())
    })
}

/// Values a task's solution writes: the leaves under the keys that carry
/// content (not op names or option words such as "above").
fn answers(v: &Value, under_content_key: bool, out: &mut BTreeSet<String>) {
    const CONTENT: &[&str] = &["value", "values", "formula", "title", "to", "name"];
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                answers(x, under_content_key || CONTENT.contains(&k.as_str()), out);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| answers(x, under_content_key, out)),
        Value::String(s) if under_content_key && s.chars().count() >= 3 => {
            out.insert(s.clone());
        }
        Value::Number(n) if under_content_key => {
            let s = n.to_string();
            if s.chars().filter(char::is_ascii_digit).count() >= 3 {
                out.insert(s);
            }
        }
        _ => {}
    }
}

/// The guide's examples come from a neutral workbook. It must not contain a
/// task fixture's file or sheet name, a value any task solution writes, or a
/// task id: a guide that holds a task's answer would inflate the benchmark.
#[test]
fn guide_holds_no_task_fixture_word_and_no_task_answer() {
    let md = default_guide();
    let dir = tempfile::tempdir().unwrap();
    let sheets_of = |path: &std::path::Path| -> Vec<String> {
        let (code, out) = run_in(
            dir.path(),
            false,
            &format!(
                "lumeo-xlsx outline '{}' --full --budget 100000",
                path.display()
            ),
        );
        assert_eq!(code, 0, "{out}");
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        v["outline"]["sheets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_string())
            .collect()
    };
    let mut banned: BTreeSet<String> = [
        "Revenue Plan",
        "Enterprise",
        "1250",
        "Forecast",
        "Q2E",
        "Legacy",
        "hiring",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut fixture_sheets = BTreeSet::new();
    let mut fixtures = 0;
    for f in std::fs::read_dir(fixture("")).unwrap() {
        let path = f.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        if !name.ends_with(".xlsx") {
            continue;
        }
        fixtures += 1;
        let (task, file) = name.split_once("--").unwrap();
        banned.insert(task.to_string());
        banned.insert(file.trim_end_matches(".xlsx").to_string());
        fixture_sheets.extend(sheets_of(&path));
    }
    assert!(fixtures >= 17, "found {fixtures} xlsx task fixtures");
    banned.extend(fixture_sheets.iter().cloned());
    let mut specs = 0;
    for t in std::fs::read_dir(repo().join("bench/office-h2h/tasks")).unwrap() {
        let spec = t.unwrap().path().join("lumeo.json");
        if let Ok(text) = std::fs::read_to_string(&spec) {
            specs += 1;
            let v: Value = serde_json::from_str(&text).unwrap();
            answers(&v["ops"], false, &mut banned);
        }
    }
    assert_eq!(specs, 19, "one solution spec per benchmark task");
    for word in &banned {
        assert!(
            !is_word(&md, word),
            "the guide contains `{word}`, which belongs to a benchmark task"
        );
    }
    // and the workbook behind the examples shares no sheet with a fixture
    for s in sheets_of(&experiment("guide-book.xlsx")) {
        assert!(!fixture_sheets.contains(&s), "guide-book.xlsx sheet {s}");
        assert!(
            md.contains(&s) || s == "Notes",
            "the guide's examples use {s}"
        );
    }
}

#[test]
fn help_is_a_one_screen_cheat_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out) = run_in(dir.path(), false, "lumeo-xlsx --help");
    assert_eq!(code, 0);
    assert!(
        out.chars().count() <= HELP_MAX,
        "--help is {} characters (max {HELP_MAX})",
        out.chars().count()
    );
    assert!(
        out.lines().count() <= 48,
        "--help is {} lines (max 48)",
        out.lines().count()
    );
    assert!(out.lines().all(|l| l.chars().count() <= 80), "80 columns");
    for (op, _, _) in lumeo_xlsx::op_fields() {
        assert_eq!(
            out.split_whitespace().any(|w| w == op),
            !BLOCK_OPS.contains(&op),
            "op {op} in --help"
        );
    }
    for word in [
        "outline",
        "read",
        "find",
        "explain",
        "plan",
        "apply",
        "new",
        "schema",
        "--out",
        "--in-place",
        "--full",
        "table:Name",
        "pivots",
        "errors",
        "tables",
        "parts",
        "styles:Sheet",
        "part:NAME",
        "chart:N",
    ] {
        assert!(out.contains(word), "--help mentions {word}");
    }
    assert!(!out.split_whitespace().any(|w| w == "blocks"));
    // bench/agent-ab counts a tool output with "refusal": { as a refusal
    assert!(
        !out.contains("\"refusal\""),
        "--help must not look like a refusal"
    );
    // no arguments: the same screen
    let (_, bare) = run_in(dir.path(), false, "lumeo-xlsx");
    assert!(bare.contains("xlsx ops:"));
}
