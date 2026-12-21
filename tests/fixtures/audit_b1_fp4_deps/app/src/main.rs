fn main() {
    let a = dep_in::shared(1);
    let b = dep_out::entry(2);
    let c = dep_macro::init(dep_macro::EnvFlags::ENABLED);
    let d = dep_clean::standalone(3);
    println!("{}", a + b + c + d);
}
