// ============================================================
// db
// ============================================================
use crate::{
    config::{Config, Settings},
    estimate, fio, procio,
    smart::Smart,
    timeutil::*,
    Result,
};
use rusqlite::{params, types::ValueRef, Connection, OpenFlags, Params};
use serde_json::{json, Value};
use std::fs;
fn connect(path: &str, read_only: bool) -> Result<Connection> {
    let db = if read_only {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .or_else(|_| Connection::open(path))?
    } else {
        Connection::open(path)?
    };
    db.execute_batch("PRAGMA busy_timeout=5000;")?;
    Ok(db)
}
pub fn open(path: &str) -> Result<Connection> {
    connect(path, false)
}
pub fn reader(c: &Config) -> Result<Connection> {
    if !std::path::Path::new(&c.db_path).is_file() {
        return Err(format!("Database missing: {}", c.db_path).into());
    }
    connect(&c.db_path, true)
}
pub fn init(path: &str) -> Result<Connection> {
    let db = open(path)?;
    db.execute_batch("PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS drives(serial TEXT PRIMARY KEY,device_name TEXT,model TEXT,capacity_bytes INTEGER,firmware TEXT,first_seen INTEGER,last_seen INTEGER);
CREATE TABLE IF NOT EXISTS drive_samples(ts INTEGER,serial TEXT,written_delta INTEGER,read_delta INTEGER,speedtest INTEGER DEFAULT 0);
CREATE INDEX IF NOT EXISTS drive_ts ON drive_samples(serial,ts);
CREATE TABLE IF NOT EXISTS drive_daily(date TEXT,serial TEXT,written_bytes INTEGER,read_bytes INTEGER,PRIMARY KEY(date,serial));
CREATE TABLE IF NOT EXISTS excluded_daily(date TEXT,serial TEXT,bytes INTEGER,PRIMARY KEY(date,serial));
CREATE TABLE IF NOT EXISTS process_samples(ts INTEGER,name TEXT,exe_path TEXT,written_delta INTEGER);
CREATE INDEX IF NOT EXISTS process_ts ON process_samples(ts);
CREATE TABLE IF NOT EXISTS process_daily(date TEXT,name TEXT,exe_path TEXT,written_bytes INTEGER,PRIMARY KEY(date,name,exe_path));
CREATE TABLE IF NOT EXISTS smart_snapshots(ts INTEGER,serial TEXT,exit_status INTEGER,json TEXT,temperature_c REAL,power_on_hours INTEGER,power_cycles INTEGER,percentage_used INTEGER,lifetime_written_bytes INTEGER,wear_percent REAL,smart_passed INTEGER);
CREATE INDEX IF NOT EXISTS smart_ts ON smart_snapshots(serial,ts);
CREATE TABLE IF NOT EXISTS speedtests(ts INTEGER,serial TEXT,directory TEXT,kind TEXT,bs INTEGER,size_bytes INTEGER,numjobs INTEGER,runtime_sec INTEGER,bw_bytes_sec INTEGER,iops REAL,is_write INTEGER,est_write_bytes INTEGER);")?;
    Ok(db)
}
pub fn snapshot(db: &Connection, t: i64, device: &str, s: &Smart) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO drives VALUES(?,?,?,?,?,?,?)
         ON CONFLICT(serial) DO UPDATE SET
             device_name=excluded.device_name, model=excluded.model,
             capacity_bytes=coalesce(excluded.capacity_bytes,drives.capacity_bytes),
             firmware=excluded.firmware, last_seen=excluded.last_seen",
        params![s.serial, device, s.model, s.capacity, s.firmware, t, t],
    )?;
    tx.execute(
        "INSERT INTO smart_snapshots VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        params![
            t,
            s.serial,
            s.status,
            s.json.to_string(),
            s.temperature,
            s.hours,
            s.cycles,
            s.used,
            s.total,
            s.wear,
            s.passed
        ],
    )?;
    tx.commit()?;
    Ok(())
}
pub fn samples(
    db: &Connection,
    t: i64,
    drives: &[(String, u64, u64, bool)],
    processes: procio::Totals,
) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    for (s, w, r, test) in drives {
        tx.execute(
            "INSERT INTO drive_samples VALUES(?,?,?,?,?)",
            params![t, s, w, r, test],
        )?;
        tx.execute(
            "UPDATE drives SET last_seen=? WHERE serial=?",
            params![t, s],
        )?;
    }
    for ((name, exe), w) in processes {
        tx.execute(
            "INSERT INTO process_samples VALUES(?,?,?,?)",
            params![t, name, exe, w],
        )?;
    }
    tx.commit()?;
    Ok(())
}
pub fn speed(
    db: &Connection,
    t: i64,
    serial: Option<&str>,
    j: &fio::Job,
    p: &fio::Plan,
    (bw, iops): (i64, f64),
) -> Result<()> {
    db.execute(
        "INSERT INTO speedtests VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            t,
            serial,
            j.directory,
            j.kind,
            p.bs,
            j.size_bytes,
            j.numjobs,
            j.runtime_sec,
            bw,
            iops,
            p.estimate > 0,
            p.estimate
        ],
    )?;
    Ok(())
}

// ============================================================
// Daily rollups and retention
// ============================================================
pub fn cleanup(db: &Connection, t: i64, c: &Settings) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let end = midnight(t);
    let cutoff = end - i64::from(c.raw_days) * DAY;
    // Only replace dates still represented by complete raw days.
    for (raw, daily, fields) in [
        (
            "drive_samples",
            "drive_daily",
            "serial,sum(written_delta),sum(read_delta)",
        ),
        (
            "drive_samples",
            "excluded_daily",
            "serial,sum(written_delta*speedtest)",
        ),
        (
            "process_samples",
            "process_daily",
            "name,exe_path,sum(written_delta)",
        ),
    ] {
        let day = "date(ts+?1,'unixepoch')";
        tx.execute(
            &format!("DELETE FROM {daily} WHERE date IN (SELECT {day} FROM {raw} WHERE ts<?2)"),
            [offset(), end],
        )?;
        let group = if raw == "process_samples" {
            "name,exe_path"
        } else {
            "serial"
        };
        tx.execute(&format!("INSERT INTO {daily} SELECT {day},{fields} FROM {raw} WHERE ts<?2 GROUP BY 1,{group}"),[offset(),end])?;
    }
    for table in ["drive_samples", "process_samples", "smart_snapshots"] {
        tx.execute(&format!("DELETE FROM {table} WHERE ts<?"), [cutoff])?;
    }
    tx.execute(
        "DELETE FROM process_daily WHERE date<?",
        [date(end - i64::from(c.process_days) * DAY)],
    )?;
    tx.commit()?;
    Ok(())
}

// ============================================================
// Read-only queries
// ============================================================
fn rows(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
    let mut cursor = stmt.query(args)?;
    let mut out = vec![];
    while let Some(row) = cursor.next()? {
        let mut v = json!({});
        for (i, key) in names.iter().enumerate() {
            v[key] = match row.get_ref(i)? {
                ValueRef::Integer(n) => json!(n),
                ValueRef::Real(n) => json!(n),
                ValueRef::Text(s) => json!(std::str::from_utf8(s)?),
                _ => Value::Null,
            };
        }
        out.push(v)
    }
    Ok(out)
}
pub fn history(db: &Connection) -> Result<Value> {
    Ok(json!(rows(
        db,
        "SELECT * FROM speedtests ORDER BY ts DESC",
        []
    )?))
}
pub fn processes(db: &Connection, t: i64, range: &str) -> Result<Value> {
    let start = match range {
        "today" => midnight(t),
        "24h" => t - DAY,
        "7d" => t - 7 * DAY,
        "30d" => t - 30 * DAY,
        _ => return Err("invalid range".into()),
    };
    let limit = if range == "today" { 5 } else { -1 };
    let result = rows(
        db,
        "SELECT name,exe_path,sum(w) AS bytes FROM (
             SELECT name,exe_path,written_delta w FROM process_samples WHERE ts>=?1
             UNION ALL
             SELECT name,exe_path,written_bytes FROM process_daily
             WHERE date>=?2 AND date<coalesce(
                 (SELECT date(min(ts)+?3,'unixepoch') FROM process_samples),?4
             )
         ) GROUP BY name,exe_path ORDER BY bytes DESC LIMIT ?5",
        params![start, date(start), offset(), date(t), limit],
    )?;
    Ok(Value::Array(result))
}
pub fn drives(db: &Connection, c: &Settings, serial: Option<&str>, t: i64) -> Result<Value> {
    let mut list = rows(
        db,
        "SELECT d.*, s.exit_status, s.temperature_c, s.power_on_hours, s.power_cycles,
                s.percentage_used, s.lifetime_written_bytes, s.wear_percent, s.smart_passed,
                CASE WHEN ?1 IS NOT NULL THEN s.json END AS json
         FROM drives d LEFT JOIN smart_snapshots s ON s.rowid=(
             SELECT rowid FROM smart_snapshots WHERE serial=d.serial
             ORDER BY ts DESC,rowid DESC LIMIT 1
         )
         WHERE ?1 IS NULL OR d.serial=?1 ORDER BY d.serial",
        [serial],
    )?;
    for d in &mut list {
        let id = d["serial"].as_str().unwrap().to_owned();
        let conf = c.drives.get(&id).cloned().unwrap_or_default();
        let first = d["first_seen"].as_i64().unwrap();
        let raw_start: i64 = db.query_row(
            "SELECT min(ts) FROM drive_samples WHERE serial=?",
            [&id],
            |r| Ok(r.get::<_, Option<i64>>(0)?.unwrap_or(t)),
        )?;
        let boundary = date(raw_start);
        let sum = |start: i64, exclude: bool| -> Result<i64> {
            // Whole-day pruning guarantees disjoint archived and raw ranges.
            Ok(db.query_row(
                "SELECT coalesce((
                     SELECT sum(written_delta) FROM drive_samples
                     WHERE serial=?1 AND ts>=?2 AND (?3=0 OR speedtest=0)
                 ),0) + coalesce((
                     SELECT sum(written_bytes-?3*coalesce(bytes,0))
                     FROM drive_daily LEFT JOIN excluded_daily USING(date,serial)
                     WHERE serial=?1 AND date>=?4 AND date<?5
                 ),0)",
                params![id, start, exclude, date(start), boundary],
                |r| r.get(0),
            )?)
        };
        let total = match d["lifetime_written_bytes"].as_i64() {
            Some(v) => v,
            None => sum(first, false)?,
        };
        d["total"] = json!(total);
        d["estimate"] = estimate::calculate(
            t,
            first,
            d["capacity_bytes"].as_i64(),
            total,
            conf.tbw,
            [
                sum(t - DAY, true)?,
                sum(t - 7 * DAY, true)?,
                sum(t - 30 * DAY, true)?,
            ],
        );
        d["name"] = if conf.name.is_empty() {
            d["model"].clone()
        } else {
            json!(conf.name)
        };
        d["excluded"] = json!(conf.excluded);
        d["warning"] = json!(
            d["temperature_c"]
                .as_f64()
                .is_some_and(|v| v >= conf.temperature.unwrap_or(c.temperature) as f64)
                || d["percentage_used"]
                    .as_f64()
                    .or(d["wear_percent"].as_f64())
                    .is_some_and(|v| v >= conf.wear.unwrap_or(c.wear) as f64)
                || d["smart_passed"] == 0
                || d["exit_status"] != 0
        );
        if serial.is_some() {
            d["json"] = serde_json::from_str(d["json"].as_str().unwrap_or("null"))?;
            let since = midnight(t) - 29 * DAY;
            d["daily"] = json!(rows(
                db,
                "SELECT date,written_bytes FROM drive_daily
                 WHERE serial=?1 AND date>=?2 AND date<?3
                 UNION ALL
                 SELECT date(ts+?4,'unixepoch') day,sum(written_delta)
                 FROM drive_samples WHERE serial=?1 AND ts>=?5 GROUP BY day ORDER BY 1 DESC",
                params![id, date(since), boundary, offset(), since],
            )?);
        } else {
            d.as_object_mut().unwrap().remove("json");
        }
    }
    if serial.is_some() {
        return list.pop().ok_or_else(|| "unknown serial".into());
    }
    Ok(json!(list))
}
pub fn info(db: &Connection, c: &Config) -> Result<Value> {
    let mut counts = json!({});
    for name in [
        "drives",
        "drive_samples",
        "drive_daily",
        "excluded_daily",
        "process_samples",
        "process_daily",
        "smart_snapshots",
        "speedtests",
    ] {
        let n: i64 = db.query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r.get(0))?;
        counts[name] = json!(n);
    }
    let last: Option<i64> = db.query_row("SELECT max(last_seen) FROM drives", [], |r| r.get(0))?;
    Ok(json!({"bytes":fs::metadata(&c.db_path)?.len(),"counts":counts,"last":last}))
}

// ============================================================
// CLI reports
// ============================================================
pub fn cli(command: &str, c: &Config) -> Result<()> {
    let db = reader(c)?;
    if command == "status" {
        let i = info(&db, c)?;
        let last = i["last"]
            .as_i64()
            .map(|t| {
                format!(
                    "{} {:02}:{:02}:{:02}",
                    date(t),
                    (t - midnight(t)) / 3600,
                    (t - midnight(t)) / 60 % 60,
                    t % 60
                )
            })
            .unwrap_or_else(|| "-".into());
        println!(
            "Drives: {}  Last collection: {last}  Database: {} bytes",
            i["counts"]["drives"], i["bytes"]
        );
        return Ok(());
    }
    let display = |v: &Value| match v {
        Value::Null => "-".to_string(),
        Value::String(s) => s.chars().filter(|c| !c.is_control()).collect(),
        Value::Number(n) if n.is_f64() => format!("{:.2}", n.as_f64().unwrap()),
        _ => v.to_string(),
    };
    for d in drives(&db, &c.settings, None, now())?.as_array().unwrap() {
        let e = &d["estimate"];
        if command == "drives" {
            println!(
                "{} {} capacity={} B written={} B wear={}",
                display(&d["serial"]),
                display(&d["model"]),
                display(&d["capacity_bytes"]),
                d["total"],
                d["percentage_used"]
                    .as_f64()
                    .or(d["wear_percent"].as_f64())
                    .map(|v| format!("{v}%"))
                    .unwrap_or_else(|| "-".into())
            )
        } else {
            println!(
                "{} 7d={} B/day days={} ETA={} ({})",
                display(&d["serial"]),
                display(&e["average"][1]),
                display(&e["days"]),
                display(&e["eta"]),
                if e["tbw"].is_null() {
                    "capacity × 600 assumption"
                } else {
                    "TBW"
                }
            )
        }
    }
    Ok(())
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn retention() -> Result<()> {
    let db = init(":memory:")?;
    let mut c = Config::default().settings;
    c.raw_days = 1;
    let t = midnight(now());
    snapshot(
        &db,
        t - 3 * DAY,
        "sda",
        &crate::smart::parse("sda", 0, json!({"serial_number":"A"})),
    )?;
    for (age, test) in [(3, true), (2, false), (0, false)] {
        samples(
            &db,
            t - age * DAY,
            &[("A".into(), 100, 20, test)],
            Default::default(),
        )?;
    }
    for _ in 0..2 {
        cleanup(&db, t, &c)?;
    }
    let d = drives(&db, &c, Some("A"), t)?;
    assert_eq!(d["total"], 300);
    assert_eq!(d["daily"].as_array().unwrap().len(), 3);
    assert_eq!(d["estimate"]["average"][1], 200. / 3.);
    Ok(())
}

#[test]
fn process_archive_does_not_double_count() -> Result<()> {
    let db = init(":memory:")?;
    let mut c = Config::default().settings;
    c.raw_days = 1;
    c.process_days = 7;
    let t = midnight(now());
    for age in [0, 1, 2, 8] {
        let totals = procio::Totals::from([(("writer".into(), "/bin/writer".into()), 20)]);
        samples(&db, t - age * DAY, &[], totals)?;
    }
    cleanup(&db, t, &c)?;
    cleanup(&db, t, &c)?;
    assert_eq!(processes(&db, t, "today")?[0]["bytes"], 20);
    assert_eq!(processes(&db, t, "30d")?[0]["bytes"], 60);
    Ok(())
}
