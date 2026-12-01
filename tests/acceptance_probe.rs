//! Temporary acceptance probe used to verify PR review/explain/develop flows.

/// Computes the arithmetic mean of `samples`.
///
/// Returns `0` for an empty slice. The total is accumulated in `u128` so the
/// result is exact even when the sum of the samples would overflow `u64`.
pub fn average_percentage(samples: &[u64]) -> u64 {
    let len = samples.len();
    if len == 0 {
        return 0;
    }
    let total: u128 = samples.iter().map(|&sample| u128::from(sample)).sum();
    (total / len as u128) as u64
}

/// Computes the span from the first element to the last element.
///
/// Returns `0` for an empty or single-element slice. The subtraction saturates
/// instead of overflowing, so extreme endpoints yield a defined result.
pub fn window_span(values: &[i64]) -> i64 {
    match (values.first(), values.last()) {
        (Some(&first), Some(&last)) => last.saturating_sub(first),
        _ => 0,
    }
}

#[test]
fn acceptance_probe_happy_path() {
    assert_eq!(average_percentage(&[20, 40]), 30);
    assert_eq!(window_span(&[2, 10]), 8);
}

#[test]
fn average_percentage_handles_empty_slice() {
    // Regression: used to divide by zero and panic.
    assert_eq!(average_percentage(&[]), 0);
}

#[test]
fn average_percentage_handles_single_sample() {
    assert_eq!(average_percentage(&[7]), 7);
    assert_eq!(average_percentage(&[u64::MAX]), u64::MAX);
}

#[test]
fn average_percentage_does_not_overflow_on_large_samples() {
    // Regression: `iter().sum()` used to overflow (panic in debug, wrap in release).
    assert_eq!(average_percentage(&[u64::MAX, u64::MAX]), u64::MAX);
    assert_eq!(average_percentage(&[u64::MAX, 0]), u64::MAX / 2);
}

#[test]
fn window_span_handles_empty_slice() {
    // Regression: `values.len() - 1` used to underflow and panic.
    assert_eq!(window_span(&[]), 0);
}

#[test]
fn window_span_handles_single_element() {
    assert_eq!(window_span(&[42]), 0);
}

#[test]
fn window_span_handles_descending_values() {
    assert_eq!(window_span(&[10, 2]), -8);
}

#[test]
fn window_span_saturates_instead_of_overflowing() {
    // Regression: `last - first` used to overflow across the whole i64 range.
    assert_eq!(window_span(&[i64::MIN, i64::MAX]), i64::MAX);
    assert_eq!(window_span(&[i64::MAX, i64::MIN]), i64::MIN);
}
