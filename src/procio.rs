// ============================================================
// procio
// ============================================================
use std::{collections::HashMap, fs, path::Path};
pub type Totals = HashMap<(String, String), i64>;
pub type Snapshot = HashMap<(u32, u64), (String, String, i128, i64)>;
fn read(dir: &Path) -> Option<(u64, String, String, i128)> {
    let stat = fs::read_to_string(dir.join("stat")).ok()?;
    let (left, right) = stat.rsplit_once(')')?;
    let start = right.split_whitespace().nth(19)?.parse().ok()?;
    let name = left.split_once('(')?.1;
    let exe = fs::read_link(dir.join("exe")).ok()?;
    if exe.file_name()?.to_str()? == "perennis" || name == "perennis" {
        return None;
    }
    let io = fs::read_to_string(dir.join("io")).ok()?;
    let value = |key: &str| {
        io.lines()
            .find_map(|l| l.strip_prefix(key))?
            .trim()
            .parse::<i128>()
            .ok()
    };
    Some((
        start,
        name.into(),
        exe.to_string_lossy().into(),
        value("write_bytes:")? - value("cancelled_write_bytes:")?,
    ))
}
pub fn scan() -> std::io::Result<Snapshot> {
    // Linux /proc/<pid>/stat starttime is in ticks since boot. Assume USER_HZ=100.
    const USER_HZ: u64 = 100;
    let boot = fs::read_to_string("/proc/stat")?
        .lines()
        .find_map(|line| line.strip_prefix("btime "))
        .and_then(|v| v.trim().parse::<i64>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid btime"))?;
    let mut result = Snapshot::new();
    for entry in fs::read_dir("/proc")?.flatten() {
        if let Ok(pid) = entry.file_name().to_string_lossy().parse() {
            if let Some((start, name, exe, v)) = read(&entry.path()) {
                let started_at = boot + (start / USER_HZ) as i64;
                result.insert((pid, start), (name, exe, v, started_at));
            }
        }
    }
    Ok(result)
}
pub fn delta(old: &Snapshot, new: &Snapshot, last_poll: i64) -> Totals {
    let mut out = Totals::new();
    if old.is_empty() {
        return out;
    }
    for (id, (name, exe, v, started_at)) in new {
        let prev = match old.get(id) {
            Some((_, _, prev, _)) => *prev,
            None if *started_at >= last_poll => 0,
            None => continue,
        };
        if *v > prev {
            *out.entry((name.clone(), exe.clone())).or_default() += (v - prev) as i64;
        }
    }
    out
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn reuse_exit_cancel() {
    let snap = |v| Snapshot::from([((2, 3), ("a".into(), "b".into(), v, 9))]);
    assert!(delta(&snap(3), &snap(-2), 10).is_empty());
    assert!(delta(&snap(1), &Snapshot::new(), 10).is_empty());
    let mut n = snap(4);
    let item = n.remove(&(2, 3)).unwrap();
    n.insert((2, 4), item);
    assert!(delta(&snap(1), &n, 10).is_empty());
    assert_eq!(delta(&snap(-2), &snap(4), 10).values().sum::<i64>(), 6)
}

#[test]
fn first_seen_processes() {
    let entry = |v, start| ("a".into(), "b".into(), v, start);
    let old = Snapshot::from([((1, 10), entry(1, 8))]);
    let new = Snapshot::from([
        ((1, 300), entry(4, 10)), // reused PID at the polling boundary
        ((2, 400), entry(7, 11)),
        ((3, 200), entry(12, 9)), // missed earlier, already running
        ((4, 500), entry(-2, 12)),
    ]);
    assert!(delta(&Snapshot::new(), &new, 10).is_empty());
    assert_eq!(delta(&old, &new, 10).values().sum::<i64>(), 11);
}
