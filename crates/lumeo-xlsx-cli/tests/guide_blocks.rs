//! The block features (from a finished experiment) stay in the binary, off
//! unless `LUMEO_BLOCKS=1`; the tests below keep that switch honest. The
//! default guide, docs/SKILL.md, is the one that tracks the CLI (guide.rs).

#![cfg(feature = "xlsx")]

mod guide_common;
use guide_common::*;

/// The block ops still do what the experiment's examples show, when enabled.
#[test]
fn block_op_examples_still_plan_when_enabled() {
    let sigs = engine_signatures(true);
    let used = run_examples("blocks_groups", &sigs, true);
    for op in BLOCK_OPS {
        assert!(used.contains_key(*op), "an example uses {op}");
    }
}

#[test]
fn help_lists_block_features_only_when_enabled() {
    let dir = tempfile::tempdir().unwrap();
    for blocks in [true, false] {
        let (code, out) = run_in(dir.path(), blocks, "lumeo-xlsx --help");
        assert_eq!(code, 0);
        assert!(
            out.lines().count() <= 48,
            "--help is {} lines (max 48)",
            out.lines().count()
        );
        for (op, _, _) in lumeo_xlsx::op_fields() {
            assert_eq!(
                out.split_whitespace().any(|w| w == op),
                blocks || !BLOCK_OPS.contains(&op),
                "op {op} in --help (blocks {blocks})"
            );
        }
        assert_eq!(out.split_whitespace().any(|w| w == "blocks"), blocks);
        let (_, schema) = run_in(dir.path(), blocks, "lumeo-xlsx schema");
        assert_eq!(
            schema.contains("add_row {block, values"),
            blocks,
            "{schema}"
        );
    }
}

/// One binary serves both: with `LUMEO_BLOCKS` unset nothing of the block
/// features is visible or usable; with `LUMEO_BLOCKS=1` the only difference
/// in what both share is the added block information.
#[test]
fn block_features_are_hidden_and_refused_unless_enabled() {
    use serde_json::Value;
    let dir = tempfile::tempdir().unwrap();
    for (name, fixture) in [
        ("rows.xlsx", "revenue-plan-row-insertion--revenue-plan.xlsx"),
        (
            "cols.xlsx",
            "forecast-quarter-column-insertion--quarterly-forecast.xlsx",
        ),
    ] {
        std::fs::copy(guide_common::fixture(fixture), dir.path().join(name)).unwrap();
    }
    let json = |blocks: bool, script: &str| -> (i32, Value) {
        let (code, out) = run_in(dir.path(), blocks, script);
        (
            code,
            serde_json::from_str(out.trim()).unwrap_or(Value::Null),
        )
    };
    let add = r#"[{"op":"add_row","block":"Revenue Plan!A5","values":["E",1,2]}]"#;
    std::fs::write(dir.path().join("add.json"), add).unwrap();

    // off: no listing, no target, no op, no schema entry
    for file in ["rows.xlsx", "cols.xlsx"] {
        for full in ["", " --full"] {
            let cmd = format!("lumeo-xlsx outline {file} --budget 6000{full}");
            let (code, off) = json(false, &cmd);
            assert_eq!(code, 0);
            let text = off.to_string();
            assert!(
                !text.contains("\"blocks\"") && !text.contains("\"ambiguous\""),
                "{text}"
            );
            // on: the same outline plus `blocks` / `ambiguous` per sheet, nothing else
            let (_, mut on) = json(true, &cmd);
            let sheets = if full.is_empty() {
                &mut on["sheets"]
            } else {
                &mut on["outline"]["sheets"]
            };
            let mut listed = 0;
            for s in sheets.as_array_mut().unwrap() {
                let o = s.as_object_mut().unwrap();
                listed += o.remove("blocks").is_some() as usize;
                o.remove("ambiguous");
            }
            assert!(listed >= 1, "{file} lists a block when enabled");
            assert_eq!(
                on, off,
                "{file}: the outlines differ only by the block listing"
            );
        }
    }
    let (code, v) = json(false, "lumeo-xlsx read rows.xlsx blocks");
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "target_not_found");
    let (code, v) = json(false, "lumeo-xlsx read rows.xlsx 'blocks:Revenue Plan'");
    assert_eq!(code, 2);
    assert!(
        !v["refusal"]["why"].as_str().unwrap().contains("blocks["),
        "{v}"
    );
    let (code, v) = json(false, "lumeo-xlsx plan rows.xlsx add.json");
    assert_eq!(code, 2);
    assert_eq!(v["refusal"]["kind"], "invalid_op");
    let why = v["refusal"]["why"].as_str().unwrap();
    assert!(
        why.starts_with("unknown op 'add_row'") && !why.contains("add_col"),
        "{why}"
    );
    for cmd in ["lumeo-xlsx schema", "lumeo-xlsx schema --full"] {
        let (_, schema) = json(false, cmd);
        let text = schema.to_string();
        assert!(
            !text.contains("add_row") && !text.contains("blocks"),
            "{cmd}"
        );
    }
    let (code, _) = json(false, "lumeo-xlsx schema add_row");
    assert_eq!(code, 2, "a hidden op has no schema page");
    // "0" is off as well
    let (code, out) = run_in(
        dir.path(),
        false,
        "LUMEO_BLOCKS=0 lumeo-xlsx plan rows.xlsx add.json",
    );
    assert_eq!(code, 2, "{out}");

    // on: all four are there
    let (code, v) = json(true, "lumeo-xlsx read rows.xlsx blocks");
    assert_eq!(code, 0);
    assert_eq!(v["blocks"][0]["data"], "A5:D6");
    let (code, v) = json(true, "lumeo-xlsx plan rows.xlsx add.json --full");
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["items"][0]["what"], "block_grown");
    let (_, schema) = json(true, "lumeo-xlsx schema --full");
    assert!(schema.to_string().contains("add_row") && schema.to_string().contains("\"blocks\""));
    let (code, v) = json(true, "lumeo-xlsx schema add_row");
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["required"], serde_json::json!(["block", "values"]));
    // a full apply recalculates the new formula and the grown totals
    let (code, v) = json(
        true,
        "lumeo-xlsx apply rows.xlsx add.json --out out/rows.xlsx --full",
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["verify"]["passed"], true);
    let items = v["receipt"]["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["location"] == "'Revenue Plan'!D7"
        && i["what"] == "cached_value"
        && i["after"] == 2));
    assert!(items.iter().any(|i| i["location"] == "'Revenue Plan'!D8"
        && i["cause"] == "recalculated"
        && i["after"] == 20502));
    // the compact report names the block op (bench/agent-ab/selftest.sh looks
    // for it), the formula it filled and the totals that grew
    let (code, out) = run_in(
        dir.path(),
        true,
        "lumeo-xlsx apply rows.xlsx add.json --out out/rows2.xlsx",
    );
    assert_eq!(code, 0, "{out}");
    for needle in [
        "\"block_grown\":1",
        "'Revenue Plan'!D7 =B7*C7",
        "'Revenue Plan'!D8 SUM(D5:D6) -> SUM(D5:D7)",
        "\"verify\":\"passed\"",
    ] {
        assert!(out.contains(needle), "{needle} in {out}");
    }
}
