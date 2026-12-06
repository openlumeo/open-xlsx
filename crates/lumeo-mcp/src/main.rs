//! `lumeo-xlsx-mcp`: an MCP server over stdio that lets a model edit existing
//! Office files through lumeo-office sessions.
//!
//! A build with one format (`--no-default-features --features xlsx|docx|pptx`)
//! describes only that format; the default build serves all three.
//!
//! Every tool returns JSON text. Refusals come back as tool errors whose text
//! is `{"refusal": {kind, where, why, retryable, options}}`.

use lumeo_core::{FixOption, Refusal, RefusalKind, Session};
use lumeo_office::{and_list, refusal_envelope, Limits, CREATABLE, FORMATS};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler, ServiceExt};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const OPEN_OUTLINE_BUDGET: usize = 1500;
const DEFAULT_OUTLINE_BUDGET: usize = 2000;
const DEFAULT_READ_LIMIT: usize = 200;

#[cfg(not(any(feature = "xlsx", feature = "docx", feature = "pptx")))]
compile_error!("lumeo-xlsx-mcp needs at least one format feature: xlsx, docx or pptx");

fn has(format: &str) -> bool {
    FORMATS.contains(&format)
}

// The server instructions and the tool descriptions below are the whole guide
// for an MCP client: the editing loop, how to read a receipt and how to act on
// each refusal. (docs/SKILL.md teaches the command line only.) Each names only
// the formats this build has; with all three they are the texts the default
// build has always had.

fn instructions() -> String {
    let creates = if has("xlsx") {
        " and creates new xlsx workbooks (create)"
    } else if has("docx") {
        " and creates new docx documents (create)"
    } else {
        ""
    };
    let engines = if FORMATS.len() == 1 {
        format!("{} has an edit engine", FORMATS[0])
    } else {
        format!("{} have edit engines", and_list(FORMATS))
    };
    let mut s = format!(
        "Lumeo Office edits existing {} files safely{creates}. Use it whenever a task changes a user's Office file and everything else must stay intact (formulas, styles, charts, comments). Never edit raw XML, never regenerate the file from scratch, never write the file except through save. Loop: open {{path}}{} -> doc_id, revision and a small outline; outline / find / read / explain to locate exactly what to change and what depends on it; op_schema for this format's op names; plan {{doc_id, ops}} (dry run); commit {{doc_id, ops, expect: <revision>}} (all ops or none; returns the new revision); verify (must pass before saving); save; undo if wrong. One logical change per commit, always with expect. Tell the user what the receipt says changed, including the items you did not request. A refused call is a tool error {{\"refusal\":{{kind,where,why,retryable,options}}}}: branch on kind, not on why; where points at the op (ops[2]), cell or part; options are fixes to run as they are ({{label, ops}}: pass ops to plan/commit; {{label, call}}: make that tool call). {engines}; a format without one is read-only (every op is refused with invalid_op, \"no edit engine\"): tell the user, do not work around it by editing XML.",
        FORMATS.join("/"),
        if CREATABLE.is_empty() { "" } else { " (or create)" },
    );
    if has("pptx") {
        s.push_str(" In a pptx, slides are s1, s2... in show order and a shape is s3/shape:ID (its PowerPoint id; read s3 lists them), its paragraphs s3/shape:ID/p2, a table cell s3/shape:ID/r2/c3, the speaker notes s3/notes.");
    }
    s
}

const OPEN_DESC: &str = "Open an existing Office file for editing. Returns doc_id (use it in every other tool), format, revision and a compact outline. Intake refusals (suspicious_compression_ratio, file_too_large, ...): open again with trusted_limits: true only if the user says the file is trusted.";

fn create_desc() -> String {
    if has("xlsx") {
        return "Create a new, empty .xlsx workbook on disk and open it. Returns doc_id, format, revision and outline, like open. Refuses to replace an existing file unless overwrite is true. Then build it with commit and save: set_range / set_formula for content, set_font {bold} for headers, set_number_format (presets currency, currency0, percent, integer, decimal2, date), set_column_width, freeze_panes, add_data_validation, add_chart, add_sheet / delete_sheet. Add only what was asked for; formula values are computed on commit.".into();
    }
    "Create a new, empty .docx document on disk and open it. Returns doc_id, format, revision and outline, like open. Refuses to replace an existing file unless overwrite is true. Then build it with commit and save (op_schema lists the ops: insert_paragraph, set_cell, insert_table_row, add_comment, ...). Add only what was asked for.".into()
}

const OUTLINE_DESC: &str = "Token-budgeted map of the document with stable targets, plus the current revision. Raise budget for more detail instead of guessing.";

fn read_desc() -> String {
    let mut s = String::from(
        "Read content at a target, paged with offset/limit; continue from next_offset.",
    );
    if has("xlsx") {
        s.push_str(" xlsx targets: Sheet1!A1:D9, 'Q3 Model'!B4, Sheet1 (whole sheet), table:Name, name:Name, and the lists \"names\", \"validations[:Sheet]\", \"conditional_formats[:Sheet]\" (each entry gives its applies_to / refers_to), \"charts[:Sheet]\" or \"chart:<n>\" (every series with its index, name, values / categories refs and cached points), \"images[:Sheet]\" (name, index, anchor cell, media part, shared), \"pivots[:Sheet]\" (name, range, source; edit the source, never the pivot's range), \"errors[:Sheet]\" (every error cell), \"tables\", \"styles:Sheet!A1:D9\" (formatting by range), \"parts\" and \"part:<name>\" (raw XML; offset/limit are characters). A formula cell whose value is not saved in the file is computed on read and marked computed: true; if it cannot be computed its value is null and uncomputed says why.");
    }
    // builds with xlsx have always left the docx targets to outline
    if has("docx") && !has("xlsx") {
        s.push_str(" docx targets: body, p12 (a paragraph), p3-p9, header1/p2, footnote:3, section:HEADING (a heading's section), t1 (a table), t1/r2/c1 (a cell), and the lists comments, revisions, fields, controls, notes, links, images, tables, styles, numbering, protection, parts.");
    }
    if has("pptx") {
        s.push_str(" pptx targets: s3 (a slide and its shapes with their ids), s3/shape:7 (paragraphs and runs), s3/shape:7/p2, s3/shape:9/r2/c3 (a table cell), s3/notes, layout:NAME, master:1, and the lists slides, sections, layouts, masters, custom_shows, notes, charts, images, tables, parts.");
    }
    s
}

const PLAN_DESC: &str = "Dry run: the receipt these ops would produce. Changes nothing. Same op format as commit. Read the receipt and check that nothing unexpected moves before you commit.";

fn commit_desc() -> String {
    let mut s = String::from("Apply ops all-or-nothing and return the receipt and the new revision. Pass expect=<revision from open/outline/commit> so a stale plan is refused instead of applied. Ops are JSON objects {\"id\"?: str, \"op\": str, ...params}; reusing an id skips that op (safe retries).");
    s.push_str(match FORMATS[0] {
        "xlsx" => " Example op (xlsx): {\"id\":\"q3-units\",\"op\":\"set\",\"target\":\"Sheet1!B5\",\"value\":1200}.",
        "docx" => " Example op (docx): {\"id\":\"fee\",\"op\":\"replace_text\",\"target\":{\"text\":\"$1,000\"},\"with\":\"$1,200\"}.",
        _ => " Example op (pptx): {\"id\":\"title\",\"op\":\"set_text\",\"target\":\"s1/shape:2\",\"text\":\"Q3 review\"}.",
    });
    s.push_str(" Op names differ per format: call op_schema first. Receipt: items[] = every changed thing {location, what, before, after, op (index), cause}; cause is requested (you asked), shifted (moved by a structural edit), repaired (a reference rewritten to keep pointing at the same thing), recalculated (formula value) or side_effect (review it, tell the user). parts[] = package parts changed; unexpected parts mean re-check your ops. skipped_duplicate_ops = ids already applied, not an error. warnings: read them; the last one names the new revision. Refusals: stale_target = the document moved on: read the outline again, plan again, commit with the new revision.");
    if has("xlsx") {
        s.push_str(" protected_content on a protected sheet: prefer the unlocked-cell option; take the acknowledge_protection: true option only when the user asked for that exact change (the sheet stays protected and the receipt warns); never try to remove the protection.");
        s.push_str(" xlsx, adding a row at the end of a block: insert_rows {before: <Total row>, grow_adjacent: true}, so ranges that end on the row above (names, validations, conditional formats, chart series, SUM(B5:B6)) grow too; without it they keep their size (Excel semantics) and a warning lists each one: plan again with grow_adjacent: true or fix them with set_defined_name, set_validation_range, set_conditional_format_range, chart_repoint. Same for insert_cols.");
    } else if has("docx") {
        s.push_str(" protected_content in a document with Restrict Editing: take the acknowledge_protection: true option only when the user asked for that exact change (the restriction stays and the receipt warns); never try to remove the protection.");
    }
    s
}

const VERIFY_DESC: &str = "Run package and format checks on the current state. It must pass before save; failing checks list locations and fix options.";

const SAVE_DESC: &str = "Save atomically to path (default: the opened file). Refuses to overwrite a file that changed on disk or is open in Office; options then offer a copy path. retryable: true (file_locked_by_office): wait, or take the save-as-copy option. file_changed_on_disk: someone else edited the file; do not force it, reopen or save a copy.";

fn op_schema_desc() -> String {
    let mut s = String::from("The ops this document's engine accepts (names, parameters, examples, notes). Call before writing ops.");
    if has("xlsx") {
        s.push_str(" xlsx notes worth knowing: set on name:X writes the named cells and never repoints the name (set_defined_name {name, refers_to, scope?} does); set_validation_range / set_conditional_format_range {sheet, from, to} take the rule's whole current applies_to as from; chart_repoint {chart, series, values?, categories?, name?} takes sheet-qualified one-row or one-column ranges and rewrites the cached points; replace_image {sheet, image: name | index | anchor cell, path | data} swaps one picture's bytes (PNG/JPEG/GIF) and keeps its box, copying a shared media part first.");
    }
    s
}

fn open_path_desc() -> String {
    let exts: Vec<String> = FORMATS.iter().map(|f| format!(".{f}")).collect();
    format!("Path to an existing {} file.", exts.join("/"))
}

fn create_path_desc() -> String {
    let what = if has("xlsx") { ".xlsx" } else { ".docx" };
    format!("Path of the new {what} file. Refused if it exists unless overwrite is true.")
}

fn read_target_desc() -> String {
    let mut s = String::from("What to read: a target from outline (for formats without an engine, a part name such as \"word/document.xml\").");
    if has("xlsx") {
        s.push_str(" xlsx also: \"names\", \"validations:<Sheet>\", \"conditional_formats:<Sheet>\", \"charts\", \"images\".");
    }
    s
}

fn find_options_desc() -> String {
    if has("xlsx") {
        return "Optional: {\"in\": \"values\"|\"formulas\"|\"both\", \"case_sensitive\": bool, \"limit\": int, \"part\": str}.".into();
    }
    let mut s = String::from("Optional: {\"case_sensitive\": bool, \"limit\": int");
    if has("docx") {
        s.push_str(", \"story\": str (body, header1, footnote:3), \"section\": heading text, \"match\": \"normalized\"|\"exact\", \"view\": \"current\"|\"original\"");
    }
    if has("pptx") {
        s.push_str(", \"slide\": \"s3\" or its title, \"shape\": id, name or \"notes\", \"match\": \"normalized\"|\"exact\"");
    }
    s.push_str("}.");
    s
}

#[derive(Deserialize, JsonSchema)]
struct OpenArgs {
    #[schemars(description = open_path_desc())]
    path: String,
    /// Lift size limits. Only for files the user trusts; default false.
    #[serde(default)]
    trusted_limits: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct CreateArgs {
    #[schemars(description = create_path_desc())]
    path: String,
    /// Sheet names in order. Default: ["Sheet1"].
    #[cfg(feature = "xlsx")]
    #[serde(default)]
    sheets: Option<Vec<String>>,
    /// Replace an existing file. Default false.
    #[serde(default)]
    overwrite: Option<bool>,
    /// Creation time for the document properties, UTC ISO 8601 (e.g. 2026-11-20T09:30:00Z). Default: none.
    #[serde(default)]
    created: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct DocArgs {
    /// Id returned by open.
    doc_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct OutlineArgs {
    /// Id returned by open.
    doc_id: String,
    /// Max size of the result in tokens (JSON chars / 4). Default 2000.
    #[serde(default)]
    budget: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadArgs {
    /// Id returned by open.
    doc_id: String,
    #[schemars(description = read_target_desc())]
    target: String,
    /// Start of the page (rows, items or characters, by format). Default 0.
    #[serde(default)]
    offset: Option<usize>,
    /// Page size. Default 200.
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct FindArgs {
    /// Id returned by open.
    doc_id: String,
    /// Text to search for.
    query: String,
    #[schemars(description = find_options_desc())]
    #[serde(default)]
    options: Option<Value>,
}

#[derive(Deserialize, JsonSchema)]
struct TargetArgs {
    /// Id returned by open.
    doc_id: String,
    /// Target to explain (cell, range, part name...). "/" = package root.
    target: String,
}

#[derive(Deserialize, JsonSchema)]
struct OpsArgs {
    /// Id returned by open.
    doc_id: String,
    /// Ops to apply, in order. Each is {"id"?: str, "op": str, ...params}.
    #[schemars(with = "Vec<serde_json::Map<String, Value>>")]
    ops: Vec<Value>,
}

#[derive(Deserialize, JsonSchema)]
struct CommitArgs {
    /// Id returned by open.
    doc_id: String,
    /// Ops to apply, in order. Each is {"id"?: str, "op": str, ...params}.
    #[schemars(with = "Vec<serde_json::Map<String, Value>>")]
    ops: Vec<Value>,
    /// Revision you planned against; the commit is refused if the document moved on.
    #[serde(default)]
    expect: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct UndoArgs {
    /// Id returned by open.
    doc_id: String,
    /// Number of commits to undo. Default 1.
    #[serde(default)]
    steps: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct SaveArgs {
    /// Id returned by open.
    doc_id: String,
    /// Destination. Default: overwrite the opened file (refused if it changed on disk or is open in Office).
    #[serde(default)]
    path: Option<String>,
}

#[derive(Clone)]
pub struct Lumeo {
    docs: Arc<Mutex<HashMap<String, Session>>>,
    next_id: Arc<AtomicU64>,
    tool_router: ToolRouter<Self>,
}

fn ok(v: Value) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::success(vec![ContentBlock::text(
        v.to_string(),
    )]))
}

fn refused(r: &Refusal) -> Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        refusal_envelope(r).to_string(),
    )]))
}

fn reply(r: lumeo_core::Result<Value>) -> Result<CallToolResult, McpError> {
    match r {
        Ok(v) => ok(v),
        Err(e) => refused(&e),
    }
}

impl Lumeo {
    pub fn new() -> Self {
        Self {
            docs: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            tool_router: Self::router(),
        }
    }

    /// The tools of this build: no `create` when no format of it can be created.
    fn router() -> ToolRouter<Self> {
        let mut router = Self::tool_router();
        if CREATABLE.is_empty() {
            router.remove_route("create");
        }
        router
    }

    /// Run `f` on the session for `doc_id`.
    fn with_doc<T>(
        &self,
        doc_id: &str,
        f: impl FnOnce(&mut Session) -> lumeo_core::Result<T>,
    ) -> lumeo_core::Result<T> {
        let mut docs = self.docs.lock().unwrap_or_else(|e| e.into_inner());
        match docs.get_mut(doc_id) {
            Some(s) => f(s),
            None => {
                let open: Vec<String> = docs.keys().cloned().collect();
                Err(Refusal::new(
                    RefusalKind::TargetNotFound,
                    format!(
                        "no open document with doc_id '{doc_id}'; open documents: [{}]",
                        open.join(", ")
                    ),
                )
                .at("doc_id")
                .with_option(FixOption::call(
                    "Open the file first",
                    json!({"tool": "open", "path": "<path to the file>"}),
                )))
            }
        }
    }
}

impl Lumeo {
    /// Store an opened session and return the open/create reply.
    fn register(
        &self,
        session: Session,
        path: &std::path::Path,
    ) -> Result<CallToolResult, McpError> {
        let outline = match session.engine().outline(OPEN_OUTLINE_BUDGET) {
            Ok(o) => o,
            Err(r) => return refused(&r),
        };
        let doc_id = format!("d{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let out = json!({
            "doc_id": doc_id,
            "format": session.engine().format(),
            "revision": session.revision(),
            "path": path.display().to_string(),
            "outline": outline,
        });
        self.docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(doc_id, session);
        ok(out)
    }
}

impl Default for Lumeo {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router(router = tool_router)]
impl Lumeo {
    #[tool(description = OPEN_DESC)]
    async fn open(&self, Parameters(a): Parameters<OpenArgs>) -> Result<CallToolResult, McpError> {
        let limits = if a.trusted_limits.unwrap_or(false) {
            Limits::trusted()
        } else {
            Limits::default()
        };
        let path = PathBuf::from(&a.path);
        let session = match lumeo_office::open(&path, limits) {
            Ok(s) => s,
            Err(r) => return refused(&r),
        };
        self.register(session, &path)
    }

    #[tool(description = create_desc())]
    async fn create(
        &self,
        Parameters(a): Parameters<CreateArgs>,
    ) -> Result<CallToolResult, McpError> {
        let path = PathBuf::from(&a.path);
        #[cfg(feature = "xlsx")]
        let names: Vec<&str> = a
            .sheets
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|s| s.as_str())
            .collect();
        #[cfg(not(feature = "xlsx"))]
        let names: Vec<&str> = vec![];
        let opts = lumeo_office::CreateOptions {
            overwrite: a.overwrite.unwrap_or(false),
            created: a.created.clone(),
        };
        let session = match lumeo_office::create(&path, "", &names, &opts) {
            Ok(s) => s,
            Err(r) => return refused(&r),
        };
        self.register(session, &path)
    }

    #[tool(description = OUTLINE_DESC)]
    async fn outline(
        &self,
        Parameters(a): Parameters<OutlineArgs>,
    ) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            let o = s
                .engine()
                .outline(a.budget.unwrap_or(DEFAULT_OUTLINE_BUDGET))?;
            Ok(json!({"revision": s.revision(), "outline": o}))
        }))
    }

    #[tool(description = read_desc())]
    async fn read(&self, Parameters(a): Parameters<ReadArgs>) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            s.engine().read(
                &a.target,
                a.offset.unwrap_or(0),
                a.limit.unwrap_or(DEFAULT_READ_LIMIT),
            )
        }))
    }

    #[tool(
        description = "Search the document's text (and formulas, for spreadsheets). Returns matches with location and snippet."
    )]
    async fn find(&self, Parameters(a): Parameters<FindArgs>) -> Result<CallToolResult, McpError> {
        let opts = a.options.unwrap_or(Value::Null);
        reply(self.with_doc(&a.doc_id, |s| s.engine().find(&a.query, &opts)))
    }

    #[tool(
        description = "Explain a target: what it depends on and what depends on it (references, relationships)."
    )]
    async fn explain(
        &self,
        Parameters(a): Parameters<TargetArgs>,
    ) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| s.engine().explain(&a.target)))
    }

    #[tool(description = PLAN_DESC)]
    async fn plan(&self, Parameters(a): Parameters<OpsArgs>) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            let r = s.plan(&a.ops)?;
            Ok(json!({"receipt": r, "summary": r.summary(), "revision": s.revision()}))
        }))
    }

    #[tool(description = commit_desc())]
    async fn commit(
        &self,
        Parameters(a): Parameters<CommitArgs>,
    ) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            let r = lumeo_office::commit(s, &a.ops, a.expect.as_deref())?;
            Ok(json!({"receipt": r, "summary": r.summary(), "revision": s.revision()}))
        }))
    }

    #[tool(description = VERIFY_DESC)]
    async fn verify(&self, Parameters(a): Parameters<DocArgs>) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| Ok(json!(s.verify()?))))
    }

    #[tool(description = "Undo the last N commits (default 1). Returns the restored revision.")]
    async fn undo(&self, Parameters(a): Parameters<UndoArgs>) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            Ok(json!({"revision": s.undo(a.steps.unwrap_or(1))?}))
        }))
    }

    #[tool(description = SAVE_DESC)]
    async fn save(&self, Parameters(a): Parameters<SaveArgs>) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| {
            s.save(a.path.as_deref().map(std::path::Path::new))
        }))
    }

    #[tool(description = "Close a document and forget its session. Unsaved commits are discarded.")]
    async fn close(&self, Parameters(a): Parameters<DocArgs>) -> Result<CallToolResult, McpError> {
        let removed = self
            .docs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&a.doc_id);
        match removed {
            Some(_) => ok(json!({"closed": a.doc_id})),
            None => reply(self.with_doc(&a.doc_id, |_| Ok(Value::Null))),
        }
    }

    #[tool(description = op_schema_desc())]
    async fn op_schema(
        &self,
        Parameters(a): Parameters<DocArgs>,
    ) -> Result<CallToolResult, McpError> {
        reply(self.with_doc(&a.doc_id, |s| Ok(s.engine().op_schema())))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Lumeo {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                lumeo_core::program(),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(instructions())
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("{} {}", env!("CARGO_BIN_NAME"), env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let service = Lumeo::new().serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
