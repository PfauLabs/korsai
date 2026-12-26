fn main() {
    let name: String = std::env::args().collect();
    println!("{}", app::App::new(&name).total());
}
