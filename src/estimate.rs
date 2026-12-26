// ============================================================
// estimate
// ============================================================
use crate::timeutil::{date, DAY};
use serde_json::{json, Value};
pub fn calculate(
    now: i64,
    start: i64,
    capacity: Option<i64>,
    total: i64,
    tbw: Option<f64>,
    sums: [i64; 3],
) -> Value {
    let daily = [1, 7, 30].map(|days| ((now - start).max(1) as f64 / DAY as f64).min(days as f64));
    let avg: Vec<_> = sums
        .iter()
        .zip(daily)
        .map(|(sum, d)| *sum as f64 / d)
        .collect();
    let limit = tbw.map(|v| v * 1e12);
    let remaining = limit
        .map(|v| (v - total as f64).max(0.))
        .or_else(|| capacity.map(|c| c as f64 * 600.));
    let days = remaining.and_then(|r| {
        if r == 0. {
            Some(0.)
        } else if avg[1] > 0. {
            Some(r / avg[1])
        } else {
            None
        }
    });
    let eta = tbw.and(days).and_then(|v| {
        (v.ceil() as i64)
            .checked_mul(DAY)?
            .checked_add(now)
            .map(date)
    });
    json!({"average":avg,"days":days,"eta":eta,"tbw":tbw,"consumed":limit.map(|v|total as f64*100./v),"remaining":remaining,"short":now-start<7*DAY})
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn formulas() {
    for (tbw, expected) in [(Some(1.), 900.), (None, 600.)] {
        let e = calculate(
            30 * DAY,
            0,
            Some(1_000_000_000),
            100_000_000_000,
            tbw,
            [0, 7_000_000_000, 0],
        );
        assert_eq!(e["days"], expected);
        assert_eq!(e["eta"].is_null(), tbw.is_none());
    }
}

#[test]
fn zero_rate_and_exhausted_budget() {
    let no_rate = calculate(DAY, 0, None, 10, Some(1.), [0; 3]);
    assert!(no_rate["eta"].is_null());
    let spent = calculate(DAY, 0, None, 2_000_000_000_000, Some(1.), [0; 3]);
    assert_eq!(spent["days"], 0.);
    assert_eq!(spent["eta"], date(DAY));
}
