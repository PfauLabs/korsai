#[test]
fn boosts_a_sample() {
    let state = fixtures::sample_state();
    assert_eq!(core_lib::model::boosted(&state), 6);
}

#[test]
fn serves_a_sample() {
    let state = fixtures::sample_state();
    assert_eq!(core_lib::model::serve(&state) + core_lib::model::on_signal(&state), 9);
}
