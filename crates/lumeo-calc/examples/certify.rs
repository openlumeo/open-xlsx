//! Print the certify report (JSON) for each xlsx path given on the command line.
//!
//! cargo run -p lumeo-calc --example certify -- tests/corpus/paper-evals/*.xlsx

fn main() {
    for path in std::env::args().skip(1) {
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{path}: {e}");
                continue;
            }
        };
        let out = match lumeo_calc::certify(&bytes) {
            Ok(r) => serde_json::json!({"file": path, "report": r}),
            Err(e) => serde_json::json!({"file": path, "refusal": e}),
        };
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    }
}
