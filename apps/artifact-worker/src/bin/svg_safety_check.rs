use std::io::{self, Read};

use artifact_worker::svg_safety::inspect_svg;

fn main() {
    let mut svg = String::new();
    if let Err(error) = io::stdin().read_to_string(&mut svg) {
        eprintln!("failed to read SVG from stdin: {error}");
        std::process::exit(2);
    }

    let report = inspect_svg(&svg);
    match serde_json::to_string(&report) {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("failed to serialize SVG safety report: {error}");
            std::process::exit(2);
        }
    }

    if !report.is_clean() {
        std::process::exit(1);
    }
}
