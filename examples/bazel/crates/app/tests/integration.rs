#[test]
fn computes_cross_crate() {
    assert_eq!(core_lib::compute(10), 20);
}
