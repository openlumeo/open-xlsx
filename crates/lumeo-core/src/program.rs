//! The command name shown to models and users.
//!
//! Every place that prints the command a reader should type (CLI help,
//! usage errors, read hints, refusal options that carry a CLI call, schema
//! notes, MCP instructions) takes it from [`program`]. Never write the name
//! literally anywhere else.
//!
//! It is a plain constant on purpose (not `option_env!`): the single-format
//! export (`lumeo-xlsx`, `lumeo-docx`, `lumeo-pptx`) rewrites the one line below,
//! so an exported repo builds with no environment variable to remember.

/// The command name. The export rewrites this line, and only this line, to
/// `pub const PROGRAM: &str = "lumeo-<fmt>";`.
pub const PROGRAM: &str = "lumeo-xlsx";

/// The command name: `lumeo-xlsx` in this repository.
pub const fn program() -> &'static str {
    PROGRAM
}
