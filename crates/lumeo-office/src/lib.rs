//! lumeo-office: open an Office file as an agent editing [`Session`].
//!
//! ```no_run
//! use lumeo_office::{open, Limits};
//! let session = open("book.xlsx".as_ref(), Limits::default()).unwrap();
//! let outline = session.engine().outline(2000).unwrap();
//! println!("{} at {}", outline, session.revision());
//! ```
//!
//! Files are dispatched to a [`FormatEngine`] by extension through a small
//! registry ([`register_engine`]): xlsx by `lumeo-xlsx`, docx by `lumeo-docx`,
//! pptx by `lumeo-pptx`. A format whose engine is not built in (a cargo
//! feature turned off) is served by [`GenericEngine`], which can outline,
//! read, search and explain any OOXML package but refuses every edit op.

mod blank;
mod generic;
mod text;

pub use generic::GenericEngine;
pub use lumeo_core::{
    FormatEngine, Limits, Package, Receipt, Refusal, RefusalKind, Result, Session, VerifyReport,
};
pub use text::{strip_tags, TextScope};

use lumeo_core::FixOption;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{OnceLock, RwLock};

/// The formats this build has edit engines for, in a fixed order (cargo
/// features `xlsx`, `docx`, `pptx`; the default build has all three). Every
/// binding lists only these in its help, hints and tool descriptions.
pub const FORMATS: &[&str] = &[
    #[cfg(feature = "xlsx")]
    "xlsx",
    #[cfg(feature = "docx")]
    "docx",
    #[cfg(feature = "pptx")]
    "pptx",
];

/// The formats [`create`] can make in this build: xlsx workbooks and docx
/// documents, when their engines are built in (new decks are not supported).
pub const CREATABLE: &[&str] = &[
    #[cfg(feature = "xlsx")]
    "xlsx",
    #[cfg(feature = "docx")]
    "docx",
];

/// "a", "a and b", "a, b and c".
pub fn and_list<S: AsRef<str>>(items: &[S]) -> String {
    match items {
        [] => String::new(),
        [one] => one.as_ref().to_string(),
        [head @ .., last] => format!(
            "{} and {}",
            head.iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>()
                .join(", "),
            last.as_ref()
        ),
    }
}

/// Builds an engine for an opened package.
pub type EngineCtor = fn(Package) -> Result<Box<dyn FormatEngine>>;

fn registry() -> &'static RwLock<BTreeMap<String, EngineCtor>> {
    static REG: OnceLock<RwLock<BTreeMap<String, EngineCtor>>> = OnceLock::new();
    REG.get_or_init(|| {
        let mut m = BTreeMap::new();
        register_builtins(&mut m);
        RwLock::new(m)
    })
}

#[cfg(feature = "xlsx")]
pub mod recalc;

/// Commit ops and, for xlsx, fill the formula values the edit cleared with
/// IronCalc results. Use this instead of `Session::commit` in every binding.
pub fn commit(
    session: &mut Session,
    ops: &[Value],
    expect: Option<&str>,
) -> Result<lumeo_core::Receipt> {
    #[allow(unused_mut)]
    let mut receipt = session.commit(ops, expect)?;
    #[cfg(feature = "xlsx")]
    recalc::fill_after_commit(session, &mut receipt);
    Ok(receipt)
}

fn generic_xlsx(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    Ok(Box::new(GenericEngine::new(pkg, "xlsx")))
}
fn generic_docx(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    Ok(Box::new(GenericEngine::new(pkg, "docx")))
}
fn generic_pptx(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    Ok(Box::new(GenericEngine::new(pkg, "pptx")))
}

/// Built-in engines. Format engines replace the generic (read-only) engine
/// here as they land.
fn register_builtins(m: &mut BTreeMap<String, EngineCtor>) {
    for ext in ["xlsx", "xlsm"] {
        m.insert(ext.into(), generic_xlsx as EngineCtor);
    }
    for ext in ["docx", "docm"] {
        m.insert(ext.into(), generic_docx as EngineCtor);
    }
    for ext in ["pptx", "pptm"] {
        m.insert(ext.into(), generic_pptx as EngineCtor);
    }

    // ---- lumeo-xlsx wiring (cargo feature `xlsx`, off by default) ----------
    // Once crates/lumeo-xlsx is merged into this workspace:
    //   1. crates/lumeo-office/Cargo.toml: uncomment the `lumeo-xlsx` dependency
    //      and change the feature to `xlsx = ["dep:lumeo-xlsx"]`.
    //   2. Replace the body of `xlsx_engine` below with the commented line.
    //   3. (Optional) make it the default: `default = ["xlsx"]`.
    #[cfg(feature = "xlsx")]
    for ext in ["xlsx", "xlsm"] {
        m.insert(ext.into(), xlsx_engine as EngineCtor);
    }
    #[cfg(feature = "docx")]
    for ext in ["docx", "docm"] {
        m.insert(ext.into(), docx_engine as EngineCtor);
    }
    #[cfg(feature = "pptx")]
    for ext in ["pptx", "pptm"] {
        m.insert(ext.into(), pptx_engine as EngineCtor);
    }
}

/// The PowerPoint engine (crates/lumeo-pptx).
#[cfg(feature = "pptx")]
fn pptx_engine(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    Ok(Box::new(lumeo_pptx::PptxEngine::from_package(pkg)?))
}

/// The Word engine (crates/lumeo-docx).
#[cfg(feature = "docx")]
fn docx_engine(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    Ok(Box::new(lumeo_docx::DocxEngine::from_package(pkg)?))
}

/// The xlsx engine, with IronCalc attached so reads can show formula cells
/// the file has no saved value for.
#[cfg(feature = "xlsx")]
fn xlsx_engine(pkg: Package) -> Result<Box<dyn FormatEngine>> {
    let mut engine = lumeo_xlsx::XlsxEngine::from_package(pkg)?;
    engine.set_computer(recalc::computer());
    Ok(Box::new(engine))
}

/// Register (or replace) the engine used for files with extension `ext`
/// (case-insensitive, with or without the leading dot).
pub fn register_engine(ext: &str, ctor: EngineCtor) {
    let ext = normalize_ext(ext);
    registry()
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ext, ctor);
}

/// Extensions that currently have an engine.
pub fn registered_extensions() -> Vec<String> {
    registry()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect()
}

fn normalize_ext(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}

fn ctor_for(ext: &str) -> Option<EngineCtor> {
    registry()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&normalize_ext(ext))
        .copied()
}

/// Guess the format from the package itself (main part location), for bytes
/// without a trustworthy extension.
pub fn sniff_ext(pkg: &Package) -> Option<&'static str> {
    let rels = lumeo_core::rels::relationships(pkg, "").ok()?;
    let main = rels
        .iter()
        .find(|r| r.short_type() == "officeDocument")?
        .target_part
        .clone()?;
    let lower = main.to_ascii_lowercase();
    if lower.starts_with("xl/") {
        Some("xlsx")
    } else if lower.starts_with("word/") {
        Some("docx")
    } else if lower.starts_with("ppt/") {
        Some("pptx")
    } else {
        None
    }
}

/// Build the engine for an opened package. `ext` may be empty to sniff.
pub fn engine_for(pkg: Package, ext: &str) -> Result<Box<dyn FormatEngine>> {
    let ext = normalize_ext(ext);
    let ctor = match ctor_for(&ext) {
        Some(c) => c,
        None => {
            let sniffed = sniff_ext(&pkg);
            match sniffed.and_then(ctor_for) {
                Some(c) => c,
                None => {
                    return Err(Refusal::new(
                        RefusalKind::UnsupportedStructure,
                        format!(
                            "no engine for '{}' files; supported extensions: {}",
                            if ext.is_empty() {
                                "(none)"
                            } else {
                                ext.as_str()
                            },
                            registered_extensions().join(", ")
                        ),
                    ))
                }
            }
        }
    };
    ctor(pkg)
}

/// Open a file as an editing session. Intake enforces `limits`.
pub fn open(path: &Path, limits: Limits) -> Result<Session> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_string();
    let pkg = Package::open_path_with(path, limits)?;
    let engine = engine_for(pkg, &ext).map_err(|r| {
        if r.location.is_none() {
            r.at(path.display().to_string())
        } else {
            r
        }
    })?;
    Ok(Session::new(engine, Some(path.to_path_buf())))
}

/// Open in-memory bytes (default limits). `ext` picks the engine; pass "" to
/// detect it from the package. The session has no path: save needs one.
pub fn open_bytes(bytes: Vec<u8>, ext: &str) -> Result<Session> {
    open_bytes_with(bytes, ext, Limits::default())
}

pub fn open_bytes_with(bytes: Vec<u8>, ext: &str, limits: Limits) -> Result<Session> {
    let pkg = Package::open_bytes_with(bytes, limits)?;
    Ok(Session::new(engine_for(pkg, ext)?, None))
}

/// Options for [`create`].
#[derive(Debug, Clone, Default)]
pub struct CreateOptions {
    /// Replace an existing file at the path (default: refuse).
    pub overwrite: bool,
    /// Creation time for docProps/core.xml, UTC ISO 8601 such as
    /// `2026-11-20T09:30:00Z`. Default: no dates, so output is deterministic.
    pub created: Option<String>,
}

fn create_format(path: Option<&Path>, format: &str) -> Result<String> {
    let from_path = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(normalize_ext);
    let fmt = match (normalize_ext(format).as_str(), from_path.as_deref()) {
        ("", Some(e)) => e.to_string(),
        ("", None) => CREATABLE.first().unwrap_or(&"xlsx").to_string(),
        (f, Some(e)) if f != e => {
            return Err(Refusal::new(
                RefusalKind::InvalidOp,
                format!("the path ends in .{e} but the format is {f}; use a .{f} path"),
            )
            .at("path"))
        }
        (f, _) => f.to_string(),
    };
    if !CREATABLE.contains(&fmt.as_str()) {
        return Err(Refusal::new(
            RefusalKind::UnsupportedStructure,
            format!(
                "creating new '{fmt}' files is not supported; {}",
                creatable_note()
            ),
        )
        .at("format"));
    }
    Ok(fmt)
}

/// What can be created instead, for the refusal of an unsupported format.
fn creatable_note() -> String {
    let what: Vec<&str> = CREATABLE
        .iter()
        .map(|f| match *f {
            "xlsx" => "xlsx workbooks",
            _ => "docx documents",
        })
        .collect();
    let macro_ext: Vec<String> = CREATABLE.iter().map(|f| format!(".{}m", &f[..3])).collect();
    match CREATABLE {
        [] => format!(
            "this build edits existing {} files and creates none",
            and_list(FORMATS)
        ),
        [_] => format!(
            "{} can be created (macro-enabled {} needs a VBA project)",
            what[0], macro_ext[0]
        ),
        _ => format!(
            "{} can be created (macro-enabled {} need a VBA project)",
            and_list(&what),
            and_list(&macro_ext)
        ),
    }
}

/// A new, empty Word document in memory.
#[cfg(feature = "docx")]
fn create_docx(sheets: &[&str], created: Option<&str>) -> Result<Session> {
    if !sheets.is_empty() {
        return Err(Refusal::new(
            RefusalKind::InvalidOp,
            "sheets belong to workbooks; a new .docx document starts with one empty page",
        )
        .at("sheets"));
    }
    let bytes = blank::zip_parts(lumeo_docx::blank::parts(created)?)?;
    Ok(Session::new(
        docx_engine(Package::open_bytes(bytes)?)?,
        None,
    ))
}

/// A new, empty document in memory (no path yet; `save` needs one): an
/// "xlsx" workbook (`sheets` empty = one "Sheet1") or a "docx" document.
pub fn create_in_memory(format: &str, sheets: &[&str], created: Option<&str>) -> Result<Session> {
    let fmt = create_format(None, format)?;
    match fmt.as_str() {
        #[cfg(feature = "docx")]
        "docx" => create_docx(sheets, created),
        #[cfg(feature = "xlsx")]
        "xlsx" => {
            let mut engine = lumeo_xlsx::XlsxEngine::new_blank_with(sheets, created)?;
            engine.set_computer(recalc::computer());
            Ok(Session::new(Box::new(engine), None))
        }
        // create_format only passes the formats in CREATABLE
        other => {
            let _ = (sheets, created);
            Err(Refusal::new(
                RefusalKind::Internal,
                format!("no blank '{other}' document in this build"),
            ))
        }
    }
}

/// Create a new, empty document at `path` and open it as a session. The file
/// is written right away. Refuses to replace an existing file unless
/// `opts.overwrite`. `format` may be "" to take it from the extension.
pub fn create(path: &Path, format: &str, sheets: &[&str], opts: &CreateOptions) -> Result<Session> {
    let fmt = create_format(Some(path), format)?;
    let shown = path.display().to_string();
    if path.exists() && !opts.overwrite {
        return Err(Refusal::new(
            RefusalKind::InvalidOp,
            format!("{shown} already exists; create never replaces a file unless overwrite is set"),
        )
        .at(shown.clone())
        .with_option(FixOption::call(
            "Open the existing file instead",
            json!({"tool": "open", "path": shown}),
        ))
        .with_option(FixOption::call(
            if fmt == "docx" {
                "Replace it with a new, empty document"
            } else {
                "Replace it with a new, empty workbook"
            },
            json!({"tool": "create", "path": shown, "overwrite": true}),
        )));
    }
    if path.is_dir() {
        return Err(
            Refusal::new(RefusalKind::IoError, format!("{shown} is a directory")).at(shown),
        );
    }
    let mut session = create_in_memory(&fmt, sheets, opts.created.as_deref())?;
    session.save(Some(path))?;
    Ok(session)
}

/// Intake: open the file exactly as [`open`] does (package limits, then the
/// format engine's own load), then build its outline, which parses every
/// part a read or an edit starts from (a Word engine loads its parts on
/// first use), and report what was found. So `check` refuses what `open` or
/// `outline` would refuse, with the same refusal.
pub fn check(path: &Path, limits: Limits) -> Result<Value> {
    let session = open(path, limits)?;
    let engine = session.engine();
    engine.outline(CHECK_OUTLINE_BUDGET)?;
    let pkg = engine.package();
    let infos = pkg.parts_info();
    Ok(json!({
        "ok": true,
        "path": path.display().to_string(),
        "format": engine.format(),
        "parts": infos.len(),
        "uncompressed_bytes": infos.iter().map(|i| i.size).sum::<u64>(),
        "fingerprint": pkg.source_fingerprint(),
    }))
}

/// The outline budget `check` uses: the CLI's default.
const CHECK_OUTLINE_BUDGET: usize = 2000;

/// What changed in the content of two packages, as a reviewer sees it, for
/// a format whose engine compares content: two decks (.pptx) are compared
/// slide by slide (see `lumeo_pptx::compare_decks`). None for other formats.
pub fn compare_content(before: &Package, after: &Package) -> Result<Option<Value>> {
    #[cfg(feature = "pptx")]
    if sniff_ext(before) == Some("pptx") && sniff_ext(after) == Some("pptx") {
        let a = lumeo_pptx::PptxEngine::from_package(before.clone())?;
        let b = lumeo_pptx::PptxEngine::from_package(after.clone())?;
        return Ok(Some(lumeo_pptx::compare_decks(&a, &b)?));
    }
    let _ = (before, after);
    Ok(None)
}

/// The Office format of an extension (`xlsm` is xlsx), if it is one.
fn office_format(ext: &str) -> Option<&'static str> {
    ["xlsx", "docx", "pptx"]
        .into_iter()
        .find(|f| ext == *f || (ext.len() == 4 && ext.ends_with('m') && f.starts_with(&ext[..3])))
}

/// Extensions with an op schema: the registered ones, less the Office
/// formats whose edit engine this build leaves out (their files still open
/// read-only, through [`GenericEngine`]).
fn schema_extensions() -> Vec<String> {
    registered_extensions()
        .into_iter()
        .filter(|e| office_format(e).is_none_or(|f| FORMATS.contains(&f)))
        .collect()
}

/// The op schema for an extension, taken from the engine registered for it
/// (instantiated over a minimal blank package of that format). An Office
/// format this build has no edit engine for is refused like an unknown one.
pub fn op_schema(ext: &str) -> Result<Value> {
    let ext = normalize_ext(ext);
    let served = schema_extensions();
    let ctor = ctor_for(&ext)
        .filter(|_| served.contains(&ext))
        .ok_or_else(|| {
            Refusal::new(
                RefusalKind::UnsupportedStructure,
                format!(
                    "no engine for '{ext}'; supported extensions: {}",
                    served.join(", ")
                ),
            )
        })?;
    let pkg = Package::open_bytes(blank::blank_package(&ext)?)?;
    Ok(ctor(pkg)?.op_schema())
}

/// Turn a refusal into the JSON envelope every binding prints: `{"refusal": {...}}`.
pub fn refusal_envelope(r: &Refusal) -> Value {
    json!({ "refusal": r.to_json() })
}

/// Build a refusal for "verify failed, so the result was not saved".
pub fn verify_failed_refusal(report: &VerifyReport) -> Refusal {
    let failing: Vec<&lumeo_core::Check> = report
        .checks
        .iter()
        .filter(|c| c.status == lumeo_core::CheckStatus::Fail)
        .collect();
    let kind = match failing.first().map(|c| c.name.as_str()) {
        Some("package.relationships") => RefusalKind::WouldBreakReferences,
        Some("package.xml_well_formed") => RefusalKind::InvalidXml,
        Some("package.content_types") => RefusalKind::MissingPart,
        Some("package.reopens") => RefusalKind::CorruptPart,
        _ => RefusalKind::UnsupportedStructure,
    };
    let names: Vec<&str> = failing.iter().map(|c| c.name.as_str()).collect();
    let mut r = Refusal::new(
        kind,
        format!(
            "verification failed ({}), so nothing was saved; fix the failing checks or undo the commit",
            names.join(", ")
        ),
    )
    .at("verify")
    .with_option(FixOption::call(
        "Undo the last commit",
        json!({"tool": "undo", "steps": 1}),
    ));
    for c in &failing {
        for o in &c.options {
            r = r.with_option(o.clone());
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_dispatch_and_override() {
        assert!(registered_extensions().contains(&"docx".to_string()));
        fn custom(pkg: Package) -> Result<Box<dyn FormatEngine>> {
            Ok(Box::new(GenericEngine::new(pkg, "custom")))
        }
        register_engine(".FOO", custom);
        let s = open_bytes(blank::blank_package("docx").unwrap(), "foo").unwrap();
        assert_eq!(s.engine().format(), "custom");
        // Unknown extension falls back to sniffing the package.
        let s = open_bytes(blank::blank_package("pptx").unwrap(), "bin").unwrap();
        assert_eq!(s.engine().format(), "pptx");
    }

    #[cfg(feature = "docx")]
    #[test]
    fn a_new_word_document_is_created_in_memory_and_on_disk() {
        let s = create_in_memory("docx", &[], None).unwrap();
        assert_eq!(s.engine().format(), "docx");
        assert_eq!(s.engine().op_schema()["editable"], true);
        assert!(s.verify().unwrap().passed);
        // the same bytes every time
        let bytes = || blank::zip_parts(lumeo_docx::blank::parts(None).unwrap()).unwrap();
        assert_eq!(bytes(), bytes());
        let refused = |r: Result<Session>| r.err().expect("refused");
        assert_eq!(
            refused(create_in_memory("docx", &["Data"], None)).kind,
            RefusalKind::InvalidOp
        );
        assert_eq!(
            refused(create_in_memory("docm", &[], None)).kind,
            RefusalKind::UnsupportedStructure
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memo.docx");
        let s = create(&path, "", &[], &CreateOptions::default()).unwrap();
        assert_eq!(s.engine().format(), "docx");
        let reopened = open(&path, Limits::default()).unwrap();
        assert!(reopened.verify().unwrap().passed);
        // a path and a format that disagree, and a file that is already there
        assert_eq!(
            refused(create(
                &dir.path().join("x.xlsx"),
                "docx",
                &[],
                &CreateOptions::default()
            ))
            .kind,
            RefusalKind::InvalidOp
        );
        let again = refused(create(&path, "", &[], &CreateOptions::default()));
        assert!(
            again.options[1].label.contains("empty document"),
            "{again:?}"
        );
    }

    #[test]
    fn op_schema_for_every_builtin() {
        for ext in ["xlsx", "docx", "pptx"] {
            match op_schema(ext) {
                Ok(s) => assert_eq!(s["format"], ext),
                // a format this build leaves out has no schema
                Err(r) => {
                    assert!(!FORMATS.contains(&ext), "{ext}: {r:?}");
                    assert_eq!(r.kind, RefusalKind::UnsupportedStructure);
                    let listed = r.why.split("supported extensions: ").nth(1).unwrap_or("");
                    assert!(!listed.contains(ext), "{}", r.why);
                }
            }
        }
        assert_eq!(
            FORMATS.is_empty(),
            op_schema("xlsx").is_err() && op_schema("docx").is_err() && op_schema("pptx").is_err()
        );
        assert_eq!(
            op_schema("txt").unwrap_err().kind,
            RefusalKind::UnsupportedStructure
        );
    }
}
