use std::path::Path;

fn main() {
    let val = doubling::compute(macros::answer!());
    if let Err(err) = doubling::cleanup_hint(Path::new(".")) {
        eprintln!("cleanup failed: {err}");
    }
    println!("{}", labels::label(val));
}
