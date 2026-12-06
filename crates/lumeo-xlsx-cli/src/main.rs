//! The command line (`lumeo-xlsx`; the name comes from
//! [`lumeo_core::program`]): inspect, plan and apply agent edits to Office files.
//!
//! Output is one line of JSON on stdout: by default the compact report built
//! in [`compact`], with `--full` the engine's complete report. Exit codes:
//! 0 success, 2 refusal (JSON `{"refusal": {...}}` on stdout, or a failed
//! verify), 1 I/O or usage error.

mod compact;
mod texts;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use compact::{Obj, J};
use lumeo_core::package::diff_parts;
use lumeo_core::{program, FixOption, Package, Refusal, RefusalKind};
use lumeo_office::{refusal_envelope, verify_failed_refusal, Limits};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Safely inspect and edit Office files for agents (xlsx, docx and pptx); create new xlsx workbooks and docx documents",
    after_help = "Exit codes: 0 ok, 2 refusal or failed verify (JSON on stdout), 1 I/O or usage error."
)]
struct Cli {
    /// Print the complete report (every item, part and check) instead of the
    /// compact one.
    #[arg(long, global = true)]
    full: bool,
    /// Indent the output of --full. Ignored without --full: the compact
    /// report is always one line.
    #[arg(long, global = true)]
    pretty: bool,
    /// Accepted and ignored: the output is always JSON.
    #[arg(long, global = true, hide = true)]
    json: bool,
    /// Open with no size limits (only for trusted, locally produced files).
    #[arg(long, global = true)]
    trusted: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Scope {
    Values,
    Formulas,
    Both,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::Values => "values",
            Scope::Formulas => "formulas",
            Scope::Both => "both",
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Intake only: is this a safe, readable package? (exit 0 or 2)
    Check { file: PathBuf },
    /// Token-budgeted map of the document (`--full` adds its revision).
    #[command(alias = "open", alias = "outlines")]
    Outline {
        file: PathBuf,
        #[arg(long, default_value_t = 2000)]
        budget: usize,
    },
    /// Read content at a target, paged.
    Read {
        file: PathBuf,
        /// e.g. Sheet1!A1:D9, Sheet1, table:Name, names, charts (see --help).
        target: Option<String>,
        /// Same as the TARGET argument.
        #[arg(long = "target", value_name = "TARGET")]
        target_flag: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Page size (0 = engine default).
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Search text/values and formulas.
    Find {
        file: PathBuf,
        query: Option<String>,
        /// Same as the QUERY argument.
        #[arg(long = "query", value_name = "QUERY")]
        query_flag: Option<String>,
        #[arg(long = "in", value_enum, default_value_t = Scope::Both)]
        scope: Scope,
        #[arg(long)]
        case_sensitive: bool,
        #[arg(long)]
        limit: Option<usize>,
        /// docx: search one story (body, header1, footnote:3, ...).
        #[arg(long)]
        story: Option<String>,
        /// docx: search one section (a heading's text or a paragraph id).
        #[arg(long)]
        section: Option<String>,
        /// docx: exact, or normalized (the default: case, spacing, dash and
        /// quote variants are ignored).
        #[arg(long = "match", value_name = "MODE")]
        match_mode: Option<String>,
        /// docx: current (default) or original (before the pending revisions).
        #[arg(long)]
        view: Option<String>,
        /// pptx: search one slide (s3, 3, or its title).
        #[arg(long)]
        slide: Option<String>,
        /// pptx: search one shape of that slide (its id, name, or notes).
        #[arg(long)]
        shape: Option<String>,
    },
    /// Dependencies / relationships of a target.
    Explain {
        file: PathBuf,
        target: Option<String>,
        /// Same as the TARGET argument.
        #[arg(long = "target", value_name = "TARGET")]
        target_flag: Option<String>,
    },
    /// Dry run of `apply`: print what the ops would change. Nothing is written.
    Plan {
        file: PathBuf,
        /// Ops: a JSON file, inline JSON, or '-' for stdin
        /// (an array, {"ops": [...]}, or one op).
        ops: Option<String>,
        /// Same as the OPS argument.
        #[arg(long = "ops", value_name = "OPS")]
        ops_flag: Option<String>,
        /// Refuse unless the file is at this revision (from `outline --full`).
        #[arg(long)]
        expect: Option<String>,
        /// Where `apply` would save (only used in the suggested command).
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Accepted so `plan` takes the arguments of `apply`; nothing is written.
        #[arg(long, alias = "inplace", conflicts_with = "out")]
        in_place: bool,
    },
    /// Commit ops, verify, then save to --out (or over the input with
    /// --in-place). Refuses to save a failing verify unless --force.
    Apply {
        file: PathBuf,
        /// Ops: a JSON file, inline JSON, or '-' for stdin.
        ops: Option<String>,
        /// Same as the OPS argument.
        #[arg(long = "ops", value_name = "OPS")]
        ops_flag: Option<String>,
        /// Save the edited copy here; the input file is not touched.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Overwrite the input file instead of writing a copy.
        #[arg(long, alias = "inplace", conflicts_with = "out")]
        in_place: bool,
        /// Refuse unless the file is at this revision (from `outline --full`).
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        no_verify: bool,
        /// Save even if verify fails.
        #[arg(long)]
        force: bool,
    },
    /// Run package and format checks.
    Verify { file: PathBuf },
    /// Part-level differences between two packages.
    Diff { a: PathBuf, b: PathBuf },
    /// Every op with its fields, one line each; `schema OP` (or `schema xlsx
    /// OP`) shows one op with an example and its rules.
    #[command(alias = "op_schema", alias = "op-schema", alias = "ops")]
    Schema {
        /// An extension (xlsx, docx, pptx), an existing file, or an op name.
        ext: Option<String>,
        /// Ops to show in detail (one or more, in one call).
        op: Vec<String>,
    },
    /// Create a new workbook (.xlsx) or document (.docx), optionally apply
    /// ops, verify, then save. Refuses to replace an existing file unless
    /// --overwrite. With --ops, nothing is written unless every op applies
    /// and verify passes.
    New {
        file: PathBuf,
        /// xlsx: sheet name, in order (repeat for more sheets). Default: Sheet1.
        #[arg(long = "sheet")]
        sheets: Vec<String>,
        /// Ops to apply to the new file: a JSON file, inline JSON, or '-' for stdin.
        ops: Option<String>,
        /// Same as the OPS argument.
        #[arg(long = "ops", value_name = "OPS")]
        ops_flag: Option<String>,
        /// Replace an existing file.
        #[arg(long)]
        overwrite: bool,
        /// Creation time for docProps/core.xml (UTC, e.g. 2026-11-20T09:30:00Z).
        #[arg(long)]
        created: Option<String>,
        #[arg(long)]
        no_verify: bool,
        /// Save even if verify fails.
        #[arg(long)]
        force: bool,
    },
}

/// What a command prints: the engine's complete JSON (`--full`) or the
/// compact report.
enum Doc {
    Full(Value),
    Compact(J),
}

impl Doc {
    /// Put the refusal first: it is what the reader must act on.
    fn with_refusal(self, refusal: Value) -> Doc {
        match self {
            Doc::Full(mut v) => {
                v["refusal"] = refusal;
                Doc::Full(v)
            }
            Doc::Compact(J::O(mut pairs)) => {
                pairs.insert(0, ("refusal".into(), J::V(refusal)));
                Doc::Compact(J::O(pairs))
            }
            Doc::Compact(other) => {
                let mut o = Obj::new();
                o.put("refusal", refusal).put("output", other);
                Doc::Compact(o.into())
            }
        }
    }

    fn print(&self, pretty: bool) {
        let out = match self {
            Doc::Full(v) if pretty => serde_json::to_string_pretty(v).expect("json serializes"),
            Doc::Full(v) => serde_json::to_string(v).expect("json serializes"),
            Doc::Compact(j) => j.line(),
        };
        println!("{}", visible_escapes(&out));
    }
}

/// Characters a reader cannot tell from an ordinary space, or cannot see at
/// all (a non-breaking space, the typographic spaces, zero-width characters,
/// a soft hyphen), written as `\uXXXX` escapes. The JSON value is the same;
/// a model reading the output can now see that "A\u00a0B" is not "A B" and
/// target or replace that character on purpose.
fn visible_escapes(json: &str) -> String {
    let hidden = |c: char| {
        matches!(
            c,
            '\u{00a0}'
                | '\u{00ad}'
                | '\u{2000}'..='\u{200f}'
                | '\u{2028}'..='\u{202f}'
                | '\u{205f}'..='\u{2064}'
                | '\u{feff}'
        )
    };
    if !json.chars().any(hidden) {
        return json.to_string();
    }
    let mut out = String::with_capacity(json.len() + 16);
    for c in json.chars() {
        if hidden(c) {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

enum Failure {
    /// Printed as {"refusal": ...}; exit 2 (or 1 for io_error).
    Refusal(Refusal, Option<Doc>),
    /// Plain I/O or usage problem; exit 1.
    Io(String),
}

impl From<Refusal> for Failure {
    fn from(r: Refusal) -> Self {
        Failure::Refusal(r, None)
    }
}

/// A value given either as the positional argument or as its `--flag` twin.
fn one_of(
    cmd: &str,
    what: &str,
    positional: &Option<String>,
    flag: &Option<String>,
    hint: &str,
) -> Result<String, Failure> {
    match (positional, flag) {
        (Some(a), Some(b)) if a != b => Err(Failure::Io(format!(
            "{cmd}: {what} was given twice ('{a}' and --{} '{b}'); give it once",
            what.to_ascii_lowercase()
        ))),
        (Some(a), _) | (None, Some(a)) => Ok(a.clone()),
        (None, None) => Err(Failure::Io(format!("{cmd} needs {what}. {hint}"))),
    }
}

/// A path or word as one shell argument.
fn sh_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./=:,+@%".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// `lumeo-xlsx apply FILE OPS` as the caller wrote it (inline or piped ops
/// are not repeated).
fn apply_command(file: &Path, ops_src: &str) -> String {
    let inline = ops_src == "-" || ops_src.trim_start().starts_with(['[', '{']);
    format!(
        "{} apply {} {}",
        program(),
        sh_quote(&file.display().to_string()),
        if inline {
            "OPS".to_string()
        } else {
            sh_quote(ops_src)
        }
    )
}

/// A stand-in output path with the input's extension (an .xlsm must not be
/// saved as .xlsx).
fn output_placeholder(file: &Path) -> String {
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or(texts::first_format());
    format!("OUTPUT.{ext}")
}

/// `apply` never picks the destination itself: overwriting the input by
/// default lost a user's file (bench/agent-ab AUDIT, failure A2).
fn no_destination(file: &Path, ops_src: &str) -> Refusal {
    let cmd = apply_command(file, ops_src);
    let out = output_placeholder(file);
    Refusal::new(
        RefusalKind::InvalidOp,
        "apply did not run and nothing was written: add --out PATH (save the edited copy there; the input stays untouched) or --in-place (overwrite the input)",
    )
    .at("apply")
    .with_option(FixOption::call(
        format!("Save the edited copy to a new file (put your path in place of {out})"),
        json!({"command": format!("{cmd} --out {out}")}),
    ))
    .with_option(FixOption::call(
        "Overwrite the input file",
        json!({"command": format!("{cmd} --in-place")}),
    ))
}

fn create_parent(path: &Path) -> Result<(), Failure> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() && !dir.exists() => std::fs::create_dir_all(dir)
            .map_err(|e| Failure::Io(format!("cannot create folder {}: {e}", dir.display()))),
        _ => Ok(()),
    }
}

fn read_ops(src: &str) -> Result<Vec<Value>, Failure> {
    let inline = src.trim_start();
    let text = if inline.starts_with('[') || inline.starts_with('{') {
        src.to_string()
    } else if src == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| Failure::Io(format!("cannot read ops from stdin: {e}")))?;
        s
    } else {
        std::fs::read_to_string(src)
            .map_err(|e| Failure::Io(format!("cannot read ops file {src}: {e}")))?
    };
    let v: Value = serde_json::from_str(&text).map_err(|e| {
        Refusal::new(
            RefusalKind::InvalidOp,
            format!("ops are not valid JSON: {e}"),
        )
        .at("ops")
    })?;
    match v {
        Value::Array(a) => Ok(a),
        Value::Object(mut m) => match m.remove("ops") {
            Some(Value::Array(a)) => Ok(a),
            Some(_) => Err(Refusal::new(RefusalKind::InvalidOp, "\"ops\" must be an array")
                .at("ops")
                .into()),
            None if m.contains_key("op") => Ok(vec![Value::Object(m)]),
            None => Err(Refusal::new(
                RefusalKind::InvalidOp,
                "expected an array of ops, {\"ops\": [...]}, or a single op object with an \"op\" field",
            )
            .at("ops")
            .into()),
        },
        _ => Err(Refusal::new(RefusalKind::InvalidOp, "ops must be a JSON array")
            .at("ops")
            .into()),
    }
}

fn open_pkg(path: &Path, limits: Limits) -> Result<Package, Failure> {
    Ok(Package::open_path_with(path, limits)?)
}

/// Part changes of `diff`, one line each.
fn diff_lines(changes: &Value) -> Vec<String> {
    changes
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            format!(
                "{} {} ({} -> {} bytes)",
                c["kind"].as_str().unwrap_or_default(),
                c["part"].as_str().unwrap_or_default(),
                c["bytes_before"],
                c["bytes_after"]
            )
        })
        .collect()
}

fn sheet_names(outline: &Value) -> Vec<String> {
    outline["sheets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["name"].as_str().or(s.as_str()).map(str::to_string))
        .collect()
}

/// The compact report of `apply` and `new`: where it was saved first, then
/// what changed, then verify.
fn saved_report(result: &Value) -> J {
    let mut o = match result.get("receipt") {
        Some(r) => compact::report(r, "changed"),
        None => Obj::new(),
    };
    let sheets = sheet_names(&result["outline"]);
    if !sheets.is_empty() {
        o.put_first("sheets", sheets);
    }
    let saved = result["saved"].get("saved").filter(|s| !s.is_null());
    o.put_first("saved", saved.unwrap_or(&Value::Null));
    match result.get("verify").filter(|v| !v.is_null()) {
        // not saved after a failing verify: the refusal carries the fix options
        Some(v) => o.put("verify", compact::verify_field(v, saved.is_none())),
        None => o.put("verify", "skipped (--no-verify)"),
    };
    o.into()
}

fn run(cli: &Cli) -> Result<(Doc, bool), Failure> {
    let limits = if cli.trusted {
        Limits::trusted()
    } else {
        Limits::default()
    };
    let open = |p: &Path| lumeo_office::open(p, limits);
    let full = cli.full;
    // the complete JSON, or its compact form
    let doc = |v: Value, compact: &dyn Fn(&Value) -> J| {
        if full {
            Doc::Full(v)
        } else {
            Doc::Compact(compact(&v))
        }
    };
    Ok(match &cli.cmd {
        Cmd::Check { file } => {
            let v = lumeo_office::check(file, limits)?;
            let d = doc(v, &|v| {
                let mut o = Obj::new();
                o.put("ok", &v["ok"]).put("format", &v["format"]);
                o.into()
            });
            (d, true)
        }
        Cmd::Outline { file, budget } => {
            let s = open(file)?;
            let format = s.engine().format();
            let revision = s.revision();
            let outline = s.engine().outline(*budget)?;
            let d = if full {
                Doc::Full(json!({"format": format, "revision": revision, "outline": outline}))
            } else {
                Doc::Compact(compact::outline(format, &outline, *budget))
            };
            (d, true)
        }
        Cmd::Read {
            file,
            target,
            target_flag,
            offset,
            limit,
        } => {
            let target = one_of("read", "TARGET", target, target_flag, &texts::target_hint())?;
            let v = open(file)?.engine().read(&target, *offset, *limit)?;
            (doc(v, &compact::read), true)
        }
        Cmd::Find {
            file,
            query,
            query_flag,
            scope,
            case_sensitive,
            limit,
            story,
            section,
            match_mode,
            view,
            slide,
            shape,
        } => {
            let query = &one_of("find", "QUERY", query, query_flag, &texts::find_hint())?;
            let mut opts = json!({"in": scope.as_str()});
            if *case_sensitive {
                opts["case_sensitive"] = json!(true);
            }
            if let Some(l) = limit {
                opts["limit"] = json!(l);
            }
            for (key, value) in [
                ("story", story),
                ("section", section),
                ("match", match_mode),
                ("view", view),
                ("slide", slide),
                ("shape", shape),
            ] {
                if let Some(v) = value {
                    opts[key] = json!(v);
                }
            }
            let v = open(file)?.engine().find(query, &opts)?;
            (doc(v, &compact::find), true)
        }
        Cmd::Explain {
            file,
            target,
            target_flag,
        } => {
            let target = one_of(
                "explain",
                "TARGET",
                target,
                target_flag,
                &texts::target_hint(),
            )?;
            let v = open(file)?.engine().explain(&target)?;
            (doc(v, &compact::explain), true)
        }
        Cmd::Plan {
            file,
            ops,
            ops_flag,
            expect,
            out,
            in_place,
        } => {
            let ops_src = one_of("plan", "OPS", ops, ops_flag, &texts::ops_hint())?;
            let ops = read_ops(&ops_src)?;
            let s = open(file)?;
            if let Some(exp) = expect {
                if *exp != s.revision() {
                    return Err(Refusal::new(
                        RefusalKind::StaleTarget,
                        format!(
                            "the document is at revision {}, not {exp}; pass --expect {} (or leave --expect out)",
                            s.revision(),
                            s.revision()
                        ),
                    )
                    .with_option(FixOption::call(
                        "Re-read the outline and plan again",
                        json!({"tool": "outline"}),
                    ))
                    .into());
                }
            }
            let receipt = json!(s.plan(&ops)?);
            let d = doc(receipt, &|r| {
                // No revision here: the only one a plan could name is the
                // session's next one, which `apply --expect` would refuse.
                let mut o = compact::report(r, "would_change");
                let destination = match out {
                    _ if *in_place => "--in-place".to_string(),
                    Some(p) => format!("--out {}", sh_quote(&p.display().to_string())),
                    None => format!("--out {}", output_placeholder(file)),
                };
                o.put_first(
                    "dry_run",
                    format!(
                        "NOTHING WAS WRITTEN. To make this edit run: {} {destination}",
                        apply_command(file, &ops_src)
                    ),
                );
                o.into()
            });
            (d, true)
        }
        Cmd::Apply {
            file,
            ops,
            ops_flag,
            out,
            in_place,
            expect,
            no_verify,
            force,
        } => {
            let ops_src = one_of("apply", "OPS", ops, ops_flag, &texts::ops_hint())?;
            if out.is_none() && !*in_place {
                return Err(no_destination(file, &ops_src).into());
            }
            let ops = read_ops(&ops_src)?;
            let mut s = open(file)?;
            let receipt = lumeo_office::commit(&mut s, &ops, expect.as_deref())?;
            let verify = if *no_verify { None } else { Some(s.verify()?) };
            let mut result = json!({
                "receipt": receipt,
                "summary": receipt.summary(),
                "revision": s.revision(),
                "verify": verify,
                "saved": null,
            });
            if let Some(v) = &verify {
                if !v.passed && !*force {
                    return Err(Failure::Refusal(
                        verify_failed_refusal(v),
                        Some(doc(result, &saved_report)),
                    ));
                }
            }
            if let Some(o) = out {
                create_parent(o)?;
            }
            match s.save(out.as_deref()) {
                Ok(saved) => result["saved"] = saved,
                Err(r) => return Err(Failure::Refusal(r, Some(doc(result, &saved_report)))),
            }
            (doc(result, &saved_report), true)
        }
        Cmd::Verify { file } => {
            let v = open(file)?.verify()?;
            let passed = v.passed;
            (doc(json!(v), &compact::verify), passed)
        }
        Cmd::Diff { a, b } => {
            let pa = open_pkg(a, limits)?;
            let pb = open_pkg(b, limits)?;
            let changes = diff_parts(&pa, &pb)?;
            let content = lumeo_office::compare_content(&pa, &pb)?;
            let mut v = json!({
                "a": {"path": a.display().to_string(), "fingerprint": pa.source_fingerprint()},
                "b": {"path": b.display().to_string(), "fingerprint": pb.source_fingerprint()},
                "identical": changes.is_empty(),
                "changes": changes,
            });
            if let Some(c) = content {
                v["content"] = c;
            }
            let d = doc(v, &|v| {
                let mut o = Obj::new();
                o.put("identical", &v["identical"]);
                if !v["content"].is_null() {
                    o.put("content", &v["content"]);
                }
                let lines = diff_lines(&v["changes"]);
                if !lines.is_empty() {
                    o.put("changes", lines);
                }
                o.into()
            });
            (d, true)
        }
        Cmd::New {
            file,
            sheets,
            ops,
            ops_flag,
            overwrite,
            created,
            no_verify,
            force,
        } => {
            let ops = match (ops, ops_flag) {
                (None, None) => None,
                _ => Some(one_of("new", "OPS", ops, ops_flag, &texts::ops_hint())?),
            };
            let ops = &ops;
            let names: Vec<&str> = sheets.iter().map(|s| s.as_str()).collect();
            let opts = lumeo_office::CreateOptions {
                overwrite: *overwrite,
                created: created.clone(),
            };
            let ops = match ops {
                Some(src) => Some(read_ops(src)?),
                None => None,
            };
            let mut result = json!({"created": file.display().to_string()});
            let mut s = match &ops {
                // no ops: the blank file is written right away
                None => {
                    create_parent(file)?;
                    lumeo_office::create(file, "", &names, &opts)?
                }
                Some(_) => {
                    if file.exists() && !*overwrite {
                        // same refusal as create() without touching the file
                        return Err(lumeo_office::create(file, "", &names, &opts)
                            .err()
                            .unwrap_or_else(|| {
                                Refusal::new(RefusalKind::InvalidOp, "the file already exists")
                            })
                            .into());
                    }
                    let fmt = file
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or_default()
                        .to_string();
                    lumeo_office::create_in_memory(&fmt, &names, created.as_deref())?
                }
            };
            if let Some(ops) = &ops {
                let receipt = lumeo_office::commit(&mut s, ops, None)?;
                result["receipt"] = json!(receipt);
                result["summary"] = json!(receipt.summary());
            }
            let verify = if *no_verify { None } else { Some(s.verify()?) };
            result["verify"] = json!(verify);
            result["revision"] = json!(s.revision());
            if let Some(v) = &verify {
                if !v.passed && !*force {
                    return Err(Failure::Refusal(
                        verify_failed_refusal(v),
                        Some(doc(result, &saved_report)),
                    ));
                }
            }
            create_parent(file)?;
            match s.save(Some(file)) {
                Ok(saved) => result["saved"] = saved,
                Err(r) => return Err(Failure::Refusal(r, Some(doc(result, &saved_report)))),
            }
            result["outline"] = s.engine().outline(1000)?;
            (doc(result, &saved_report), true)
        }
        Cmd::Schema { ext, op } => {
            let schema_of = |what: &str| -> Result<Value, Refusal> {
                let p = Path::new(what);
                if p.is_file() {
                    Ok(open(p)?.engine().op_schema())
                } else {
                    lumeo_office::op_schema(what)
                }
            };
            // `schema`, `schema xlsx`, `schema FILE`, `schema OP`, `schema xlsx OP [OP ...]`,
            // `schema OP OP ...`
            let (schema, ops): (Value, Vec<String>) = match (ext.as_deref(), op.first()) {
                (None, _) => (schema_of(texts::first_format())?, vec![]),
                (Some(a), Some(_)) if schema_of(a).is_ok() => (schema_of(a)?, op.clone()),
                (Some(a), Some(_)) => {
                    // the first word is an op name too: the format whose engine has it
                    let mut all = vec![a.to_string()];
                    all.extend(op.iter().cloned());
                    let has = |fmt: &str| {
                        schema_of(fmt)
                            .ok()
                            .filter(|s| op_names(s).iter().any(|o| *o == all[0]))
                    };
                    match lumeo_office::FORMATS.iter().find_map(|f| has(f)) {
                        Some(s) => (s, all),
                        None => (schema_of(a)?, op.clone()),
                    }
                }
                (Some(a), None) => match schema_of(a) {
                    Ok(s) => (s, vec![]),
                    Err(not_a_format) => {
                        // an op name alone: the format whose engine has it
                        let has = |fmt: &str| {
                            schema_of(fmt)
                                .ok()
                                .filter(|s| op_names(s).iter().any(|o| o == a))
                        };
                        match lumeo_office::FORMATS.iter().find_map(|f| has(f)) {
                            Some(s) => (s, vec![a.to_string()]),
                            None => return Err(not_a_format.into()),
                        }
                    }
                },
            };
            #[cfg(feature = "xlsx")]
            let escapes = lumeo_xlsx::op_escape_flags();
            #[cfg(not(feature = "xlsx"))]
            let escapes: Vec<(&str, Vec<&str>)> = vec![];
            let all: Vec<compact::Fields> = match schema["format"].as_str() {
                #[cfg(feature = "xlsx")]
                Some("xlsx") => lumeo_xlsx::op_fields(),
                #[cfg(feature = "docx")]
                Some("docx") => lumeo_docx::op_fields(),
                #[cfg(feature = "pptx")]
                Some("pptx") => lumeo_pptx::op_fields(),
                _ => vec![],
            };
            let fields: &[compact::Fields] = &all;
            if ops.is_empty() {
                return Ok((doc(schema, &|s| compact::schema(s, fields)), true));
            }
            let mut shown = vec![];
            for op in &ops {
                match compact::schema_op(
                    &schema,
                    fields,
                    escapes
                        .iter()
                        .find(|(name, _)| name == op && schema["format"] == "xlsx")
                        .map_or(&[][..], |(_, flags)| flags),
                    op,
                ) {
                    Some(j) => shown.push(j),
                    None => {
                        return Err(Refusal::new(
                            RefusalKind::InvalidOp,
                            if matches!(
                                op.as_str(),
                                "new"
                                    | "outline"
                                    | "read"
                                    | "find"
                                    | "apply"
                                    | "plan"
                                    | "verify"
                                    | "check"
                                    | "diff"
                                    | "explain"
                                    | "schema"
                            ) {
                                format!(
                                "'{op}' is a command, not an op: see {} --help (e.g. {}). Ops: {}",
                                program(),
                                texts::command_example(),
                                op_names(&schema).join(", ")
                            )
                            } else {
                                format!("unknown op '{op}'. Ops: {}", op_names(&schema).join(", "))
                            },
                        )
                        .at("schema")
                        .into())
                    }
                }
            }
            if shown.len() == 1 {
                (Doc::Compact(shown.remove(0)), true)
            } else {
                (Doc::Compact(compact::J::A(shown)), true)
            }
        }
    })
}

fn op_names(schema: &Value) -> Vec<String> {
    schema["ops"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["op"].as_str().map(str::to_string))
        .collect()
}

/// The file a command works on, as the caller typed it.
fn file_arg(cmd: &Cmd) -> Option<&Path> {
    match cmd {
        Cmd::Check { file }
        | Cmd::Outline { file, .. }
        | Cmd::Read { file, .. }
        | Cmd::Find { file, .. }
        | Cmd::Explain { file, .. }
        | Cmd::Plan { file, .. }
        | Cmd::Apply { file, .. }
        | Cmd::Verify { file }
        | Cmd::New { file, .. } => Some(file),
        Cmd::Diff { a, .. } => Some(a),
        Cmd::Schema { .. } => None,
    }
}

/// What a tool-call fix option becomes on the command line.
enum AsCommand {
    /// The command to run instead.
    Run(String),
    /// There is no such thing here (`undo`: nothing was saved).
    Drop,
    /// Not a call this function knows: print it as it is.
    Keep,
}

/// The engine words a fix that is not a list of ops as a tool call, the way
/// an MCP client makes it: `{"tool": "read", "target": "pivots"}`. On the
/// command line that is `lumeo-xlsx read FILE pivots`.
fn call_as_command(call: &Value, file: &str) -> AsCommand {
    let text = |k: &str| call.get(k).and_then(Value::as_str);
    let number = |k: &str| call.get(k).and_then(Value::as_u64);
    let p = program();
    let mut cmd = match call.get("tool").and_then(Value::as_str) {
        Some(tool @ ("read" | "explain")) => match text("target") {
            Some(t) => format!("{p} {tool} {file} {}", sh_quote(t)),
            None => return AsCommand::Keep,
        },
        Some("outline") => format!("{p} outline {file}"),
        Some("schema") => {
            let mut cmd = format!("{p} schema");
            for part in [text("format"), text("op")].into_iter().flatten() {
                cmd.push(' ');
                cmd.push_str(&sh_quote(part));
            }
            return AsCommand::Run(cmd);
        }
        Some("find") => {
            let known = [
                "in",
                "case_sensitive",
                "limit",
                "story",
                "section",
                "match",
                "view",
                "slide",
                "shape",
            ];
            let options = call.get("options").and_then(Value::as_object);
            let plain = options.is_none_or(|o| o.keys().all(|k| known.contains(&k.as_str())));
            let (Some(q), true) = (text("query"), plain) else {
                return AsCommand::Keep;
            };
            let mut cmd = format!("{p} find {file} {}", sh_quote(q));
            if let Some(scope) = call["options"]["in"].as_str() {
                cmd.push_str(&format!(" --in {scope}"));
            }
            if call["options"]["case_sensitive"] == true {
                cmd.push_str(" --case-sensitive");
            }
            if let Some(n) = call["options"]["limit"].as_u64() {
                cmd.push_str(&format!(" --limit {n}"));
            }
            for key in ["story", "section", "match", "view", "slide", "shape"] {
                if let Some(v) = call["options"][key].as_str() {
                    cmd.push_str(&format!(" --{key} {}", sh_quote(v)));
                }
            }
            return AsCommand::Run(cmd);
        }
        Some("open") if call.get("limits").is_some() => {
            return AsCommand::Run("the same command with --trusted".into())
        }
        Some("open") => format!("{p} outline {}", sh_quote(text("path").unwrap_or(file))),
        Some("create") => {
            let mut cmd = format!("{p} new {}", sh_quote(text("path").unwrap_or(file)));
            for s in call["sheets"].as_array().into_iter().flatten() {
                cmd.push_str(&format!(
                    " --sheet {}",
                    sh_quote(s.as_str().unwrap_or_default())
                ));
            }
            if call["overwrite"] == true {
                cmd.push_str(" --overwrite");
            }
            return AsCommand::Run(cmd);
        }
        Some("save") => match text("path") {
            Some(p) => {
                return AsCommand::Run(format!("the same command with --out {}", sh_quote(p)))
            }
            None => return AsCommand::Keep,
        },
        Some("undo") => return AsCommand::Drop,
        _ => return AsCommand::Keep,
    };
    for (key, flag) in [
        ("offset", "--offset"),
        ("limit", "--limit"),
        ("budget", "--budget"),
    ] {
        if let Some(n) = number(key) {
            cmd.push_str(&format!(" {flag} {n}"));
        }
    }
    AsCommand::Run(cmd)
}

/// Fix options of a refusal as the caller of this binary can run them. The
/// refusal's own fields (kind, where, why, retryable, options) are untouched;
/// `--full` prints the engine's wording.
fn options_for_the_command_line(refusal: &mut Value, file: Option<&Path>) {
    let file = file
        .map(|f| sh_quote(&f.display().to_string()))
        .unwrap_or_else(|| "FILE".into());
    let Some(options) = refusal.get_mut("options").and_then(Value::as_array_mut) else {
        return;
    };
    options.retain_mut(|option| {
        let Some(call) = option.get("call").filter(|c| c.get("command").is_none()) else {
            return true;
        };
        match call_as_command(call, &file) {
            AsCommand::Run(cmd) => option["call"] = json!({"command": cmd}),
            AsCommand::Drop => return false,
            AsCommand::Keep => {}
        }
        true
    });
    if options.is_empty() {
        if let Some(map) = refusal.as_object_mut() {
            map.remove("options");
        }
    }
}

fn main() -> ExitCode {
    let matches = texts::adapt(Cli::command())
        .arg_required_else_help(true)
        .get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    let _ = cli.json; // accepted for agents that add it out of habit
    match run(&cli) {
        Ok((doc, ok)) => {
            doc.print(cli.pretty);
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(Failure::Refusal(r, context)) => {
            let mut refusal = refusal_envelope(&r)["refusal"].clone();
            if !cli.full {
                options_for_the_command_line(&mut refusal, file_arg(&cli.cmd));
            }
            context
                .unwrap_or(Doc::Full(json!({})))
                .with_refusal(refusal)
                .print(cli.pretty && cli.full);
            if r.kind == RefusalKind::IoError {
                ExitCode::from(1)
            } else {
                ExitCode::from(2)
            }
        }
        Err(Failure::Io(msg)) => {
            eprintln!("{}: {msg}", program());
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_of_this_build_is_valid() {
        let cmd = texts::adapt(Cli::command());
        assert_eq!(cmd.get_name(), program());
        cmd.debug_assert();
    }
}
