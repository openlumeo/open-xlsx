//! Print the data sections of FIDELITY.md: `certify` over every .xlsx in the
//! given directories, plus `recalc` values for cells with no cached value.
//!
//! cargo run -q -p lumeo-calc --example fidelity -- tests/corpus/paper-evals

use lumeo_calc::{certify, recalc, CalcValue};
use std::path::PathBuf;

fn show(v: &CalcValue) -> String {
    match v {
        CalcValue::Text(t) => format!("{t:?}"),
        other => other.to_string(),
    }
}

fn main() {
    let mut files: Vec<PathBuf> = vec![];
    for dir in std::env::args().skip(1) {
        let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("readable directory")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "xlsx"))
            .collect();
        v.sort();
        files.extend(v);
    }
    let (mut cells, mut with_cache, mut matched, mut diverged, mut no_cache, mut refused) =
        (0, 0, 0, 0, 0, 0);
    println!("| file | formula cells | with cached value | matched | diverged | no cached value | unsupported functions |");
    println!("|---|---:|---:|---:|---:|---:|---|");
    let mut details = String::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let bytes = std::fs::read(path).expect("readable file");
        match certify(&bytes) {
            Err(e) => {
                refused += 1;
                println!("| {name} | refused: {} | | | | | |", e.why);
            }
            Ok(r) => {
                let wc = r.formula_cells - r.no_cached_value.len();
                cells += r.formula_cells;
                with_cache += wc;
                matched += r.matched;
                diverged += r.diverged.len();
                no_cache += r.no_cached_value.len();
                let unsup: Vec<_> = r.unsupported_functions.iter().cloned().collect();
                println!(
                    "| {name} | {} | {wc} | {} | {} | {} | {} |",
                    r.formula_cells,
                    r.matched,
                    r.diverged.len(),
                    r.no_cached_value.len(),
                    if unsup.is_empty() {
                        "-".to_string()
                    } else {
                        unsup.join(", ")
                    }
                );
                if !r.diverged.is_empty() {
                    details.push_str(&format!("\n#### {name}: divergences\n\n| cell | cached | IronCalc |\n|---|---|---|\n"));
                    for d in &r.diverged {
                        details.push_str(&format!(
                            "| {} | {} | {} |\n",
                            d.cell,
                            show(&d.cached),
                            show(&d.computed)
                        ));
                    }
                }
                if !r.no_cached_value.is_empty() {
                    let calc = recalc(&bytes).expect("recalc after certify");
                    details.push_str(&format!(
                        "\n#### {name}: computed values for cells with no cached value\n\n| cell | IronCalc |\n|---|---|\n"
                    ));
                    for c in &r.no_cached_value {
                        details.push_str(&format!("| {c} | {} |\n", show(&calc.values[c])));
                    }
                }
                let calc = recalc(&bytes).expect("recalc after certify");
                if !calc.warnings.is_empty() {
                    details.push_str(&format!("\n#### {name}: warnings\n\n"));
                    for w in &calc.warnings {
                        details.push_str(&format!("- {w}\n"));
                    }
                }
            }
        }
    }
    println!(
        "| **total ({} files, {refused} refused)** | **{cells}** | **{with_cache}** | **{matched}** | **{diverged}** | **{no_cache}** | |",
        files.len()
    );
    if with_cache > 0 {
        println!(
            "\nMatch rate over cells with a cached value: {matched}/{with_cache} = {:.1}%",
            100.0 * matched as f64 / with_cache as f64
        );
    }
    println!("{details}");
}
