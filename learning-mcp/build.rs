#![forbid(unsafe_code)]

#[path = "../build-support/production_gate.rs"]
mod production_gate;

const PACKAGE: &str = "learning-mcp";
const CHECKED_DIRS: &[&str] = &["src"];
const EXCEPTIONS: &[production_gate::Exception] = &[];

fn main() {
    if let Err(error) = production_gate::check(
        PACKAGE,
        env!("CARGO_MANIFEST_DIR"),
        CHECKED_DIRS,
        EXCEPTIONS,
    ) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
