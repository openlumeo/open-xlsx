//! Helpers shared by guide.rs and guide_blocks.rs: extract and run what the
//! agent guide (docs/SKILL.md) teaches.
#![allow(dead_code)]

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const BLOCK_OPS: &[&str] = &["add_row", "add_col"];
const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0xFC, 0xCF, 0xC0, 0x50,
    0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The neutral workbook and the op examples behind the default guide (fixtures
/// of the finished blocks experiment, in tests/corpus/blocks).
pub fn experiment(name: &str) -> PathBuf {
    repo().join("tests/corpus/blocks").join(name)
}

pub fn fixture(name: &str) -> PathBuf {
    repo().join("tests/corpus/paper-evals").join(name)
}

/// The default agent guide: the command-line guide every user gets.
pub fn default_guide() -> String {
    // A checkout with CRLF line endings (git's autocrlf on Windows) reads the same as LF.
    std::fs::read_to_string(repo().join("docs/SKILL.md"))
        .unwrap()
        .replace("\r\n", "\n")
}

/// Fenced code blocks of one language, in order.
fn code_blocks(md: &str, lang: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur: Option<String> = None;
    for line in md.lines() {
        match &mut cur {
            None if line.trim() == format!("```{lang}") => cur = Some(String::new()),
            None => {}
            Some(_) if line.trim() == "```" => out.push(cur.take().unwrap()),
            Some(b) => {
                b.push_str(line);
                b.push('\n');
            }
        }
    }
    out
}

/// `lumeo-xlsx ...` lines of the guide's sh blocks, without trailing comments.
pub fn commands(md: &str) -> Vec<String> {
    code_blocks(md, "sh")
        .iter()
        .flat_map(|b| b.lines().map(str::to_string).collect::<Vec<_>>())
        .map(|l| match l.split_once("  # ") {
            Some((cmd, _)) => cmd.trim().to_string(),
            None => l.trim().to_string(),
        })
        .filter(|l| l.starts_with("lumeo-xlsx "))
        .collect()
}

/// Text between backticks, in order.
pub fn code_spans(md: &str) -> Vec<String> {
    md.lines()
        .flat_map(|line| {
            line.split('`')
                .enumerate()
                .filter(|(i, _)| i % 2 == 1)
                .map(|(_, s)| s.to_string())
                .collect::<Vec<_>>()
        })
        .collect()
}

pub type Signatures = BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)>;

/// Op signatures written as `` `name* / other {a, b?}` ``:
/// op -> (required, optional). `*` adds `acknowledge_protection?`.
pub fn signatures(md: &str) -> Signatures {
    let mut out = BTreeMap::new();
    for line in md.lines().filter(|l| l.starts_with("- `")) {
        for (i, span) in line.split('`').enumerate() {
            if i % 2 == 0 {
                continue; // outside backticks
            }
            let Some((names, rest)) = span.split_once(" {") else {
                continue;
            };
            let Some(fields) = rest.strip_suffix('}') else {
                continue;
            };
            if !names
                .chars()
                .all(|c| c.is_ascii_lowercase() || matches!(c, '_' | '*' | '/' | ' '))
            {
                continue;
            }
            for name in names.split('/') {
                let name = name.trim();
                let (name, ack) = match name.strip_suffix('*') {
                    Some(n) => (n, true),
                    None => (name, false),
                };
                let mut req = BTreeSet::new();
                let mut opt = BTreeSet::new();
                for f in fields.split(',') {
                    let f = f.trim();
                    match f.strip_suffix('?') {
                        Some(o) => opt.insert(o.to_string()),
                        None => req.insert(f.to_string()),
                    };
                }
                if ack {
                    opt.insert("acknowledge_protection".into());
                }
                let dup = out.insert(name.to_string(), (req, opt));
                assert!(dup.is_none(), "op {name} has two signatures in the guide");
            }
        }
    }
    out
}

/// The engine's own field lists, in the same shape as [`signatures`].
pub fn engine_signatures(blocks: bool) -> Signatures {
    lumeo_xlsx::op_fields()
        .into_iter()
        .filter(|(n, _, _)| blocks || !BLOCK_OPS.contains(n))
        .map(|(n, req, opt)| {
            (
                n.to_string(),
                (
                    req.iter().map(|s| s.to_string()).collect(),
                    opt.iter().map(|s| s.to_string()).collect(),
                ),
            )
        })
        .collect()
}

pub fn run_in(dir: &Path, blocks: bool, script: &str) -> (i32, String) {
    let bin = Path::new(env!("CARGO_BIN_EXE_lumeo-xlsx"));
    let path = format!(
        "{}:{}",
        bin.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(script).current_dir(dir).env("PATH", path);
    if blocks {
        cmd.env("LUMEO_BLOCKS", "1");
    } else {
        cmd.env_remove("LUMEO_BLOCKS");
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// `verify` of an `apply` / `new` report: "passed", or passed with warnings.
pub fn verify_passed(report: &Value) -> bool {
    report["verify"] == "passed" || report["verify"]["passed"] == true
}

/// Run the guide's commands in a scratch folder holding `book.xlsx` (the
/// neutral guide-book.xlsx, which shares nothing with a benchmark task) and
/// the guide's `ops.json`.
pub fn run_guide_commands(md: &str, blocks: bool) -> usize {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(experiment("guide-book.xlsx"), dir.path().join("book.xlsx")).unwrap();
    let before = std::fs::read(dir.path().join("book.xlsx")).unwrap();
    let json = code_blocks(md, "json");
    assert!(!json.is_empty(), "the guide shows an ops.json");
    std::fs::write(dir.path().join("ops.json"), &json[0]).unwrap();
    let cmds = commands(md);
    for c in &cmds {
        let (code, out) = run_in(dir.path(), blocks, c);
        assert_eq!(code, 0, "guide command failed: {c}\n{out}");
        assert_eq!(
            out.trim().lines().count(),
            1,
            "one line of JSON: {c}\n{out}"
        );
        let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
        assert!(v.is_object(), "guide command printed no JSON: {c}\n{out}");
        if c.contains(" apply ") || c.contains(" new ") {
            assert!(verify_passed(&v), "{c}\n{out}");
        }
    }
    // the documented outputs exist, in folders the commands created, and the
    // input is untouched
    assert!(dir.path().join("out/book.xlsx").is_file());
    assert!(dir.path().join("out/new.xlsx").is_file());
    assert_eq!(std::fs::read(dir.path().join("book.xlsx")).unwrap(), before);
    // ops quoted in backticks elsewhere in the guide also run
    for span in code_spans(md) {
        if span.starts_with("{\"op\":") {
            std::fs::write(dir.path().join("quoted.json"), &span).unwrap();
            let (code, out) = run_in(
                dir.path(),
                blocks,
                "lumeo-xlsx apply book.xlsx quoted.json --out out/quoted.xlsx",
            );
            assert_eq!(code, 0, "op quoted in the guide failed: {span}\n{out}");
            let v: Value = serde_json::from_str(out.trim()).unwrap_or(Value::Null);
            assert!(verify_passed(&v), "{span}\n{out}");
        }
    }
    cmds.len()
}

/// Run every example group of guide-examples.json (`key`: "groups" or
/// "blocks_groups") with `plan` and return, per op, the fields the examples
/// used. Each example may only use fields `sigs` lists.
pub fn run_examples(
    key: &str,
    sigs: &Signatures,
    blocks: bool,
) -> BTreeMap<String, BTreeSet<String>> {
    let examples: Value =
        serde_json::from_str(&std::fs::read_to_string(experiment("guide-examples.json")).unwrap())
            .unwrap();
    let mut used: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for g in examples[key].as_array().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(
            fixture(g["fixture"].as_str().unwrap()),
            dir.path().join("book.xlsx"),
        )
        .unwrap();
        std::fs::write(dir.path().join("logo.png"), PNG_1X1).unwrap();
        for op in g["ops"].as_array().unwrap() {
            let name = op["op"].as_str().unwrap();
            let (req, opt) = sigs
                .get(name)
                .unwrap_or_else(|| panic!("example op {name} has no signature"));
            for k in op.as_object().unwrap().keys().filter(|k| *k != "op") {
                assert!(
                    req.contains(k) || opt.contains(k),
                    "example for {name} uses field {k}, which its signature does not list"
                );
                used.entry(name.to_string()).or_default().insert(k.clone());
            }
        }
        std::fs::write(dir.path().join("ops.json"), g["ops"].to_string()).unwrap();
        let (code, out) = run_in(dir.path(), blocks, "lumeo-xlsx plan book.xlsx ops.json");
        assert_eq!(code, 0, "examples refused: {}\n{out}", g["ops"]);
    }
    used
}

/// The guide's signatures match the engine, and the examples exercise every
/// field of every signature.
pub fn check_ops(md: &str) {
    let sigs = signatures(md);
    let engine = engine_signatures(false);
    assert_eq!(
        sigs.keys().collect::<Vec<_>>(),
        engine.keys().collect::<Vec<_>>(),
        "the guide must list every op of the engine, and only those"
    );
    for (op, fields) in &engine {
        assert_eq!(&sigs[op], fields, "fields of {op} (required, optional)");
    }
    let used = run_examples("groups", &sigs, false);
    for (op, (req, opt)) in &sigs {
        let all: BTreeSet<String> = req.union(opt).cloned().collect();
        assert_eq!(
            used.get(op).cloned().unwrap_or_default(),
            all,
            "the examples for {op} must use every field of its signature"
        );
    }
}
