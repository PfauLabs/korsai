use std::path::Path;

fn main() {
    let val = core_lib::compute(macros::answer!());
    if let Err(err) = core_lib::cleanup_hint(Path::new(".")) {
        eprintln!("cleanup failed: {err}");
    }
    println!("{val}");
}
