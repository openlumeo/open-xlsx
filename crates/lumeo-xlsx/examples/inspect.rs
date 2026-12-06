//! Print the outline and verify results for workbooks:
//! `cargo run -p lumeo-xlsx --example inspect -- [--budget N] FILE.xlsx...`
use lumeo_core::{FormatEngine, Package};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut budget = 2000;
    if args.first().map(|a| a.as_str()) == Some("--budget") {
        budget = args[1].parse().expect("budget");
        args.drain(..2);
    }
    for path in args {
        println!("== {path}");
        let e = lumeo_xlsx::XlsxEngine::from_package(Package::open_path(&path).unwrap()).unwrap();
        println!(
            "{}",
            serde_json::to_string(&e.outline(budget).unwrap()).unwrap()
        );
        for c in e.verify().unwrap() {
            println!("{:?} {} {} {:?}", c.status, c.name, c.detail, c.locations);
        }
    }
}
