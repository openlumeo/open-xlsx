//! The Python package name is defined once, in pyproject.toml
//! (`module-name = "<package>._native"`). This script passes it to the crate
//! as `LUMEO_PY_PACKAGE` and checks the two places that cannot read it: the
//! `python/<package>/` folder and the `#[pyclass(module = "...")]` attribute
//! (a string literal by pyo3's rules). Renaming the package (the Lumeo Office
//! export names it `lumeo_xlsx`) is therefore: pyproject.toml, the folder,
//! that one attribute; the build refuses anything that disagrees.

use std::path::Path;

fn package_name(pyproject: &str) -> String {
    let line = pyproject
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("module-name"))
        .expect("pyproject.toml: [tool.maturin] module-name is missing");
    let value = line
        .split_once('=')
        .map(|(_, v)| v.trim().trim_matches('"'))
        .expect("pyproject.toml: module-name = \"<package>._native\"");
    value
        .strip_suffix("._native")
        .expect("pyproject.toml: module-name must end in ._native")
        .to_string()
}

fn main() {
    // Extension modules resolve Python symbols at import time
    // (macOS: `-undefined dynamic_lookup`); this lets the cdylib link in plain
    // `cargo build --workspace` runs, not only under maturin.
    pyo3_build_config::add_extension_module_link_args();

    // pyproject.toml sits next to this crate in the repository; in a source
    // distribution maturin moves it to the archive's root, so look upward too.
    let pyproject_path =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
            .ancestors()
            .map(|dir| dir.join("pyproject.toml"))
            .find(|p| {
                std::fs::read_to_string(p)
                    .map(|t| t.lines().any(|l| l.trim().starts_with("module-name")))
                    .unwrap_or(false)
            })
            .expect(
                "no pyproject.toml with [tool.maturin] module-name next to this crate or above it",
            );
    println!("cargo:rerun-if-changed={}", pyproject_path.display());
    println!("cargo:rerun-if-changed=src/lib.rs");
    let pyproject = std::fs::read_to_string(&pyproject_path).expect("read pyproject.toml");
    let package = package_name(&pyproject);
    // the Python sources are `python-source`, relative to pyproject.toml (it moves with it)
    let python_source = pyproject
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("python-source"))
        .and_then(|l| l.split_once('='))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .unwrap_or_else(|| "python".to_string());
    let init = pyproject_path
        .parent()
        .expect("pyproject.toml has a folder")
        .join(&python_source)
        .join(&package)
        .join("__init__.py");
    assert!(
        init.is_file(),
        "pyproject.toml names the Python package {package}, but {} is missing",
        init.display()
    );
    let lib = std::fs::read_to_string("src/lib.rs").expect("read src/lib.rs");
    let attribute = format!("#[pyclass(module = \"{package}\")]");
    assert!(
        lib.contains(&attribute),
        "src/lib.rs must declare Document with {attribute} (the package named in pyproject.toml)"
    );
    println!("cargo:rustc-env=LUMEO_PY_PACKAGE={package}");
}
