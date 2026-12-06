# Vendored crates

## ironcalc 0.9.1 (MIT OR Apache-2.0, https://github.com/ironcalc/IronCalc)

Unmodified except: the 8 `println!` calls in `src/import/{worksheets,util,styles}.rs`
now use `eprintln!`. Reason: open-xlsx-mcp speaks JSON-RPC over stdout, and any stray
print from the xlsx importer would corrupt the channel. Drop this patch once
upstream stops printing to stdout. License files are kept in this directory.
