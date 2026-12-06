# Vendored crates

## ironcalc 0.9.1 (MIT OR Apache-2.0, https://github.com/ironcalc/IronCalc)

Unmodified except: the 8 `println!` calls in `src/import/{worksheets,util,styles}.rs`
now use `eprintln!`. Reason: lumeo-xlsx-mcp speaks JSON-RPC over stdout, and any stray
print from the xlsx importer would corrupt the channel. Drop this patch once
upstream stops printing to stdout. License files are kept in this directory.

Provenance: the crates.io package ironcalc 0.9.1, built from upstream git commit eb9ca75bd99160c17902359d2d87225c4571c468 (path `xlsx`). The package's `Cargo.toml.orig`, `.cargo_vcs_info.json` and `.cargo-ok` are left out: Cargo refuses those reserved names when the crate is packaged inside a Python source distribution.
