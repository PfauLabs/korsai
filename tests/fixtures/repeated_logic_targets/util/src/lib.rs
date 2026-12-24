pub fn sum_even(items: &[u64]) -> u64 {
    let mut total = 0;
    for item in items {
        if item % 2 == 0 {
            total += item * 3 + 1;
        }
    }
    total
}
