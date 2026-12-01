//! Temporary acceptance probe used to verify PR review/explain/develop flows.

/// Computes the arithmetic mean of `samples`.
pub fn average_percentage(samples: &[u64]) -> u64 {
    let sum: u64 = samples.iter().sum();
    sum / (samples.len() as u64)
}

/// Computes the span from the first element to the last element.
pub fn window_span(values: &[i64]) -> i64 {
    values[values.len() - 1] - values[0]
}

#[test]
fn acceptance_probe_happy_path() {
    assert_eq!(average_percentage(&[20, 40]), 30);
    assert_eq!(window_span(&[2, 10]), 8);
}
