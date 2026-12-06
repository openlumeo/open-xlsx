//! Everything the command line prints about itself (help, usage hints, clap
//! argument help) for the formats this build has: one format with
//! `--no-default-features --features xlsx|docx|pptx`, all three by default.
//! The command name always comes from [`lumeo_core::program`].
//!
//! The default build (all three formats) prints exactly the texts it printed
//! before single-format builds existed; a build without one of the formats
//! leaves that format out.

use clap::Command;
use lumeo_core::program;
use lumeo_office::{and_list, CREATABLE, FORMATS};
use serde_json::Value;

#[cfg(not(any(feature = "xlsx", feature = "docx", feature = "pptx")))]
compile_error!("lumeo-cli needs at least one format feature: xlsx, docx or pptx");

const XLSX_TARGETS: &str = "Sheet1!A1:D9, 'Q3 Model'!B4, Sheet1 (whole sheet), table:Name, name:Name, styles:Sheet1!A1:D9, part:NAME, or a list: names, tables, validations, conditional_formats, charts, images, pivots, errors, parts";
const DOCX_TARGETS: &str = "body, p12, p3-p9, header1/p2, section:HEADING, t1, t1/r2/c1, or a list: comments, revisions, fields, controls, notes, links, images, tables, styles, numbering, protection, parts";
const PPTX_TARGETS: &str = "s3, s3/shape:7, s3/shape:7/p2, s3/shape:9/r2/c3, s3/notes, layout:NAME, master:1, a slide's title, or a list: slides, sections, layouts, masters, custom_shows, notes, charts, images, tables, parts";

fn has(format: &str) -> bool {
    FORMATS.contains(&format)
}

/// The format a command defaults to (`schema` with no argument, the example
/// output path): xlsx when it is built in.
pub fn first_format() -> &'static str {
    FORMATS[0]
}

/// One example op of a format, as inline JSON.
fn example_ops(format: &str, value: u32) -> String {
    match format {
        "docx" => {
            r#"[{"op":"replace_text","target":{"text":"old words"},"with":"new words"}]"#.into()
        }
        "pptx" => r#"[{"op":"set_text","target":"s1/shape:2","text":"New title"}]"#.into(),
        _ => format!(r#"[{{"op":"set","target":"Sheet1!B4","value":{value}}}]"#),
    }
}

/// The hint of a `read` or `explain` call without a TARGET.
pub fn target_hint() -> String {
    let segments: Vec<String> = FORMATS
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let targets = match *f {
                "xlsx" => XLSX_TARGETS,
                "docx" => DOCX_TARGETS,
                _ => PPTX_TARGETS,
            };
            if *f == "xlsx" || FORMATS.len() == 1 {
                targets.to_string()
            } else if i == 0 {
                format!("in a .{f}: {targets}")
            } else {
                format!("In a .{f}: {targets}")
            }
        })
        .collect();
    format!(
        "Usage: {} read FILE TARGET, where TARGET is e.g. {}",
        program(),
        segments.join(". ")
    )
}

/// The hint of an `apply`, `plan` or `new` call without OPS.
pub fn ops_hint() -> String {
    let p = program();
    let first = first_format();
    let mut s = format!(
        "Usage: {p} apply FILE OPS --out OUT.{first} (or plan FILE OPS), where OPS is a JSON file, inline JSON such as '{}', or - for stdin. ",
        example_ops(first, 1)
    );
    match &FORMATS[1..] {
        [] => s.push_str(&format!("Ops: {p} schema")),
        others => {
            let each: Vec<String> = others
                .iter()
                .map(|f| format!("of a .{f}: {p} schema {f}"))
                .collect();
            s.push_str("Ops ");
            s.push_str(&each.join("; "));
        }
    }
    s
}

/// The hint of a `find` call without a QUERY.
pub fn find_hint() -> String {
    format!("Usage: {} find FILE QUERY{}", program(), find_flags())
}

fn find_flags() -> String {
    if has("xlsx") {
        return " [--in values|formulas|both]".into();
    }
    let mut s = String::new();
    if has("docx") {
        s.push_str(
            " [--story S] [--section HEADING] [--match exact|normalized] [--view current|original]",
        );
    }
    if has("pptx") {
        s.push_str(" [--slide S] [--shape ID]");
    }
    s
}

/// An example of a command for the "is a command, not an op" refusal.
pub fn command_example() -> String {
    let p = program();
    if has("docx") {
        format!("{p} new FILE.docx OPS")
    } else if has("xlsx") {
        format!("{p} new FILE.xlsx OPS")
    } else {
        format!("{p} outline FILE")
    }
}

fn op_names(schema: &Value) -> Vec<String> {
    schema["ops"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o["op"].as_str().map(str::to_string))
        .collect()
}

/// Op names, wrapped at 78 columns.
fn wrapped(ops: &[String]) -> String {
    let mut lines: Vec<String> = vec![];
    let mut line = String::from(" ");
    for o in ops {
        if line.len() + o.len() + 1 > 78 {
            lines.push(std::mem::replace(&mut line, String::from(" ")));
        }
        line.push(' ');
        line.push_str(o);
    }
    lines.push(line);
    lines.join("\n")
}

/// One-screen cheat sheet shown by `--help`. The op names (and, for xlsx,
/// the optional read targets) come from the engines, so they always match.
pub fn help_text() -> String {
    let p = program();
    let schema_of = |f: &str| lumeo_office::op_schema(f).unwrap_or(Value::Null);
    let exts: Vec<String> = FORMATS.iter().map(|f| format!(".{f}")).collect();
    let mut s = format!(
        "{p}: read and edit {}. Prints one line of
compact JSON (--full: the complete report). Exit 0 ok; 2 refused: the JSON has
refusal.kind, .where, .why, .options (fixes to run as-is); 1 I/O or usage.

  outline FILE [--budget N]  map of the file
  read FILE TARGET [--limit N] [--offset N]
  find FILE QUERY{}
  explain FILE TARGET  {}
  apply FILE OPS --out OUT.{} | --in-place  edit, {}verify, save
  plan FILE OPS  dry run of apply: writes nothing
",
        and_list(&exts),
        if has("xlsx") {
            " [--in values|formulas|both]"
        } else {
            ""
        },
        if has("xlsx") {
            "what a cell depends on and feeds"
        } else {
            "what it depends on and what refers to it"
        },
        first_format(),
        if has("xlsx") { "recalculate, " } else { "" },
    );
    if !CREATABLE.is_empty() {
        let files: Vec<String> = CREATABLE.iter().map(|f| format!("FILE.{f}")).collect();
        s.push_str(&format!(
            "  new {}{} [OPS] [--overwrite]\n",
            files.join("|"),
            if has("xlsx") { " [--sheet NAME].." } else { "" }
        ));
    }
    s.push_str(&format!(
        "  schema [OP]  fields of every op; one op in detail
  verify FILE | check FILE | diff A B
OPS  a JSON file, inline JSON '{}'
     or - (stdin). All ops apply or none.
",
        example_ops(first_format(), 5)
    ));
    if has("xlsx") {
        let schema = schema_of("xlsx");
        let blocks = schema["targets"]["read_only"]
            .as_array()
            .is_some_and(|a| a.iter().any(|t| t == "blocks"));
        s.push_str(&format!(
            "TARGET  Sheet1!B4  'Q3 Model'!A1:D9  Sheet1  table:Name  name:Name  chart:N
     styles:Sheet[!A1:D9]  part:NAME  and lists (most take :Sheet): names
     tables validations conditional_formats charts images pivots errors parts{}
xlsx ops:
{}
",
            if blocks { " blocks" } else { "" },
            wrapped(&op_names(&schema))
        ));
    }
    if has("docx") {
        s.push_str(&format!(
            "docx  TARGET body p12 p3-p9 header1/p2 section:HEADING t1 t1/r2/c1 comments
     revisions fields notes links tables ..; find [--story S] [--match exact]
     [--view original]; ops (schema docx):
{}
",
            wrapped(&op_names(&schema_of("docx")))
        ));
    }
    if has("pptx") {
        s.push_str(&format!(
            "pptx  TARGET s3 s3/shape:7 s3/shape:9/r2/c3 s3/notes slides; find [--slide S]:
{}
",
            wrapped(&op_names(&schema_of("pptx")))
        ));
    }
    s.push_str("Flags: --full, --trusted (no size limits), --force.\n");
    s
}

/// The clap command with this build's name, and, in a build without all
/// three formats, argument help that names only the formats built in.
pub fn adapt(cmd: Command) -> Command {
    let cmd = cmd.name(program()).override_help(help_text());
    if FORMATS.len() == 3 {
        return cmd; // the texts written in main.rs
    }
    let creatable: Vec<&str> = CREATABLE
        .iter()
        .map(|f| match *f {
            "xlsx" => "workbooks (.xlsx)",
            _ => "documents (.docx)",
        })
        .collect();
    let about = match CREATABLE {
        [] => format!(
            "Safely inspect and edit Office files for agents ({})",
            and_list(FORMATS)
        ),
        _ => format!(
            "Safely inspect and edit Office files for agents ({}); create new {}",
            and_list(FORMATS),
            and_list(&creatable)
        ),
    };
    let new_about = match CREATABLE {
        [] => format!(
            "Not available: {} edits existing {} files and creates none",
            program(),
            and_list(FORMATS)
        ),
        _ => format!(
            "Create new {}, optionally apply ops, verify, then save. Refuses to replace an existing file unless --overwrite. With --ops, nothing is written unless every op applies and verify passes.",
            and_list(&creatable)
        ),
    };
    let target_help = match first_format() {
        "xlsx" => "e.g. Sheet1!A1:D9, Sheet1, table:Name, names, charts (see --help).",
        "docx" => "e.g. body, p12, t1/r2/c1, section:HEADING, comments (see --help).",
        _ => "e.g. s3, s3/shape:7, s3/notes, slides (see --help).",
    };
    let xlsx = has("xlsx");
    let docx = has("docx");
    let pptx = has("pptx");
    cmd.about(about)
        .mut_subcommand("new", |c| {
            c.about(new_about)
                .hide(CREATABLE.is_empty())
                .mut_arg("sheets", |a| a.hide(!xlsx))
        })
        .mut_subcommand("read", |c| c.mut_arg("target", |a| a.help(target_help)))
        .mut_subcommand("find", |c| {
            c.about(if xlsx {
                "Search text/values and formulas"
            } else {
                "Search the text"
            })
            .mut_arg("scope", |a| a.hide(!xlsx))
            .mut_arg("story", |a| a.hide(!docx))
            .mut_arg("section", |a| a.hide(!docx))
            // decks take --match too
            .mut_arg("match_mode", |a| a.hide(!docx && !pptx))
            .mut_arg("view", |a| a.hide(!docx))
            .mut_arg("slide", |a| a.hide(!pptx))
            .mut_arg("shape", |a| a.hide(!pptx))
        })
        .mut_subcommand("schema", |c| {
            c.mut_arg("ext", |a| {
                a.help(format!(
                    "An extension ({}), an existing file, or an op name.",
                    FORMATS.join(", ")
                ))
            })
            // mut_arg moves an argument to the end: put OP back after EXT
            .mut_arg("op", |a| a)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_name_only_the_formats_built_in() {
        let all = [
            target_hint(),
            ops_hint(),
            find_hint(),
            help_text(),
            command_example(),
        ]
        .join("\n");
        assert!(all.contains(program()));
        for f in ["xlsx", "docx", "pptx"] {
            let dotted = format!(".{f}");
            assert_eq!(all.contains(&dotted), has(f), "{f} in {all}");
        }
    }

    #[cfg(all(feature = "xlsx", feature = "docx", feature = "pptx"))]
    #[test]
    fn the_default_build_keeps_its_hints() {
        assert_eq!(
            ops_hint(),
            "Usage: lumeo-xlsx apply FILE OPS --out OUT.xlsx (or plan FILE OPS), where OPS is a JSON file, inline JSON such as '[{\"op\":\"set\",\"target\":\"Sheet1!B4\",\"value\":1}]', or - for stdin. Ops of a .docx: lumeo-xlsx schema docx; of a .pptx: lumeo-xlsx schema pptx"
                .replace("lumeo-xlsx", program())
        );
        assert!(target_hint().contains(". In a .docx: body, p12,"));
        assert!(target_hint().contains(". In a .pptx: s3, s3/shape:7,"));
    }
}
