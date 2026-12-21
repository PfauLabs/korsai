use std::path::Path;

fn main() {
    println!("{}", sloppy_lib::active_helper(Path::new("Cargo.toml")));
}
