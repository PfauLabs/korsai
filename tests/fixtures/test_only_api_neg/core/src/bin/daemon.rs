fn main() {
    let state = core_lib::model::State { level: 2 };
    println!("{}", core_lib::model::serve(&state) + core_lib::model::on_signal(&state));
}
