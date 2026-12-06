//! Python bindings: the `lumeo_xlsx._native` extension module.
//! The public API lives in `python/lumeo_xlsx/__init__.py`.
//!
//! The package name (`lumeo_xlsx`) is defined in pyproject.toml; build.rs
//! passes it here as `LUMEO_PY_PACKAGE` ([`PACKAGE`]) and checks the folder
//! and the `#[pyclass(module = ...)]` literal against it.

use lumeo_core::{Refusal, RefusalKind, Session};
use lumeo_office::Limits;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use pythonize::{depythonize, pythonize};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

#[cfg(not(any(feature = "xlsx", feature = "docx", feature = "pptx")))]
compile_error!("lumeo-py needs at least one format feature: xlsx, docx or pptx");

/// The Python package, from pyproject.toml's `module-name` (see build.rs).
const PACKAGE: &str = env!("LUMEO_PY_PACKAGE");

/// Raise `lumeo_xlsx.Refusal` carrying the refusal's fields.
fn refusal_err(py: Python<'_>, r: &Refusal) -> PyErr {
    let built = (|| -> PyResult<PyErr> {
        let data = pythonize(py, &r.to_json())?;
        let cls = py
            .import(format!("{PACKAGE}._refusal").as_str())?
            .getattr("Refusal")?;
        Ok(PyErr::from_value(cls.call1((data,))?))
    })();
    built.unwrap_or_else(|e| e)
}

fn to_py<T: Serialize>(py: Python<'_>, v: &T) -> PyResult<Py<PyAny>> {
    Ok(pythonize(py, v)?.unbind())
}

fn done<T: Serialize>(py: Python<'_>, r: lumeo_core::Result<T>) -> PyResult<Py<PyAny>> {
    match r {
        Ok(v) => to_py(py, &v),
        Err(e) => Err(refusal_err(py, &e)),
    }
}

fn ops_from(py: Python<'_>, ops: &Bound<'_, PyAny>) -> PyResult<Vec<Value>> {
    let v: Value = depythonize(ops)?;
    match v {
        Value::Array(a) => Ok(a),
        Value::Object(ref m) if m.contains_key("op") => Ok(vec![v]),
        _ => Err(refusal_err(
            py,
            &Refusal::new(
                RefusalKind::InvalidOp,
                "ops must be a list of op dicts like {\"op\": ..., ...}",
            )
            .at("ops"),
        )),
    }
}

/// An open document: an editing session with plan/commit/undo/verify/save.
#[pyclass(module = "lumeo_xlsx")]
struct Document {
    session: Session,
}

#[pymethods]
impl Document {
    /// Opaque revision token; pass it as `expect` to `commit`.
    #[getter]
    fn revision(&self) -> String {
        self.session.revision()
    }

    /// Format handled by this document's engine ("xlsx", "docx", "pptx").
    #[getter]
    fn format(&self) -> &'static str {
        self.session.engine().format()
    }

    /// Path the document was opened from (or last saved to).
    #[getter]
    fn path(&self) -> Option<String> {
        self.session.path().map(|p| p.display().to_string())
    }

    #[pyo3(signature = (budget=2000))]
    fn outline(&self, py: Python<'_>, budget: usize) -> PyResult<Py<PyAny>> {
        done(py, self.session.engine().outline(budget))
    }

    #[pyo3(signature = (target, offset=0, limit=200))]
    fn read(
        &self,
        py: Python<'_>,
        target: &str,
        offset: usize,
        limit: usize,
    ) -> PyResult<Py<PyAny>> {
        done(py, self.session.engine().read(target, offset, limit))
    }

    /// Search. Options: in_ (or **{"in": ...}) = "values"|"formulas"|"both",
    /// case_sensitive, limit, part. In a .docx: story, section, match
    /// ("normalized"|"exact"), view ("current"|"original"), limit. In a
    /// .pptx: slide ("s3", 3 or its title), shape (id, name or "notes"),
    /// match, limit.
    #[pyo3(signature = (query, **options))]
    fn find(
        &self,
        py: Python<'_>,
        query: &str,
        options: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Py<PyAny>> {
        let mut opts: Value = match options {
            Some(d) => depythonize(d.as_any())?,
            None => Value::Object(Default::default()),
        };
        if let Some(m) = opts.as_object_mut() {
            if let Some(v) = m.remove("in_") {
                m.insert("in".into(), v);
            }
        }
        done(py, self.session.engine().find(query, &opts))
    }

    fn explain(&self, py: Python<'_>, target: &str) -> PyResult<Py<PyAny>> {
        done(py, self.session.engine().explain(target))
    }

    /// Dry run: the receipt the ops would produce. Nothing changes.
    fn plan(&self, py: Python<'_>, ops: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let ops = ops_from(py, ops)?;
        done(py, self.session.plan(&ops))
    }

    /// Apply all ops or none; returns the receipt. `expect` must match `revision`.
    #[pyo3(signature = (ops, expect=None))]
    fn commit(
        &mut self,
        py: Python<'_>,
        ops: &Bound<'_, PyAny>,
        expect: Option<&str>,
    ) -> PyResult<Py<PyAny>> {
        let ops = ops_from(py, ops)?;
        done(py, lumeo_office::commit(&mut self.session, &ops, expect))
    }

    fn verify(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        done(py, self.session.verify())
    }

    /// Undo the last `steps` commits; returns the restored revision.
    #[pyo3(signature = (steps=1))]
    fn undo(&mut self, py: Python<'_>, steps: usize) -> PyResult<String> {
        self.session.undo(steps).map_err(|r| refusal_err(py, &r))
    }

    /// Save atomically (default: the opened path). Refuses to clobber a file
    /// that changed on disk or is open in Office.
    #[pyo3(signature = (path=None))]
    fn save(&mut self, py: Python<'_>, path: Option<PathBuf>) -> PyResult<Py<PyAny>> {
        done(py, self.session.save(path.as_deref()))
    }

    fn op_schema(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        to_py(py, &self.session.engine().op_schema())
    }

    fn __repr__(&self) -> String {
        format!(
            "<{PACKAGE}.Document {} {} at {}>",
            self.session.engine().format(),
            self.path().unwrap_or_else(|| "(in memory)".into()),
            self.session.revision()
        )
    }
}

/// Open an existing Office file. `trusted=True` lifts intake size limits.
#[pyfunction]
#[pyo3(signature = (path, trusted=false))]
fn open(py: Python<'_>, path: PathBuf, trusted: bool) -> PyResult<Document> {
    let limits = if trusted {
        Limits::trusted()
    } else {
        Limits::default()
    };
    lumeo_office::open(&path, limits)
        .map(|session| Document { session })
        .map_err(|r| refusal_err(py, &r))
}

#[cfg_attr(
    feature = "xlsx",
    doc = " Create a new, empty .xlsx workbook at `path` (written right away) and open
it. `sheets` defaults to [\"Sheet1\"]. Refuses to replace an existing file
unless `overwrite=True`. `created` is an optional UTC ISO 8601 time."
)]
#[cfg_attr(
    all(feature = "docx", not(feature = "xlsx")),
    doc = " Create a new, empty .docx document at `path` (written right away) and open
it. Refuses to replace an existing file unless `overwrite=True`. `created` is
an optional UTC ISO 8601 time."
)]
#[cfg_attr(
    not(any(feature = "xlsx", feature = "docx")),
    doc = " Not available in this build: it edits existing .pptx files and creates
none, so this always raises Refusal."
)]
#[pyfunction]
#[pyo3(signature = (path, sheets=None, overwrite=false, created=None))]
fn create(
    py: Python<'_>,
    path: PathBuf,
    sheets: Option<Vec<String>>,
    overwrite: bool,
    created: Option<String>,
) -> PyResult<Document> {
    let names: Vec<&str> = sheets
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|s| s.as_str())
        .collect();
    let opts = lumeo_office::CreateOptions { overwrite, created };
    lumeo_office::create(&path, "", &names, &opts)
        .map(|session| Document { session })
        .map_err(|r| refusal_err(py, &r))
}

#[pymodule]
#[pyo3(name = "_native")]
fn lumeo_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(open, m)?)?;
    m.add_function(wrap_pyfunction!(create, m)?)?;
    m.add_class::<Document>()?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    // the formats this build edits ("xlsx", "docx", "pptx" by default)
    m.add("FORMATS", lumeo_office::FORMATS.to_vec())?;
    Ok(())
}
