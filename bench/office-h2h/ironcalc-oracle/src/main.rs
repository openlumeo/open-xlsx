//! Print a JSON line per xlsx path: IronCalc's value for every formula cell
//! (full recalculation of the file as saved), plus lumeo-calc's warnings.
//! Reads files only; writes nothing.

fn main() {
    for path in std::env::args().skip(1) {
        let out = match std::fs::read(&path) {
            Err(e) => serde_json::json!({"file": path, "error": e.to_string()}),
            Ok(bytes) => match lumeo_calc::recalc(&bytes) {
                Ok(r) => serde_json::json!({
                    "file": path,
                    "values": r.values,
                    "warnings": r.warnings,
                    "unsupported_functions": r.unsupported_functions,
                }),
                Err(e) => serde_json::json!({"file": path, "refusal": e.why}),
            },
        };
        println!("{out}");
    }
}
