// ============================================================
// timeutil
// ============================================================
use std::{
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};
pub const DAY: i64 = 86400;
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
// TZif first block: freeze current UTC offset at startup. No historical or future DST changes.
fn zone(b: &[u8]) -> Option<i64> {
    let int = |i| Some(i32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let n = usize::try_from(int(32)?).ok()?;
    let mut kind = 0;
    let current = now();
    for i in 0..n {
        if i64::from(int(44 + i * 4)?) > current {
            break;
        }
        kind = *b.get(44 + n * 4 + i)? as usize;
    }
    Some(int(44 + n * 5 + kind * 6)? as i64)
}
pub fn offset() -> i64 {
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        std::fs::read("/etc/localtime")
            .ok()
            .and_then(|b| zone(&b))
            .unwrap_or(0)
    })
}
pub fn midnight(t: i64) -> i64 {
    t - (t + offset()).rem_euclid(DAY)
}
pub fn date(t: i64) -> String {
    civil((t + offset()).div_euclid(DAY))
}

// ============================================================
// Civil date conversion
// ============================================================
fn civil(days: i64) -> String {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let d = z.rem_euclid(146097);
    let y = (d - d / 1460 + d / 36524 - d / 146096) / 365;
    let doy = d - (365 * y + y / 4 - y / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn dates() {
    assert_eq!(civil(0), "1970-01-01");
    assert_eq!(civil(11016), "2000-02-29");
    assert_eq!(civil(-1), "1969-12-31")
}
