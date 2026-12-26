// ============================================================
// diskstats
// ============================================================
use std::collections::BTreeMap;
pub type Disks = BTreeMap<String, (u64, u64)>;
pub fn physical(s: &str) -> bool {
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    if let Some((a, b)) = s.strip_prefix("nvme").and_then(|v| v.split_once('n')) {
        return digits(a) && digits(b);
    }
    ["sd", "vd", "xvd"].iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_lowercase()))
    })
}
fn parse(s: &str) -> Disks {
    s.lines()
        .filter_map(|line| {
            let f: Vec<_> = line.split_whitespace().collect();
            let name = *f.get(2)?;
            if !physical(name) {
                return None;
            }
            Some((name.into(), (f.get(9)?.parse().ok()?, f[5].parse().ok()?)))
        })
        .collect()
}
pub fn scan() -> std::io::Result<Disks> {
    Ok(parse(&std::fs::read_to_string("/proc/diskstats")?))
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn devices() {
    let mut lines = String::new();
    for n in [
        "sdaa",
        "sda1",
        "nvme0n1",
        "nvme0n1p2",
        "dm-0",
        "loop0",
        "vda",
        "xvdb",
        "ram0",
    ] {
        lines += &format!("8 0 {n} 1 2 3 4 5 6 7 8\n");
    }
    let d = parse(&lines);
    assert_eq!(d.len(), 4);
    assert_eq!(d["nvme0n1"], (7, 3))
}
