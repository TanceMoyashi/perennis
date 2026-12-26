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
CREATE TABLE IF NOT EXISTS speedtests(ts INTEGER,serial TEXT,directory TEXT,kind TEXT,bs INTEGER,size_bytes INTEGER,numjobs INTEGER,runtime_sec INTEGER,bw_bytes_sec INTEGER,iops REAL,is_write INTEGER,est_write_bytes INTEGER);
CREATE TABLE IF NOT EXISTS drive_baseline(serial TEXT,generation INTEGER,source TEXT,unit_bytes INTEGER,smart_bytes INTEGER,observed_bytes INTEGER,ref_smart INTEGER,ref_observed INTEGER,last_smart INTEGER,last_observed INTEGER,provisional_smart INTEGER,provisional_observed INTEGER,state TEXT,diverged INTEGER DEFAULT 0,diverged_since INTEGER,last_diverged_from INTEGER,last_diverged_to INTEGER,ok_streak INTEGER DEFAULT 0,adopted_at INTEGER,updated_at INTEGER,PRIMARY KEY(serial,generation));
CREATE TABLE IF NOT EXISTS reconciliation_log(ts INTEGER,serial TEXT,delta_smart INTEGER,delta_observed INTEGER,verdict TEXT);
CREATE INDEX IF NOT EXISTS reconciliation_ts ON reconciliation_log(serial,ts);
CREATE TABLE IF NOT EXISTS reconciliation_daily(date TEXT,serial TEXT,ok INTEGER DEFAULT 0,diverged INTEGER DEFAULT 0,other INTEGER DEFAULT 0,PRIMARY KEY(date,serial));
CREATE TABLE IF NOT EXISTS drive_events(ts INTEGER,serial TEXT,kind TEXT,detail TEXT);
CREATE INDEX IF NOT EXISTS drive_events_ts ON drive_events(serial,ts);")?;
    // Early 0.2 development databases lack some drive_baseline columns.
    let baseline_cols: Vec<String> = {
        let mut stmt = db.prepare("PRAGMA table_info(drive_baseline)")?;
        let found = stmt
            .query_map([], |r| r.get(1))?
            .collect::<std::result::Result<_, _>>()?;
        found
    };
    for col in [
        "last_observed",
        "diverged_since",
        "last_diverged_from",
        "last_diverged_to",
    ] {
        if !baseline_cols.iter().any(|c| c == col) {
            db.execute_batch(&format!(
                "ALTER TABLE drive_baseline ADD COLUMN {col} INTEGER;"
            ))?;
        }
    }
    // 0.2: drive_daily gains a wear column (DESIGN §11.9). Existing
    // databases are migrated in place; the column is appended last.
    let cols: Vec<String> = {
        let mut stmt = db.prepare("PRAGMA table_info(drive_daily)")?;
        let found = stmt
            .query_map([], |r| r.get(1))?
            .collect::<std::result::Result<_, _>>()?;
        found
    };
    if !cols.iter().any(|c| c == "wear_percent") {
        db.execute_batch("ALTER TABLE drive_daily ADD COLUMN wear_percent REAL;")?;
    }
    Ok(db)
}
pub fn snapshot(db: &Connection, t: i64, device: &str, s: &Smart, o_hint: Option<i64>) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    // DESIGN §11.4: record identity changes (same serial, different
    // model/capacity/firmware) before the upsert overwrites them.
    let previous: Option<(String, Option<i64>, String)> = tx
        .query_row(
            "SELECT model,capacity_bytes,firmware FROM drives WHERE serial=?",
            [&s.serial],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .ok();
    // A transient incomplete SMART response must not clobber known
    // metadata or fabricate identity events: the model falls back to
    // the device name in smart::parse and the firmware to "".
    let mut model = s.model.clone();
    let mut firmware = s.firmware.clone();
    if let Some((prev_model, _, prev_firmware)) = &previous {
        if model == device {
            model = prev_model.clone();
        }
        if firmware.is_empty() {
            firmware = prev_firmware.clone();
        }
    }
    if let Some((prev_model, capacity, prev_firmware)) = previous {
        let mut changes = vec![];
        if prev_model != model {
            changes.push(format!("model: {prev_model} -> {model}"));
        }
        if capacity.is_some() && s.capacity.is_some() && capacity != s.capacity {
            changes.push(format!(
                "capacity: {} -> {}",
                capacity.unwrap(),
                s.capacity.unwrap()
            ));
        }
        if !firmware.is_empty() && prev_firmware != firmware {
            changes.push(format!("firmware: {prev_firmware} -> {firmware}"));
        }
        if !changes.is_empty() {
            tx.execute(
                "INSERT INTO drive_events VALUES(?,?,?,?)",
                params![t, s.serial, "identity", changes.join("; ")],
            )?;
        }
    }
    tx.execute(
        "INSERT INTO drives VALUES(?,?,?,?,?,?,?)
         ON CONFLICT(serial) DO UPDATE SET
             device_name=excluded.device_name, model=excluded.model,
             capacity_bytes=coalesce(excluded.capacity_bytes,drives.capacity_bytes),
             firmware=excluded.firmware, last_seen=excluded.last_seen",
        params![s.serial, device, model, s.capacity, firmware, t, t],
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
    baseline_update(&tx, t, s, o_hint)?;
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
// SMART baselines and reconciliation (DESIGN §11)
// ============================================================
pub const GIB: i64 = 1 << 30;
#[derive(Clone)]
pub struct Baseline {
    pub generation: i64,
    pub source: String,
    pub unit_bytes: i64,
    pub smart_bytes: i64,
    pub observed_bytes: i64,
    pub ref_smart: i64,
    pub ref_observed: i64,
    pub last_smart: i64,
    pub last_observed: i64,
    pub provisional_smart: Option<i64>,
    pub provisional_observed: Option<i64>,
    pub state: String,
    pub diverged: bool,
    pub diverged_since: Option<i64>,
    pub last_diverged_from: Option<i64>,
    pub last_diverged_to: Option<i64>,
    pub ok_streak: i64,
    pub adopted_at: i64,
}
const BASELINE_COLS: &str = "generation,source,unit_bytes,smart_bytes,observed_bytes,ref_smart,ref_observed,last_smart,last_observed,provisional_smart,provisional_observed,state,diverged,diverged_since,last_diverged_from,last_diverged_to,ok_streak,adopted_at";
fn baseline_row(r: &rusqlite::Row) -> rusqlite::Result<Baseline> {
    Ok(Baseline {
        generation: r.get(0)?,
        source: r.get(1)?,
        unit_bytes: r.get(2)?,
        smart_bytes: r.get(3)?,
        observed_bytes: r.get(4)?,
        ref_smart: r.get(5)?,
        ref_observed: r.get(6)?,
        last_smart: r.get(7)?,
        last_observed: r.get(8)?,
        provisional_smart: r.get(9)?,
        provisional_observed: r.get(10)?,
        state: r.get(11)?,
        diverged: r.get::<_, i64>(12)? != 0,
        diverged_since: r.get(13)?,
        last_diverged_from: r.get(14)?,
        last_diverged_to: r.get(15)?,
        ok_streak: r.get(16)?,
        adopted_at: r.get(17)?,
    })
}
pub fn baseline_current(db: &Connection, serial: &str) -> Option<Baseline> {
    db.query_row(
        &format!(
            "SELECT {BASELINE_COLS} FROM drive_baseline WHERE serial=? ORDER BY generation DESC LIMIT 1"
        ),
        [serial],
        baseline_row,
    )
    .ok()
}
// Total bytes perennis itself observed since the drive was first seen
// (raw samples plus archived whole days; speed test writes included,
// matching what SMART counters see).
pub fn observed_total(db: &Connection, serial: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT sum(written_delta) FROM drive_samples WHERE serial=?1),0)
              + coalesce((SELECT sum(written_bytes) FROM drive_daily
                          WHERE serial=?1 AND date<coalesce(
                              (SELECT date(min(ts)+?2,'unixepoch') FROM drive_samples WHERE serial=?1),
                              '9999-12-31')),0)",
        params![serial, offset()],
        |r| r.get(0),
    )?)
}
fn recon_log(
    db: &Connection,
    t: i64,
    serial: &str,
    ds: Option<i64>,
    do_: Option<i64>,
    verdict: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO reconciliation_log VALUES(?,?,?,?,?)",
        params![t, serial, ds, do_, verdict],
    )?;
    Ok(())
}
fn baseline_event(db: &Connection, t: i64, serial: &str, detail: String) -> Result<()> {
    db.execute(
        "INSERT INTO drive_events VALUES(?,?,?,?)",
        params![t, serial, "baseline", detail],
    )?;
    Ok(())
}
fn baseline_insert(db: &Connection, t: i64, s: &Smart, generation: i64, o_now: i64) -> Result<()> {
    // Carry the most recent resolved divergence episode over to the
    // new generation so its history stays visible in the UI (§11.3).
    let (ep_from, ep_to) = baseline_current(db, &s.serial)
        .map(|b| (b.last_diverged_from, b.last_diverged_to))
        .unwrap_or((None, None));
    db.execute(
        &format!("INSERT INTO drive_baseline(serial,{BASELINE_COLS},updated_at) VALUES(?1,?2,?3,?4,?5,?6,?5,?6,?5,?6,NULL,NULL,'active',0,NULL,?8,?9,0,?7,?7)"),
        params![
            s.serial.as_str(),
            generation,
            s.source.as_deref().unwrap_or_default(),
            s.unit_bytes.unwrap_or(512000),
            s.total,
            o_now,
            t,
            ep_from,
            ep_to
        ],
    )?;
    Ok(())
}
// Runs on every SMART collection (from snapshot()). Adopts a baseline on
// first sight of a calibrated lifetime counter, keeps it reconciled with
// the observed (diskstats) growth, and handles rollback / re-adoption.
// `o_hint` is the observed total paired with this SMART reading by the
// collector (diskstats folded in immediately after the SMART read), so
// the (S, O) pair describes the same instant; without it the database
// total is used.
pub fn baseline_update(db: &Connection, t: i64, s: &Smart, o_hint: Option<i64>) -> Result<()> {
    let (Some(s_now), Some(_)) = (s.total, s.source.as_deref()) else {
        return Ok(());
    };
    if !s.calibrated || s.serial.starts_with("unknown:") {
        return Ok(());
    }
    let serial = s.serial.as_str();
    let source = s.source.as_deref().unwrap_or_default();
    let o_now = match o_hint {
        Some(v) => v,
        None => observed_total(db, serial)?,
    };
    let cur = baseline_current(db, serial);
    let touch = |db: &Connection, b: &Baseline| -> Result<()> {
        db.execute(
            "UPDATE drive_baseline SET last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?",
            params![s_now, o_now, t, serial, b.generation],
        )?;
        Ok(())
    };
    match cur {
        None => {
            if s_now < o_now.saturating_sub(GIB) {
                db.execute(
                    &format!("INSERT INTO drive_baseline(serial,{BASELINE_COLS},updated_at) VALUES(?1,1,?2,?3,?4,?5,?4,?5,?4,?5,NULL,NULL,'conflict',0,NULL,NULL,NULL,0,?6,?6)"),
                    params![serial, source, s.unit_bytes.unwrap_or(512000), s_now, o_now, t],
                )?;
                recon_log(db, t, serial, None, None, "conflict")?;
                baseline_event(db, t, serial, "adoption held: SMART total below observed total".into())?;
            } else {
                baseline_insert(db, t, s, 1, o_now)?;
                recon_log(db, t, serial, None, None, "adopt")?;
                baseline_event(db, t, serial, format!("adopted generation 1 ({source})"))?;
            }
        }
        Some(b) if b.state == "conflict" => {
            if s_now < o_now.saturating_sub(GIB) {
                touch(db, &b)?;
            } else {
                db.execute(
                    "UPDATE drive_baseline SET source=?,unit_bytes=?,smart_bytes=?,observed_bytes=?,ref_smart=?,ref_observed=?,last_smart=?,last_observed=?,state='active',diverged=0,diverged_since=NULL,last_diverged_from=NULL,last_diverged_to=NULL,ok_streak=0,adopted_at=?,updated_at=? WHERE serial=? AND generation=?",
                    params![source, s.unit_bytes.unwrap_or(512000), s_now, o_now, s_now, o_now, s_now, o_now, t, t, serial, b.generation],
                )?;
                recon_log(db, t, serial, None, None, "adopt")?;
                baseline_event(db, t, serial, format!("adopted generation {} after conflict ({source})", b.generation))?;
            }
        }
        Some(b) => {
            let unit = if b.unit_bytes > 0 { b.unit_bytes } else { 512000 };
            if s_now < b.last_smart.saturating_sub(2 * unit) {
                // Rollback: the provisional base pairs the last good
                // SMART value with the observed total of that same
                // reading, so growth in between is not lost.
                if b.state == "active" {
                    // Refs restart at the dropped values so later
                    // reconciliation measures post-rollback growth.
                    db.execute(
                        "UPDATE drive_baseline SET state='rollback',provisional_smart=?,provisional_observed=?,ref_smart=?,ref_observed=?,ok_streak=0,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?",
                        params![b.last_smart, b.last_observed, s_now, o_now, s_now, o_now, t, serial, b.generation],
                    )?;
                    recon_log(db, t, serial, None, None, "rollback")?;
                    baseline_event(db, t, serial, "SMART total rolled back; provisional total in use".into())?;
                } else {
                    db.execute(
                        "UPDATE drive_baseline SET ref_smart=?,ref_observed=?,ok_streak=0,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?",
                        params![s_now, o_now, s_now, o_now, t, serial, b.generation],
                    )?;
                }
                return Ok(());
            }
            let ds = s_now.saturating_sub(b.ref_smart);
            let do_ = o_now.saturating_sub(b.ref_observed);
            if ds.max(do_) < GIB {
                touch(db, &b)?;
                return Ok(());
            }
            // Wide intermediates: abnormal counters are exactly what
            // this code exists to handle, so never overflow on them.
            let diff = (i128::from(ds) - i128::from(do_)).abs();
            let diverged = diff * 10 > i128::from(ds.max(do_)) && diff > i128::from(GIB);
            recon_log(db, t, serial, Some(ds), Some(do_), if diverged { "diverged" } else { "ok" })?;
            // Recovery credit requires the SMART counter itself to be
            // growing again; a stalled counter must not re-adopt. A
            // judged interval that does not qualify resets the streak
            // (only deferred, unjudged intervals preserve it).
            let streak = if diverged {
                0
            } else if b.state == "rollback" && ds >= GIB {
                b.ok_streak + 1
            } else if b.state == "rollback" {
                0
            } else {
                b.ok_streak
            };
            if b.state == "rollback" && !diverged && streak >= 3 {
                baseline_insert(db, t, s, b.generation + 1, o_now)?;
                recon_log(db, t, serial, None, None, "readopt")?;
                baseline_event(db, t, serial, format!("readopted generation {} after rollback", b.generation + 1))?;
                return Ok(());
            }
            // Divergence episodes are tracked on the baseline row so
            // their onset survives reconciliation-log retention.
            let (ep_since, ep_from, ep_to) = if diverged {
                (
                    Some(b.diverged_since.unwrap_or(t)),
                    b.last_diverged_from,
                    b.last_diverged_to,
                )
            } else if let Some(since) = b.diverged_since {
                (None, Some(since), Some(t))
            } else {
                (None, b.last_diverged_from, b.last_diverged_to)
            };
            db.execute(
                "UPDATE drive_baseline SET ref_smart=?,ref_observed=?,diverged=?,diverged_since=?,last_diverged_from=?,last_diverged_to=?,ok_streak=?,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?",
                params![s_now, o_now, diverged, ep_since, ep_from, ep_to, streak, s_now, o_now, t, serial, b.generation],
            )?;
        }
    }
    Ok(())
}

// ============================================================
// Daily rollups and retention
// ============================================================
pub fn cleanup(db: &Connection, t: i64, c: &Settings) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let end = midnight(t);
    let cutoff = end - i64::from(c.raw_days) * DAY;
    // drive_daily also carries the day's last SMART wear value (DESIGN
    // §11.9), so it is rolled up separately from the generic tables.
    // Snapshots share the raw retention window, so a wear value is
    // always available while a day's samples still exist.
    tx.execute(
        "DELETE FROM drive_daily WHERE date IN (SELECT date(ts+?1,'unixepoch') FROM drive_samples WHERE ts<?2)",
        [offset(), end],
    )?;
    tx.execute(
        "INSERT INTO drive_daily
         SELECT date(ds.ts+?1,'unixepoch'), ds.serial, sum(ds.written_delta), sum(ds.read_delta),
             (SELECT coalesce(ss.wear_percent, ss.percentage_used) FROM smart_snapshots ss
              WHERE ss.serial=ds.serial
                AND date(ss.ts+?1,'unixepoch')=date(ds.ts+?1,'unixepoch')
                AND (ss.wear_percent IS NOT NULL OR ss.percentage_used IS NOT NULL)
              ORDER BY ss.ts DESC, ss.rowid DESC LIMIT 1)
         FROM drive_samples ds WHERE ds.ts<?2 GROUP BY 1, ds.serial",
        [offset(), end],
    )?;
    // Only replace dates still represented by complete raw days.
    for (raw, daily, fields) in [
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
    // Reconciliation history older than the raw window is folded into
    // daily counts before the raw rows go away (DESIGN §11.3).
    tx.execute(
        "INSERT INTO reconciliation_daily
         SELECT date(ts+?1,'unixepoch'), serial,
                sum(verdict='ok'), sum(verdict='diverged'),
                sum(verdict NOT IN ('ok','diverged'))
         FROM reconciliation_log WHERE ts<?2 GROUP BY 1, 2
         ON CONFLICT(date,serial) DO UPDATE SET
             ok=ok+excluded.ok, diverged=diverged+excluded.diverged,
             other=other+excluded.other",
        [offset(), cutoff],
    )?;
    for table in [
        "drive_samples",
        "process_samples",
        "smart_snapshots",
        "reconciliation_log",
    ] {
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
        "SELECT d.*, s.ts AS smart_ts, s.exit_status, s.temperature_c, s.power_on_hours, s.power_cycles,
                s.percentage_used, s.lifetime_written_bytes, s.wear_percent, s.smart_passed,
                CASE WHEN ?1 IS NOT NULL THEN s.json END AS json
         FROM drives d LEFT JOIN smart_snapshots s ON s.rowid=(
             SELECT rowid FROM smart_snapshots WHERE serial=d.serial
             ORDER BY ts DESC,rowid DESC LIMIT 1
         )
         WHERE ?1 IS NULL OR d.serial=?1 ORDER BY d.serial",
        [serial],
    )?;
    // A database written by 0.1 may not have the wear column yet (it is
    // added when the collector next runs init()).
    let daily_wear = db
        .prepare("PRAGMA table_info(drive_daily)")
        .and_then(|mut stmt| {
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get(1))?
                .collect::<std::result::Result<_, _>>()?;
            let found = cols.iter().any(|c| c == "wear_percent");
            Ok(found)
        })
        .unwrap_or(false);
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
        // DESIGN §11.1/§11.5: with an active baseline the headline total
        // is the SMART lifetime at adoption plus the observed growth
        // since; rollback uses the provisional base; conflict falls back
        // to the observed total alone; no baseline keeps the 0.1 rule.
        let observed = observed_total(db, &id)?;
        let baseline = baseline_current(db, &id);
        let total = match &baseline {
            Some(b) if b.state == "active" => b
                .smart_bytes
                .saturating_add((observed - b.observed_bytes).max(0)),
            Some(b) if b.state == "rollback" => b
                .provisional_smart
                .unwrap_or(b.smart_bytes)
                .saturating_add(
                    (observed - b.provisional_observed.unwrap_or(b.observed_bytes)).max(0),
                ),
            Some(b) if b.state == "conflict" => observed,
            _ => match d["lifetime_written_bytes"].as_i64() {
                Some(v) => v,
                None => sum(first, false)?,
            },
        };
        // DESIGN §11.5: only the active state feeds the combined total
        // into the estimate; rollback and conflict keep the §4.1 basis.
        let est_total = match &baseline {
            Some(b) if b.state == "active" => total,
            Some(_) => match d["lifetime_written_bytes"].as_i64() {
                Some(v) => v,
                None => observed,
            },
            None => total,
        };
        d["total"] = json!(total);
        d["combined"] = match &baseline {
            Some(b) => json!({
                "state": b.state,
                "source": b.source,
                "generation": b.generation,
                "smart_base": b.smart_bytes,
                "observed_base": b.observed_bytes,
                "observed_delta": (observed - b.observed_bytes).max(0),
                "provisional_smart": b.provisional_smart,
                "provisional_observed": b.provisional_observed,
                "provisional_delta": b.provisional_observed.map(|p| (observed - p).max(0)),
                "smart_current": d["lifetime_written_bytes"],
                "diverged": b.diverged,
                "diverged_since": b.diverged_since,
                "last_diverged_from": b.last_diverged_from,
                "last_diverged_to": b.last_diverged_to,
                "adopted_at": b.adopted_at,
                "last_verdict": db.query_row(
                    "SELECT verdict FROM reconciliation_log WHERE serial=? AND verdict IN ('ok','diverged') ORDER BY ts DESC,rowid DESC LIMIT 1",
                    [&id],
                    |r| r.get::<_, String>(0),
                ).ok(),
            }),
            None => json!({"state": "none"}),
        };
        let mut est = estimate::calculate(
            t,
            first,
            d["capacity_bytes"].as_i64(),
            est_total,
            conf.tbw,
            [
                sum(t - DAY, true)?,
                sum(t - 7 * DAY, true)?,
                sum(t - 30 * DAY, true)?,
            ],
        );
        est["source_kind"] = json!(conf.source_kind);
        est["tbw_url"] = json!(conf.tbw_url);
        d["estimate"] = est;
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
            let wear_daily = if daily_wear {
                "wear_percent"
            } else {
                "NULL AS wear_percent"
            };
            let wear_raw = if daily_wear {
                "(SELECT coalesce(ss.wear_percent, ss.percentage_used) FROM smart_snapshots ss
                  WHERE ss.serial=?1
                    AND date(ss.ts+?4,'unixepoch')=date(drive_samples.ts+?4,'unixepoch')
                    AND (ss.wear_percent IS NOT NULL OR ss.percentage_used IS NOT NULL)
                  ORDER BY ss.ts DESC, ss.rowid DESC LIMIT 1) AS wear_percent"
            } else {
                "NULL AS wear_percent"
            };
            d["daily"] = json!(rows(
                db,
                &format!(
                    "SELECT date,written_bytes,{wear_daily} FROM drive_daily
                     WHERE serial=?1 AND date>=?2 AND date<?3
                     UNION ALL
                     SELECT date(ts+?4,'unixepoch') day,sum(written_delta),{wear_raw}
                     FROM drive_samples WHERE serial=?1 AND ts>=?5 GROUP BY day ORDER BY 1 DESC"
                ),
                params![id, date(since), boundary, offset(), since],
            )?);
            d["baseline_history"] = json!(rows(
                db,
                &format!("SELECT {BASELINE_COLS} FROM drive_baseline WHERE serial=? ORDER BY generation"),
                [&id],
            )
            .unwrap_or_default());
            d["reconciliation"] = json!(rows(
                db,
                "SELECT ts,delta_smart,delta_observed,verdict FROM reconciliation_log
                 WHERE serial=? ORDER BY ts DESC,rowid DESC LIMIT 10",
                [&id],
            )
            .unwrap_or_default());
            d["events"] = json!(rows(
                db,
                "SELECT ts,kind,detail FROM drive_events
                 WHERE serial=? ORDER BY ts DESC,rowid DESC LIMIT 20",
                [&id],
            )
            .unwrap_or_default());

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
        "drive_baseline",
        "reconciliation_log",
        "reconciliation_daily",
        "drive_events",
    ] {
        // Tables added in 0.2 may not exist yet in a database the new
        // collector has not initialized; report 0 instead of failing.
        let n: i64 = db
            .query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r.get(0))
            .unwrap_or(0);
        counts[name] = json!(n);
    }
    let last: Option<i64> = db.query_row("SELECT max(last_seen) FROM drives", [], |r| r.get(0))?;
    Ok(json!({"bytes":fs::metadata(&c.db_path)?.len(),"counts":counts,"last":last}))
}

// Look up a drive by serial number or device name (for tbw-prompt).
// An exact serial match wins; a device name resolves to the most
// recently seen drive, since device names are reused after replacement.
pub fn find_drive(db: &Connection, key: &str) -> Result<(String, Option<i64>)> {
    db.query_row(
        "SELECT model,capacity_bytes FROM drives WHERE serial=?1",
        [key],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .or_else(|_| {
        db.query_row(
            "SELECT model,capacity_bytes FROM drives WHERE device_name=?1 ORDER BY last_seen DESC LIMIT 1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    })
    .map_err(|_| format!("unknown drive: {key}").into())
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
                } else if e["source_kind"] == "estimated" {
                    "estimated TBW"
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
        None,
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

// ============================================================
// Baseline tests (DESIGN §11)
// ============================================================
#[cfg(test)]
fn nvme(serial: &str, duw: i64) -> Smart {
    crate::smart::parse(
        "nvme0n1",
        0,
        json!({"serial_number":serial,"model_name":"ACME NVMe","nvme_smart_health_information_log":{"data_units_written":duw,"percentage_used":5}}),
    )
}
#[cfg(test)]
fn write(db: &Connection, t: i64, serial: &str, bytes: u64) -> Result<()> {
    samples(db, t, &[(serial.to_string(), bytes, 0, false)], Default::default())
}

#[test]
fn baseline_adoption_without_double_count() -> Result<()> {
    let db = init(":memory:")?;
    let c = Config::default().settings;
    let t = midnight(now());
    // 500 bytes were already observed before the first SMART reading.
    write(&db, t, "N1", 500)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("N1", 2000), None)?;
    let b = baseline_current(&db, "N1").unwrap();
    assert_eq!(b.state, "active");
    assert_eq!((b.smart_bytes, b.observed_bytes), (1_024_000_000, 500));
    let d = drives(&db, &c, Some("N1"), t + 60)?;
    assert_eq!(d["total"], 1_024_000_000);
    // New writes grow the combined total by their own size only; the
    // pre-adoption 500 bytes are inside the SMART base, not added again.
    write(&db, t + 120, "N1", 1000)?;
    snapshot(&db, t + 120, "nvme0n1", &nvme("N1", 2000), None)?;
    let d = drives(&db, &c, Some("N1"), t + 120)?;
    assert_eq!(d["total"], 1_024_001_000);
    // Re-running adoption (restart, migration retry) changes nothing.
    let b = baseline_current(&db, "N1").unwrap();
    assert_eq!((b.generation, b.smart_bytes, b.observed_bytes), (1, 1_024_000_000, 500));
    Ok(())
}

#[test]
fn baseline_conflict_and_recovery() -> Result<()> {
    let db = init(":memory:")?;
    let c = Config::default().settings;
    let t = midnight(now());
    write(&db, t, "C1", 3 * GIB as u64)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("C1", 1000), None)?;
    let b = baseline_current(&db, "C1").unwrap();
    assert_eq!(b.state, "conflict");
    let d = drives(&db, &c, Some("C1"), t + 60)?;
    assert_eq!(d["total"], 3 * GIB);
    assert_eq!(d["combined"]["state"], "conflict");
    // Once the SMART total catches up, the same generation is adopted.
    snapshot(&db, t + 120, "nvme0n1", &nvme("C1", 10000), None)?;
    let b = baseline_current(&db, "C1").unwrap();
    assert_eq!(b.state, "active");
    let d = drives(&db, &c, Some("C1"), t + 120)?;
    assert_eq!(d["total"].as_i64(), Some(5_120_000_000));
    Ok(())
}

#[test]
fn baseline_rollback_and_readopt() -> Result<()> {
    let db = init(":memory:")?;
    let c = Config::default().settings;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("R1", 2000), None)?;
    // Counter drops by far more than two reporting units.
    snapshot(&db, t + 60, "nvme0n1", &nvme("R1", 1000), None)?;
    let b = baseline_current(&db, "R1").unwrap();
    assert_eq!(b.state, "rollback");
    let d = drives(&db, &c, Some("R1"), t + 60)?;
    assert_eq!(d["total"], 1_024_000_000);
    // Three reconciliations with matching growth re-adopt a new base.
    let step = 4096 * 512000;
    for i in 1..=3i64 {
        write(&db, t + 60 * i, "R1", step as u64)?;
        snapshot(&db, t + 60 * i, "nvme0n1", &nvme("R1", 1000 + 4096 * i), None)?;
    }
    let b = baseline_current(&db, "R1").unwrap();
    assert_eq!((b.generation, b.state.as_str()), (2, "active"));
    assert_eq!(b.smart_bytes, 512_000_000 + 3 * step);
    let d = drives(&db, &c, Some("R1"), t + 180)?;
    assert_eq!(d["total"], 512_000_000 + 3 * step);
    Ok(())
}

#[test]
fn rollback_streak_resets_on_stalled_judgment() -> Result<()> {
    let db = init(":memory:")?;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("R2", 2000), None)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("R2", 1000), None)?;
    assert_eq!(baseline_current(&db, "R2").unwrap().state, "rollback");
    let step = 4096 * 512000;
    // Two qualifying reconciliations (SMART and observed grow together).
    for i in 1..=2i64 {
        write(&db, t + 60 + 60 * i, "R2", step as u64)?;
        snapshot(&db, t + 60 + 60 * i, "nvme0n1", &nvme("R2", 1000 + 4096 * i), None)?;
    }
    assert_eq!(baseline_current(&db, "R2").unwrap().ok_streak, 2);
    // A judged interval where SMART stalls (observed grows by exactly
    // 1 GiB, SMART does not move) is not divergent, but it must reset
    // the recovery streak: only deferred judgments preserve it.
    write(&db, t + 300, "R2", 1_073_741_824)?;
    snapshot(&db, t + 300, "nvme0n1", &nvme("R2", 1000 + 4096 * 2), None)?;
    let b = baseline_current(&db, "R2").unwrap();
    assert_eq!((b.state.as_str(), b.ok_streak), ("rollback", 0));
    // Two more qualifying reconciliations are not enough anymore.
    for i in 3..=4i64 {
        write(&db, t + 240 + 60 * i, "R2", step as u64)?;
        snapshot(&db, t + 240 + 60 * i, "nvme0n1", &nvme("R2", 1000 + 4096 * i), None)?;
    }
    assert_eq!(baseline_current(&db, "R2").unwrap().state, "rollback");
    // The third consecutive qualifying one re-adopts.
    write(&db, t + 660, "R2", step as u64)?;
    snapshot(&db, t + 660, "nvme0n1", &nvme("R2", 1000 + 4096 * 5), None)?;
    let b = baseline_current(&db, "R2").unwrap();
    assert_eq!((b.generation, b.state.as_str()), (2, "active"));
    Ok(())
}

#[test]
fn divergence_episode_is_tracked_on_baseline() -> Result<()> {
    let db = init(":memory:")?;
    let c = Config::default().settings;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("E1", 2000), None)?;
    // Diverged: SMART grows 32x the observed growth.
    write(&db, t + 60, "E1", 4096 * 512000)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("E1", 2000 + 4096 * 32), None)?;
    let b = baseline_current(&db, "E1").unwrap();
    assert!(b.diverged);
    assert_eq!(b.diverged_since, Some(t + 60));
    // Resolved: matching growth again closes the episode, and the
    // episode range stays on the baseline row (survives log retention).
    write(&db, t + 120, "E1", 4096 * 512000)?;
    snapshot(&db, t + 120, "nvme0n1", &nvme("E1", 2000 + 4096 * 33), None)?;
    let b = baseline_current(&db, "E1").unwrap();
    assert!(!b.diverged);
    assert_eq!(b.diverged_since, None);
    assert_eq!(b.last_diverged_from, Some(t + 60));
    assert_eq!(b.last_diverged_to, Some(t + 120));
    let d = drives(&db, &c, Some("E1"), t + 120)?;
    assert_eq!(d["combined"]["last_diverged_from"], t + 60);
    // A later rollback + re-adoption must not lose the resolved
    // episode: the new generation inherits it.
    snapshot(&db, t + 180, "nvme0n1", &nvme("E1", 1000), None)?;
    assert_eq!(baseline_current(&db, "E1").unwrap().state, "rollback");
    let step = 4096 * 512000;
    for i in 1..=3i64 {
        write(&db, t + 180 + 60 * i, "E1", step as u64)?;
        snapshot(&db, t + 180 + 60 * i, "nvme0n1", &nvme("E1", 1000 + 4096 * i), None)?;
    }
    let b = baseline_current(&db, "E1").unwrap();
    assert_eq!((b.generation, b.state.as_str()), (2, "active"));
    assert_eq!(b.last_diverged_from, Some(t + 60));
    assert_eq!(b.last_diverged_to, Some(t + 120));
    Ok(())
}

#[test]
fn reconciliation_thresholds() -> Result<()> {
    let db = init(":memory:")?;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("D1", 2000), None)?;
    // Growth below the 1 GiB minimum is not judged and refs stay put.
    write(&db, t + 60, "D1", 100)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("D1", 2001), None)?;
    let b = baseline_current(&db, "D1").unwrap();
    assert_eq!(b.ref_smart, 1_024_000_000);
    assert!(!b.diverged);
    // A unit-mismatch-sized gap (SMART grows 32x the observed growth)
    // is flagged as diverged without stopping the combined total.
    write(&db, t + 120, "D1", 4096 * 512000)?;
    snapshot(&db, t + 120, "nvme0n1", &nvme("D1", 2001 + 4096 * 32), None)?;
    let b = baseline_current(&db, "D1").unwrap();
    assert!(b.diverged);
    let verdict: String = db.query_row(
        "SELECT verdict FROM reconciliation_log WHERE serial='D1' ORDER BY rowid DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(verdict, "diverged");
    Ok(())
}

#[test]
fn rollback_provisional_pairs_last_good_reading() -> Result<()> {
    let db = init(":memory:")?;
    let c = Config::default().settings;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("P1", 2000), None)?;
    write(&db, t + 30, "P1", 500_000_000)?;
    // Same SMART value: this reading fixes the last-good pair.
    snapshot(&db, t + 60, "nvme0n1", &nvme("P1", 2000), None)?;
    // More writes land before the rollback is detected; they belong to
    // the provisional growth, not to a re-based origin.
    write(&db, t + 90, "P1", 300_000_000)?;
    snapshot(&db, t + 120, "nvme0n1", &nvme("P1", 1000), None)?;
    let b = baseline_current(&db, "P1").unwrap();
    assert_eq!(b.state, "rollback");
    assert_eq!(b.provisional_smart, Some(1_024_000_000));
    assert_eq!(b.provisional_observed, Some(500_000_000));
    let d = drives(&db, &c, Some("P1"), t + 120)?;
    assert_eq!(d["total"].as_i64(), Some(1_024_000_000 + 300_000_000));
    Ok(())
}

#[test]
fn rollback_stalled_smart_never_readopts() -> Result<()> {
    let db = init(":memory:")?;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("S1", 2000), None)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("S1", 1000), None)?;
    // SMART stays frozen while the disk writes exactly 1 GiB per check:
    // never diverged (boundary), but also never eligible for re-adoption.
    for i in 1..=3i64 {
        write(&db, t + 60 * i, "S1", GIB as u64)?;
        snapshot(&db, t + 60 * i, "nvme0n1", &nvme("S1", 1000), None)?;
    }
    let b = baseline_current(&db, "S1").unwrap();
    assert_eq!((b.generation, b.state.as_str()), (1, "rollback"));
    Ok(())
}

#[test]
fn divergence_boundary_is_strict() -> Result<()> {
    let db = init(":memory:")?;
    let t = midnight(now());
    snapshot(&db, t, "nvme0n1", &nvme("B1", 2000), None)?;
    // Difference of exactly 1 GiB is not a divergence.
    let step = 4096 * 512000;
    write(&db, t + 60, "B1", (step + GIB) as u64)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("B1", 2000 + 4096), None)?;
    let b = baseline_current(&db, "B1").unwrap();
    assert!(!b.diverged);
    // A 2 GiB gap on the next window is.
    write(&db, t + 120, "B1", (step + 2 * GIB) as u64)?;
    snapshot(&db, t + 120, "nvme0n1", &nvme("B1", 2000 + 8192), None)?;
    let b = baseline_current(&db, "B1").unwrap();
    assert!(b.diverged);
    Ok(())
}

#[test]
fn adoption_survives_reopen() -> Result<()> {
    let path = std::env::temp_dir().join(format!("perennis-test-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let t = midnight(now());
    {
        let db = init(path.to_str().unwrap())?;
        snapshot(&db, t, "nvme0n1", &nvme("M1", 2000), None)?;
    }
    let db = init(path.to_str().unwrap())?;
    write(&db, t + 60, "M1", 777)?;
    snapshot(&db, t + 60, "nvme0n1", &nvme("M1", 2000), None)?;
    let b = baseline_current(&db, "M1").unwrap();
    assert_eq!((b.generation, b.smart_bytes, b.observed_bytes), (1, 1_024_000_000, 0));
    fs::remove_file(&path)?;
    let _ = fs::remove_file(format!("{}-wal", path.display()));
    let _ = fs::remove_file(format!("{}-shm", path.display()));
    Ok(())
}

#[test]
fn daily_wear_rollup() -> Result<()> {
    let db = init(":memory:")?;
    let mut c = Config::default().settings;
    c.raw_days = 1;
    let t = midnight(now());
    let mut s = nvme("W1", 2000);
    s.used = Some(42);
    snapshot(&db, t - 2 * DAY, "nvme0n1", &s, None)?;
    write(&db, t - 2 * DAY, "W1", 100)?;
    // A later snapshot that day without any wear value must not erase
    // the day's last known wear.
    let bare = crate::smart::parse(
        "nvme0n1",
        0,
        json!({"serial_number":"W1","model_name":"ACME NVMe","nvme_smart_health_information_log":{"data_units_written":2001}}),
    );
    snapshot(&db, t - 2 * DAY + 3600, "nvme0n1", &bare, None)?;
    cleanup(&db, t, &c)?;
    let wear: Option<f64> = db.query_row(
        "SELECT wear_percent FROM drive_daily WHERE serial='W1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(wear, Some(42.));
    let d = drives(&db, &c, Some("W1"), t)?;
    assert_eq!(d["daily"][0]["wear_percent"], 42.);
    Ok(())
}
