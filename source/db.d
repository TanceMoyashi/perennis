module db;
import jsonwriter, sqlite, smart, timeutil, estimate, config, procio, std.file, std.stdio;
enum long GIB = 1L << 30;
enum BASELINE_COLS = `generation,source,unit_bytes,smart_bytes,observed_bytes,ref_smart,ref_observed,last_smart,last_observed,provisional_smart,provisional_observed,state,diverged,diverged_since,last_diverged_from,last_diverged_to,ok_streak,adopted_at`;

// ===== Connection modes and migrations
DB reader(Config c) {
    enforce(exists(c.db_path) && isFile(c.db_path), "Database missing: " ~ c.db_path);
    return new DB(c.db_path, true);
}

bool column(DB db, string table, string name) {
    return db.rows("PRAGMA table_info(" ~ table ~ ")").any!(r => r["name"].str == name);
}

DB initialize(string path) {
    auto db = new DB(path);
    db.batch(`PRAGMA journal_mode=WAL;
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
CREATE INDEX IF NOT EXISTS drive_events_ts ON drive_events(serial,ts);`);
    foreach (col; ["last_observed", "diverged_since", "last_diverged_from", "last_diverged_to"])
        if (!column(db, "drive_baseline", col)) db.batch("ALTER TABLE drive_baseline ADD COLUMN " ~ col ~ " INTEGER;");
    if (!column(db, "drive_daily", "wear_percent")) db.batch("ALTER TABLE drive_daily ADD COLUMN wear_percent REAL;");
    return db;
}

// ===== Atomic ingestion
struct Sample {
    string serial;
    ulong written, read;
    bool test;
}

void samples(DB db, long t, Sample[] drives, Totals processes = null) {
    db.batch("BEGIN");
    scope (failure) db.batch("ROLLBACK");
    foreach (v; drives) {
        db.rows(`INSERT INTO drive_samples VALUES(?,?,?,?,?)`, t, v.serial, v.written, v.read, v.test);
        db.rows(`UPDATE drives SET last_seen=? WHERE serial=?`, t, v.serial);
    }
    foreach (k, w; processes) db.rows(`INSERT INTO process_samples VALUES(?,?,?,?)`, t, k.name, k.exe, w);
    db.batch("COMMIT");
}

void speed(DB db, long t, J serial, J j, long bs, long estimate, long bw, double iops) {
    db.rows(`INSERT INTO speedtests VALUES(?,?,?,?,?,?,?,?,?,?,?,?)`, t, serial, j["directory"], j["kind"], bs, j["size_bytes"], j["numjobs"], j["runtime_sec"], bw, iops, estimate > 0, estimate);
}

void snapshot(DB db, long t, string device, Smart s, J hint = J.init) {
    db.batch("BEGIN");
    scope (failure) db.batch("ROLLBACK");
    auto id = s.serial;
    auto prev = db.rows(`SELECT model,capacity_bytes,firmware FROM drives WHERE serial=?`, id);
    if (prev.length) {
        auto p = prev[0];
        if (s.model == device) s.model = p["model"].str;
        if (!s.firmware.length) s.firmware = p["firmware"].str;
        string[] changes;
        if (s.model != p["model"].str) changes ~= "model: " ~ p["model"].str ~ " -> " ~ s.model;
        if (!p["capacity_bytes"].nil && !s.capacity.nil && p["capacity_bytes"].num != s.capacity.num)
            changes ~= format("capacity: %d -> %d", p["capacity_bytes"].num, s.capacity.num);
        if (s.firmware.length && p["firmware"].str != s.firmware) changes ~= "firmware: " ~ p["firmware"].str ~ " -> " ~ s.firmware;
        if (changes.length) db.rows(`INSERT INTO drive_events VALUES(?,?,?,?)`, t, id, "identity", changes.join("; "));
    }
    db.rows(`INSERT INTO drives VALUES(?,?,?,?,?,?,?)
         ON CONFLICT(serial) DO UPDATE SET
             device_name=excluded.device_name, model=excluded.model,
             capacity_bytes=coalesce(excluded.capacity_bytes,drives.capacity_bytes),
             firmware=excluded.firmware, last_seen=excluded.last_seen`, id, device, s.model, s.capacity, s.firmware, t, t);
    db.rows(`INSERT INTO smart_snapshots VALUES(?,?,?,?,?,?,?,?,?,?,?)`, t, id, s.status, encode(s.json), s.temperature, s.hours, s.cycles, s.used, s.total, s.wear, s.passed);
    reconcile(db, t, s, hint);
    db.batch("COMMIT");
}

// ===== Paired SMART and observed counters
J baseline(DB db, string id) {
    try {
        auto r = db.rows(`SELECT ` ~ BASELINE_COLS ~ ` FROM drive_baseline WHERE serial=? ORDER BY generation DESC LIMIT 1`, id);
        if (r.length) return r[0];
    } catch (Exception) {
    }
    return J.init;
}

long observedTotal(DB db, string id) {
    return db.scalar(`SELECT coalesce((SELECT sum(written_delta) FROM drive_samples WHERE serial=?1),0)
              + coalesce((SELECT sum(written_bytes) FROM drive_daily
                          WHERE serial=?1 AND date<coalesce(
                              (SELECT date(min(ts)+?2,'unixepoch') FROM drive_samples WHERE serial=?1),
                              '9999-12-31')),0)`, id, offset()).num;
}

void reconcile(DB db, long t, Smart s, J hint) {
    auto id = s.serial;
    if (!s.calibrated || s.total.nil || !s.source.length || id.startsWith("unknown:")) return;
    auto sm = s.total.num, ob = hint.nil ? observedTotal(db, id) : hint.num;
    auto b = baseline(db, id);
    auto gen = b.field("generation").num;
    auto state = b.field("state").textOf;
    const unit = s.unit.num(512000);
    void log(string verdict, J ds = J.init, J dw = J.init) {
        db.rows(`INSERT INTO reconciliation_log VALUES(?,?,?,?,?)`, t, id, ds, dw, verdict);
    }

    void event(string detail) {
        db.rows(`INSERT INTO drive_events VALUES(?,?,?,?)`, t, id, "baseline", detail);
    }

    void adopt() {
        db.rows(`INSERT INTO drive_baseline(serial,` ~ BASELINE_COLS ~ `,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?5,?6,?5,?6,NULL,NULL,'active',0,NULL,?8,?9,0,?7,?7)`, id, gen+1, s.source, unit, sm, ob, t, b.field("last_diverged_from"), b.field("last_diverged_to"));
    }

    void touch() {
        db.rows(`UPDATE drive_baseline SET last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?`, sm, ob, t, id, gen);
    }
    if (b.nil || state == "conflict") {
        if (sm < ob-GIB) {
            if (!b.nil) {
                touch();
                return;
            }
            db.rows(`INSERT INTO drive_baseline(serial,` ~ BASELINE_COLS ~ `,updated_at) VALUES(?1,1,?2,?3,?4,?5,?4,?5,?4,?5,NULL,NULL,'conflict',0,NULL,NULL,NULL,0,?6,?6)`, id, s.source, unit, sm, ob, t);
            log("conflict");
            event("adoption held: SMART total below observed total");
        } else {
            if (b.nil) adopt();
            else db.rows(`UPDATE drive_baseline SET source=?,unit_bytes=?,smart_bytes=?,observed_bytes=?,ref_smart=?,ref_observed=?,last_smart=?,last_observed=?,state='active',diverged=0,diverged_since=NULL,last_diverged_from=NULL,last_diverged_to=NULL,ok_streak=0,adopted_at=?,updated_at=? WHERE serial=? AND generation=?`, s.source, unit, sm, ob, sm, ob, sm, ob, t, t, id, gen);
            log("adopt");
            event(b.nil ? "adopted generation 1 (" ~ s.source ~ ")" : format("adopted generation %d after conflict (%s)", gen, s.source));
        }
        return;
    }
    auto priorUnit = b["unit_bytes"].num;
    if (priorUnit <= 0) priorUnit = 512000;
    if (sm < b["last_smart"].num-2*priorUnit) {
        // Preserve the last good pair, including writes since that sample.
        if (state == "active") {
            db.rows(`UPDATE drive_baseline SET state='rollback',provisional_smart=?,provisional_observed=?,ref_smart=?,ref_observed=?,ok_streak=0,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?`, b["last_smart"], b["last_observed"], sm, ob, sm, ob, t, id, gen);
            log("rollback");
            event("SMART total rolled back; provisional total in use");
        } else db.rows(`UPDATE drive_baseline SET ref_smart=?,ref_observed=?,ok_streak=0,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?`, sm, ob, sm, ob, t, id, gen);
        return;
    }
    auto ds = sm-b["ref_smart"].num, dw = ob-b["ref_observed"].num;
    auto high = max(ds, dw);
    if (high < GIB) {
        touch();
        return;
    }
    auto diff = cast(ulong) high-cast(ulong) min(ds, dw);
    bool diverged = diff > GIB && diff > high/10;
    log(diverged ? "diverged" : "ok", J(ds), J(dw));
    auto streak = b["ok_streak"].num;
    if (diverged) streak = 0;
    else if (state == "rollback") streak = ds >= GIB ? streak+1 : 0;
    if (state == "rollback" && streak >= 3) {
        adopt();
        log("readopt");
        event(format("readopted generation %d after rollback", gen+1));
        return;
    }
    auto since = b["diverged_since"], from = b["last_diverged_from"], until = b["last_diverged_to"];
    if (diverged) since = since.otherwise(J(t));
    else if (!since.nil) {
        from = since;
        until = t;
        since = J.init;
    }
    db.rows(`UPDATE drive_baseline SET ref_smart=?,ref_observed=?,diverged=?,diverged_since=?,last_diverged_from=?,last_diverged_to=?,ok_streak=?,last_smart=?,last_observed=?,updated_at=? WHERE serial=? AND generation=?`, sm, ob, diverged, since, from, until, streak, sm, ob, t, id, gen);
}

// ===== Daily rollups and retention
void cleanup(DB db, long t, J c) {
    db.batch("BEGIN");
    scope (failure) db.batch("ROLLBACK");
    auto end = midnight(t), cutoff = end-c["raw_days"].num*DAY;
    db.rows(`DELETE FROM drive_daily WHERE date IN (SELECT date(ts+?1,'unixepoch') FROM drive_samples WHERE ts<?2)`, offset(), end);
    db.rows(`INSERT INTO drive_daily
         SELECT date(ds.ts+?1,'unixepoch'), ds.serial, sum(ds.written_delta), sum(ds.read_delta),
             (SELECT coalesce(ss.wear_percent, ss.percentage_used) FROM smart_snapshots ss
              WHERE ss.serial=ds.serial
                AND date(ss.ts+?1,'unixepoch')=date(ds.ts+?1,'unixepoch')
                AND (ss.wear_percent IS NOT NULL OR ss.percentage_used IS NOT NULL)
              ORDER BY ss.ts DESC, ss.rowid DESC LIMIT 1)
         FROM drive_samples ds WHERE ds.ts<?2 GROUP BY 1, ds.serial`, offset(), end);
    foreach (proc; [false, true]) {
        auto raw = proc ? "process_samples" : "drive_samples";
        auto daily = proc ? "process_daily" : "excluded_daily";
        auto group = proc ? "name,exe_path" : "serial";
        auto fields = proc ? "name,exe_path,sum(written_delta)" : "serial,sum(written_delta*speedtest)";
        auto day = "date(ts+?1,'unixepoch')";
        db.rows(`DELETE FROM ` ~ daily ~ ` WHERE date IN (SELECT ` ~ day ~ ` FROM ` ~ raw ~ ` WHERE ts<?2)`, offset(), end);
        db.rows(`INSERT INTO ` ~ daily ~ ` SELECT ` ~ day ~ `,` ~ fields ~ ` FROM ` ~ raw ~ ` WHERE ts<?2 GROUP BY 1,` ~ group, offset(), end);
    }
    db.rows(`INSERT INTO reconciliation_daily
         SELECT date(ts+?1,'unixepoch'), serial,
                sum(verdict='ok'), sum(verdict='diverged'),
                sum(verdict NOT IN ('ok','diverged'))
         FROM reconciliation_log WHERE ts<?2 GROUP BY 1, 2
         ON CONFLICT(date,serial) DO UPDATE SET
             ok=ok+excluded.ok, diverged=diverged+excluded.diverged,
             other=other+excluded.other`, offset(), cutoff);
    foreach (table; ["drive_samples", "process_samples", "smart_snapshots", "reconciliation_log"]) db.rows(`DELETE FROM ` ~ table ~ ` WHERE ts<?`, cutoff);
    db.rows(`DELETE FROM process_daily WHERE date<?`, date(end-c["process_days"].num*DAY));
    db.batch("COMMIT");
}

// ===== Reports
J history(DB db) {
    return J(db.rows(`SELECT * FROM speedtests ORDER BY ts DESC`));
}

J processes(DB db, long t, string range) {
    long start;
    switch (range) {
    case "today":
        start = midnight(t);
        break;
    case "24h":
        start = t-DAY;
        break;
    case "7d":
        start = t-7*DAY;
        break;
    case "30d":
        start = t-30*DAY;
        break;
    default:
        throw new Exception("invalid range");
    }
    return J(db.rows(`SELECT name,exe_path,sum(w) AS bytes FROM (
             SELECT name,exe_path,written_delta w FROM process_samples WHERE ts>=?1
             UNION ALL
             SELECT name,exe_path,written_bytes FROM process_daily
             WHERE date>=?2 AND date<coalesce(
                 (SELECT date(min(ts)+?3,'unixepoch') FROM process_samples),?4
             )
         ) GROUP BY name,exe_path ORDER BY bytes DESC LIMIT ?5`, start, date(start), offset(), date(t), range == "today" ? 5 : -1));
}

J drives(DB db, J c, J serial, long t) {
    auto list = db.rows(`SELECT d.*, s.ts AS smart_ts, s.exit_status, s.temperature_c, s.power_on_hours, s.power_cycles,
                s.percentage_used, s.lifetime_written_bytes, s.wear_percent, s.smart_passed,
                CASE WHEN ?1 IS NOT NULL THEN s.json END AS json
         FROM drives d LEFT JOIN smart_snapshots s ON s.rowid=(
             SELECT rowid FROM smart_snapshots WHERE serial=d.serial
             ORDER BY ts DESC,rowid DESC LIMIT 1
         )
         WHERE ?1 IS NULL OR d.serial=?1 ORDER BY d.serial`, serial);
    bool wear = column(db, "drive_daily", "wear_percent");
    foreach (ref d; list) {
        auto id = d["serial"].str;
        auto conf = c["drives"].field(id, driveDefaults());
        auto first = d["first_seen"].num;
        auto boundary = date(db.scalar(`SELECT min(ts) FROM drive_samples WHERE serial=?`, id).num(t));
        long sum(long start, bool exclude = true) {
            return db.scalar(`SELECT coalesce((
                     SELECT sum(written_delta) FROM drive_samples
                     WHERE serial=?1 AND ts>=?2 AND (?3=0 OR speedtest=0)
                 ),0) + coalesce((
                     SELECT sum(written_bytes-?3*coalesce(bytes,0))
                     FROM drive_daily LEFT JOIN excluded_daily USING(date,serial)
                     WHERE serial=?1 AND date>=?4 AND date<?5
                 ),0)`, id, start, exclude, date(start), boundary).num;
        }
        auto observed = observedTotal(db, id);
        auto b = baseline(db, id);
        auto state = b.field("state").textOf("none");
        auto lifetime = d["lifetime_written_bytes"];
        long total;
        long combined(long base, long origin) {
            return base+min(long.max-base, max(0L, observed-origin));
        }
        auto details = obj();
        details["state"] = state;
        if (b.nil) total = lifetime.nil ? sum(first, false) : lifetime.num;
        else {
            auto sm = b["smart_bytes"].num, ob = b["observed_bytes"].num;
            auto ps = b["provisional_smart"], po = b["provisional_observed"];
            total = state == "active" ? combined(sm, ob) : state == "rollback" ? combined(ps.num(sm), po.num(ob)) : observed;
            foreach (k; ["source", "generation", "provisional_smart", "provisional_observed", "diverged_since", "last_diverged_from", "last_diverged_to", "adopted_at"]) details[k] = b[k];
            details["smart_base"] = sm;
            details["observed_base"] = ob;
            details["observed_delta"] = max(0L, observed-ob);
            details["provisional_delta"] = po.nil ? J.init : J(max(0L, observed-po.num));
            details["smart_current"] = lifetime;
            details["diverged"] = b["diverged"].num != 0;
            details["last_verdict"] = J.init;
            try {
                details["last_verdict"] = db.scalar(`SELECT verdict FROM reconciliation_log WHERE serial=? AND verdict IN ('ok','diverged') ORDER BY ts DESC,rowid DESC LIMIT 1`, id);
            } catch (Exception) {
            }
        }
        d["combined"] = details;
        d["total"] = total;
        auto basis = b.nil || state == "active" ? total : lifetime.num(observed);
        auto est = calculate(t, first, d["capacity_bytes"], basis, conf["tbw"], [sum(t-DAY), sum(t-7*DAY), sum(t-30*DAY)]);
        foreach (k; ["source_kind", "tbw_url"]) est[k] = conf[k];
        d["estimate"] = est;
        d["name"] = conf["name"].str.length ? conf["name"] : d["model"];
        d["excluded"] = conf["excluded"];
        d["warning"] = d["temperature_c"].dbl >= conf["temperature"].num(c["temperature"].num)
            || d["percentage_used"].dbl(d["wear_percent"].dbl) >= conf["wear"].num(c["wear"].num)
            || d["smart_passed"].num(1) == 0 || d["exit_status"].num(-1) != 0;
        if (serial.nil) {
            d.object.remove("json");
            continue;
        }
        d["json"] = parseJSON(d["json"].textOf("null"));
        auto since = midnight(t)-29*DAY;
        auto wear_daily = wear ? "wear_percent" : "NULL AS wear_percent";
        auto wear_raw = wear ? `(SELECT coalesce(ss.wear_percent, ss.percentage_used) FROM smart_snapshots ss
                  WHERE ss.serial=?1
                    AND date(ss.ts+?4,'unixepoch')=date(drive_samples.ts+?4,'unixepoch')
                    AND (ss.wear_percent IS NOT NULL OR ss.percentage_used IS NOT NULL)
                  ORDER BY ss.ts DESC, ss.rowid DESC LIMIT 1) AS wear_percent` : "NULL AS wear_percent";
        d["daily"] = db.rows(`SELECT date,written_bytes,` ~ wear_daily ~ ` FROM drive_daily
                     WHERE serial=?1 AND date>=?2 AND date<?3
                     UNION ALL
                     SELECT date(ts+?4,'unixepoch') day,sum(written_delta),` ~ wear_raw ~ `
                     FROM drive_samples WHERE serial=?1 AND ts>=?5 GROUP BY day ORDER BY 1 DESC`, id, date(since), boundary, offset(), since);
        J optional(string sql) {
            try {
                return J(db.rows(sql, id));
            } catch (Exception) {
                return arr();
            }
        }
        d["baseline_history"] = optional(`SELECT ` ~ BASELINE_COLS ~ ` FROM drive_baseline WHERE serial=? ORDER BY generation`);
        d["reconciliation"] = optional(`SELECT ts,delta_smart,delta_observed,verdict FROM reconciliation_log
                 WHERE serial=? ORDER BY ts DESC,rowid DESC LIMIT 10`);
        d["events"] = optional(`SELECT ts,kind,detail FROM drive_events
                 WHERE serial=? ORDER BY ts DESC,rowid DESC LIMIT 20`);
    }
    if (serial.nil) return J(list);
    enforce(list.length, "unknown serial");
    return list[0];
}

J info(DB db, Config c) {
    auto v = obj(), counts = obj();
    foreach (name; ["drives", "drive_samples", "drive_daily", "excluded_daily", "process_samples", "process_daily", "smart_snapshots", "speedtests", "drive_baseline", "reconciliation_log", "reconciliation_daily", "drive_events"]) {
        try {
            counts[name] = db.scalar(`SELECT count(*) FROM ` ~ name);
        } catch (Exception) {
            counts[name] = 0;
        }
    }
    v["bytes"] = getSize(c.db_path);
    v["counts"] = counts;
    v["last"] = db.scalar(`SELECT max(last_seen) FROM drives`);
    return v;
}

J findDrive(DB db, string key) {
    auto r = db.rows(`SELECT model,capacity_bytes FROM drives WHERE serial=?1`, key);
    if (!r.length) r = db.rows(`SELECT model,capacity_bytes FROM drives WHERE device_name=?1 ORDER BY last_seen DESC LIMIT 1`, key);
    enforce(r.length, "unknown drive: " ~ key);
    return r[0];
}

// ===== CLI reports
string display(J v) {
    if (v.nil) return "-";
    if (v.type == JSONType.string) {
        string result;
        foreach (dchar c; v.str) if (!controlChar(c)) result ~= c;
        return result;
    }
    return v.type == JSONType.float_ ? format("%.2f", v.dbl) : encode(v);
}

private string wearDisplay(double value) {
    import std.array : replicate;
    if (value < 0) return "-" ~ wearDisplay(-value);
    auto parts = decimal(value).split("e");
    if (parts.length == 1) return parts[0].chomp(".0") ~ "%";
    auto digits = parts[0].replace(".", "");
    auto point = to!int(parts[1]) + 1;
    if (point <= 0) return "0." ~ "0".replicate(-point) ~ digits ~ "%";
    // Positive exponents start at 16, so all significant digits are integral.
    return digits ~ "0".replicate(point - digits.length) ~ "%";
}

unittest {
    assert(wearDisplay(1e-6) == "0.000001%");
    assert(wearDisplay(1e16) == "10000000000000000%");
    assert(wearDisplay(1.23e20) == "123000000000000000000%");
}

void cli(string cmd, Config c) {
    auto db = reader(c);
    scope (exit) db.close();
    if (cmd == "status") {
        auto i = info(db, c);
        auto t = i["last"].num, seconds = t-midnight(t);
        auto last = i["last"].nil ? "-" : format("%s %02d:%02d:%02d", date(t), seconds/3600, seconds/60%60, t%60);
        writefln("Drives: %s  Last collection: %s  Database: %s bytes", i["counts"]["drives"], last, i["bytes"]);
        return;
    }
    foreach (d; drives(db, c.settings, J.init, now()).array) {
        auto e = d["estimate"];
        if (cmd == "drives") {
            auto wear = d["percentage_used"].otherwise(d["wear_percent"]);
            auto w = wear.nil ? "-" : wearDisplay(wear.dbl);
            writefln("%s %s capacity=%s B written=%s B wear=%s", display(d["serial"]), display(d["model"]), display(d["capacity_bytes"]), d["total"], w);
        } else writefln("%s 7d=%s B/day days=%s ETA=%s (%s)", display(d["serial"]), display(e["average"][1]), display(e["days"]), display(e["eta"]), e["tbw"].nil ? "capacity × 600 assumption" : e["source_kind"].textOf == "estimated" ? "estimated TBW" : "TBW");
    }
}

// ===== Database test fixtures
version (unittest) {
    struct Fixture {
        DB conn;
        string id;
        long t;
        J c;
        this(string serial, string path = ":memory:") {
            conn = initialize(path);
            id = serial;
            t = midnight(now());
            c = defaults();
        }

        void record(long seconds, long duw) {
            auto j = parseJSON(`{"model_name":"ACME NVMe","nvme_smart_health_information_log":{"percentage_used":5}}`);
            j["serial_number"] = id;
            j["nvme_smart_health_information_log"]["data_units_written"] = duw;
            snapshot(conn, t+seconds, "nvme0n1", parseSmart("nvme0n1", 0, j));
        }

        void add(long seconds, long bytes) {
            samples(conn, t+seconds, [Sample(id, bytes, 0, false)]);
        }

        J current() {
            return baseline(conn, id);
        }

        J detail(long seconds) {
            return drives(conn, c, J(id), t+seconds);
        }

        void grow(long seconds, long i) {
            add(seconds, step);
            record(seconds, 1000+4096*i);
        }
    }
    enum step = 4096L*512000;
}

// ===== retention
unittest {
    auto f = Fixture("A");
    f.c["raw_days"] = 1;
    snapshot(f.conn, f.t-3*DAY, "sda", parseSmart("sda", 0, parseJSON(`{"serial_number":"A"}`)));
    foreach (age; [3, 2, 0]) samples(f.conn, f.t-age*DAY, [Sample("A", 100, 20, age == 3)]);
    foreach (i; 0..2) cleanup(f.conn, f.t, f.c);
    auto d = f.detail(0);
    assert(d["total"].num == 300 && d["daily"].array.length == 3 && d["estimate"]["average"][1].dbl == 200.0/3);
}

// ===== process_archive_does_not_double_count
unittest {
    auto f = Fixture("");
    f.c["raw_days"] = 1;
    f.c["process_days"] = 7;
    foreach (age; [0, 1, 2, 8]) samples(f.conn, f.t-age*DAY, null, [Process("writer", "/bin/writer") : 20L]);
    foreach (i; 0..2) cleanup(f.conn, f.t, f.c);
    assert(processes(f.conn, f.t, "today")[0]["bytes"].num == 20);
    assert(processes(f.conn, f.t, "30d")[0]["bytes"].num == 60);
}

// ===== baseline_adoption_without_double_count
unittest {
    auto f = Fixture("N1");
    f.add(0, 500);
    f.record(60, 2000);
    auto b = f.current();
    assert(b["state"].str == "active" && b["smart_bytes"].num == 1024000000 && b["observed_bytes"].num == 500);
    assert(f.detail(60)["total"].num == 1024000000);
    f.add(120, 1000);
    f.record(120, 2000);
    assert(f.detail(120)["total"].num == 1024001000);
    b = f.current();
    assert(b["generation"].num == 1 && b["smart_bytes"].num == 1024000000 && b["observed_bytes"].num == 500);
}

// ===== baseline_conflict_and_recovery
unittest {
    auto f = Fixture("C1");
    f.add(0, 3*GIB);
    f.record(60, 1000);
    assert(f.current()["state"].str == "conflict");
    auto d = f.detail(60);
    assert(d["total"].num == 3*GIB && d["combined"]["state"].str == "conflict");
    f.record(120, 10000);
    assert(f.current()["state"].str == "active" && f.detail(120)["total"].num == 5120000000);
}

// ===== baseline_rollback_and_readopt
unittest {
    auto f = Fixture("R1");
    f.record(0, 2000);
    f.record(60, 1000);
    assert(f.current()["state"].str == "rollback" && f.detail(60)["total"].num == 1024000000);
    foreach (i; 1..4) f.grow(60*i, i);
    auto b = f.current();
    assert(b["generation"].num == 2 && b["state"].str == "active");
    assert(b["smart_bytes"].num == 512000000+3*step && f.detail(180)["total"].num == 512000000+3*step);
}

// ===== baseline_rollback_and_readopt_with_new_unit
unittest {
    auto f = Fixture("R3");
    Smart s;
    s.serial = f.id;
    s.source = "sata";
    s.calibrated = true;
    s.unit = 16777216;
    s.total = 10*GIB;
    reconcile(f.conn, f.t, s, J(0));
    assert(f.current()["unit_bytes"].num == 16777216);
    s.unit = 512;
    s.total = GIB;
    reconcile(f.conn, f.t+60, s, J(0));
    assert(f.current()["state"].str == "rollback");
    foreach (i; 1..4) {
        s.total = (i+1)*GIB;
        reconcile(f.conn, f.t+60*(i+1), s, J(i*GIB));
    }
    auto b = f.current();
    assert(b["generation"].num == 2 && b["state"].str == "active");
    assert(b["unit_bytes"].num == 512, "readopt must use the new unit");
}

// ===== rollback_streak_resets_on_stalled_judgment
unittest {
    auto f = Fixture("R2");
    f.record(0, 2000);
    f.record(60, 1000);
    assert(f.current()["state"].str == "rollback");
    foreach (i; 1..3) f.grow(60+60*i, i);
    assert(f.current()["ok_streak"].num == 2);
    f.add(300, GIB);
    f.record(300, 1000+4096*2);
    assert(f.current()["state"].str == "rollback" && f.current()["ok_streak"].num == 0);
    foreach (i; 3..5) f.grow(240+60*i, i);
    assert(f.current()["state"].str == "rollback");
    f.grow(660, 5);
    assert(f.current()["generation"].num == 2 && f.current()["state"].str == "active");
}

// ===== divergence_episode_is_tracked_on_baseline
unittest {
    auto f = Fixture("E1");
    f.record(0, 2000);
    f.add(60, step);
    f.record(60, 2000+4096*32);
    auto b = f.current();
    assert(b["diverged"].num && b["diverged_since"].num == f.t+60);
    f.add(120, step);
    f.record(120, 2000+4096*33);
    b = f.current();
    assert(!b["diverged"].num && b["diverged_since"].nil);
    assert(b["last_diverged_from"].num == f.t+60 && b["last_diverged_to"].num == f.t+120);
    assert(f.detail(120)["combined"]["last_diverged_from"].num == f.t+60);
    f.record(180, 1000);
    assert(f.current()["state"].str == "rollback");
    foreach (i; 1..4) f.grow(180+60*i, i);
    b = f.current();
    assert(b["generation"].num == 2 && b["state"].str == "active");
    assert(b["last_diverged_from"].num == f.t+60 && b["last_diverged_to"].num == f.t+120);
}

// ===== reconciliation_thresholds
unittest {
    auto f = Fixture("D1");
    f.record(0, 2000);
    f.add(60, 100);
    f.record(60, 2001);
    auto b = f.current();
    assert(b["ref_smart"].num == 1024000000 && !b["diverged"].num);
    f.add(120, step);
    f.record(120, 2001+4096*32);
    assert(f.current()["diverged"].num);
    assert(f.conn.scalar("SELECT verdict FROM reconciliation_log WHERE serial='D1' ORDER BY rowid DESC LIMIT 1").str == "diverged");
}

// ===== rollback_provisional_pairs_last_good_reading
unittest {
    auto f = Fixture("P1");
    f.record(0, 2000);
    f.add(30, 500000000);
    f.record(60, 2000);
    f.add(90, 300000000);
    f.record(120, 1000);
    auto b = f.current();
    assert(b["state"].str == "rollback" && b["provisional_smart"].num == 1024000000 && b["provisional_observed"].num == 500000000);
    assert(f.detail(120)["total"].num == 1324000000);
}

// ===== rollback_stalled_smart_never_readopts
unittest {
    auto f = Fixture("S1");
    f.record(0, 2000);
    f.record(60, 1000);
    foreach (i; 1..4) {
        f.add(60*i, GIB);
        f.record(60*i, 1000);
    }
    assert(f.current()["generation"].num == 1 && f.current()["state"].str == "rollback");
}

// ===== divergence_boundary_is_strict
unittest {
    auto f = Fixture("B1");
    f.record(0, 2000);
    f.add(60, step+GIB);
    f.record(60, 2000+4096);
    assert(!f.current()["diverged"].num);
    f.add(120, step+2*GIB);
    f.record(120, 2000+8192);
    assert(f.current()["diverged"].num);
}

// ===== adoption_survives_reopen
unittest {
    import core.sys.posix.unistd : getpid;
    auto p = format("perennis-test-%d", getpid());
    auto f = Fixture("M1", p);
    f.record(0, 2000);
    f.conn.close();
    scope (exit) std.file.remove(p);
    f.conn = initialize(p);
    scope (exit) f.conn.close();
    f.add(60, 777);
    f.record(60, 2000);
    auto b = f.current();
    assert(b["generation"].num == 1 && b["smart_bytes"].num == 1024000000 && b["observed_bytes"].num == 0);
}

// ===== daily_wear_rollup
unittest {
    auto f = Fixture("W1");
    f.c["raw_days"] = 1;
    auto j = parseJSON(`{"serial_number":"W1","model_name":"ACME NVMe","nvme_smart_health_information_log":{"data_units_written":2000,"percentage_used":5}}`);
    auto s = parseSmart("nvme0n1", 0, j);
    s.used = 42;
    snapshot(f.conn, f.t-2*DAY, "nvme0n1", s);
    f.add(-2*DAY, 100);
    j["nvme_smart_health_information_log"] = parseJSON(`{"data_units_written":2001}`);
    snapshot(f.conn, f.t-2*DAY+3600, "nvme0n1", parseSmart("nvme0n1", 0, j));
    cleanup(f.conn, f.t, f.c);
    assert(f.conn.scalar("SELECT wear_percent FROM drive_daily WHERE serial='W1'").dbl == 42);
    assert(f.detail(0)["daily"][0]["wear_percent"].dbl == 42);
}
