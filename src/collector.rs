// ============================================================
// collector
// ============================================================
use crate::{
    config::{Config, Settings},
    control::{self, Request},
    db, diskstats, procio, smart,
    timeutil::*,
    Result,
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::Path,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
type Names = HashMap<String, String>;
#[derive(Default)]
struct State {
    names: Names,
    active: Option<String>,
    pending: HashSet<String>,
    counter: Counter,
}
type Shared = Arc<Mutex<State>>;
fn refresh(db: &Connection, c: &Settings, state: &Shared) -> Result<()> {
    // Per device: read SMART, then immediately fold that drive's
    // diskstats delta in (sync_drive) before moving to the next
    // device, so a baseline adoption pairs the SMART total with an
    // observed total sampled at the same instant (DESIGN §11.2).
    // Batching all SMART reads first would skew the pairs by the
    // other drives' smartctl runtimes.
    let devices: Vec<String> = diskstats::scan()?.keys().cloned().collect();
    let mut seen = HashSet::new();
    for device in &devices {
        let s = smart::get(device);
        seen.insert(device.clone());
        let mut guard = state.lock().unwrap();
        guard.names.insert(device.clone(), s.serial.clone());
        if !c.drives.get(&s.serial).is_some_and(|d| d.excluded) {
            let hint = guard.sync_drive(db, device, &s.serial)?;
            db::snapshot(db, now(), device, &s, Some(hint))?;
        }
    }
    state.lock().unwrap().names.retain(|d, _| seen.contains(d));
    Ok(())
}
fn delta(a: u64, b: u64) -> u64 {
    b.saturating_sub(a).saturating_mul(512)
}
#[derive(Default)]
struct Counter {
    previous: HashMap<String, (String, u64, u64)>,
    processes: procio::Snapshot,
    last_poll: i64,
}
impl State {
    fn poll(&mut self, db: &Connection, c: &Settings) -> Result<()> {
        let polled_at = now();
        let processes = procio::scan()?;
        let mut next = HashMap::new();
        let mut values = vec![];
        for (device, (w, r)) in diskstats::scan()? {
            let Some(id) = self.names.get(&device) else {
                continue;
            };
            if c.drives.get(id).is_some_and(|d| d.excluded) {
                continue;
            }
            if let Some((prev, a, b)) = self.counter.previous.get(&device) {
                if prev == id {
                    let test = self.active.as_ref().is_some_and(|s| s == "*" || s == id)
                        || self.pending.contains(id)
                        || self.pending.contains("*");
                    values.push((id.clone(), delta(*a, w), delta(*b, r), test));
                }
            }
            next.insert(device, (id.clone(), w, r));
        }
        db::samples(
            db,
            polled_at,
            &values,
            procio::delta(&self.counter.processes, &processes, self.counter.last_poll),
        )?;
        self.pending.clear();
        self.counter.previous = next;
        self.counter.processes = processes;
        self.counter.last_poll = polled_at;
        Ok(())
    }
    // Fold one drive's pending diskstats delta into the database and
    // return its observed total. Used at SMART collection time so the
    // baseline logic sees a current observed value. Process attribution
    // stays with the periodic poll; only the drive delta is folded in.
    // The counter advances only after the delta is persisted, and any
    // failure aborts the refresh: running the baseline machinery on a
    // stale observed total could double-count writes.
    fn sync_drive(&mut self, db: &Connection, device: &str, serial: &str) -> Result<i64> {
        let scan = diskstats::scan()?;
        let (w, r) = *scan
            .get(device)
            .ok_or("device missing from diskstats")?;
        match self.counter.previous.get(device) {
            // First contact for this drive: set its reference from the
            // scan taken right after its SMART read (no delta is
            // recorded for the span before startup).
            None => {
                self.counter
                    .previous
                    .insert(device.to_string(), (serial.to_string(), w, r));
            }
            Some((prev, a, b)) if prev == serial => {
                let test = self.active.as_ref().is_some_and(|s| s == "*" || s == serial)
                    || self.pending.contains(serial)
                    || self.pending.contains("*");
                let values = vec![(serial.to_string(), delta(*a, w), delta(*b, r), test)];
                db::samples(db, now(), &values, Default::default())?;
                self.counter
                    .previous
                    .insert(device.to_string(), (serial.to_string(), w, r));
            }
            // A different drive now answers to this device name:
            // re-origin without recording a delta.
            Some(_) => {
                self.counter
                    .previous
                    .insert(device.to_string(), (serial.to_string(), w, r));
            }
        }
        db::observed_total(db, serial)
    }
}
fn resolve(path: &Path, names: &Names) -> Option<String> {
    let dev = path.metadata().ok()?.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xfffff000);
    let minor = (dev & 255) | ((dev >> 12) & 0xffffff00);
    let p = fs::canonicalize(format!("/sys/dev/block/{major}:{minor}")).ok()?;
    p.ancestors()
        .find_map(|a| names.get(a.file_name()?.to_str()?).cloned())
}
enum Event {
    Refresh(UnixStream),
    Reload(UnixStream),
}
fn reply(mut s: UnixStream, r: Result<()>) {
    let v = match r {
        Ok(()) => json!({"ok":true}),
        Err(e) => json!({"ok":false,"error":e.to_string()}),
    };
    let _ = writeln!(s, "{v}");
}

// ============================================================
// Control socket
// ============================================================
fn listen(listener: UnixListener, tx: mpsc::Sender<Event>, state: Shared, path: String) {
    let busy = Arc::new(Mutex::new(()));
    for stream in listener.incoming().flatten() {
        match control::receive(&stream, 5) {
            Ok(Request::SmartRefresh) => {
                let _ = tx.send(Event::Refresh(stream));
            }
            Ok(Request::ConfigReload) => {
                let _ = tx.send(Event::Reload(stream));
            }
            Ok(Request::Speedtest(job)) => {
                let state = state.clone();
                let path = path.clone();
                let busy = busy.clone();
                thread::spawn(move || {
                    let result = (|| -> Result<()> {
                        let _lock = busy.try_lock().map_err(|_| "test in progress")?;
                        let plan = job.validate()?;
                        let serial = resolve(&plan.dir, &state.lock().unwrap().names);
                        let key = serial.clone().unwrap_or_else(|| "*".into());
                        state.lock().unwrap().active = Some(key.clone());
                        let t = now();
                        let result = job.run(&plan);
                        {
                            let mut g = state.lock().unwrap();
                            g.active = None;
                            g.pending.insert(key);
                        }
                        db::speed(
                            &db::open(&path)?,
                            t,
                            serial.as_deref(),
                            &job,
                            &plan,
                            result?,
                        )
                    })();
                    reply(stream, result);
                });
            }
            Err(e) => reply(stream, Err(e)),
        }
    }
}

// ============================================================
// Service startup
// ============================================================
pub fn run(path: &Path) -> Result<()> {
    let c = Config::load(path).unwrap_or_else(|e| {
        eprintln!("Using defaults: {e}");
        Config::default()
    });
    let db = db::init(&c.db_path)?;
    let socket = Path::new(&c.socket_path);
    if fs::symlink_metadata(socket).is_ok_and(|m| m.file_type().is_socket()) {
        if UnixStream::connect(socket).is_ok() {
            return Err("already running".into());
        }
        fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, fs::Permissions::from_mode(0o660))?;
    let state = Shared::default();
    let worker = state.clone();
    let (tx, rx) = mpsc::channel();
    let database = c.db_path.clone();
    thread::spawn(move || listen(listener, tx, worker, database));
    let mut settings = c.settings;
    refresh(&db, &settings, &state)?;
    let current = Arc::new(Mutex::new(settings.clone()));
    let shared = current.clone();
    let worker = state.clone();
    let counters = db::open(&c.db_path)?;
    thread::spawn(move || {
        let mut last = None;
        let mut day = String::new();
        loop {
            let c = shared.lock().unwrap().clone();
            if last.is_none_or(|t: Instant| t.elapsed().as_secs() >= c.counter_sec as u64) {
                let result = worker.lock().unwrap().poll(&counters, &c);
                if let Err(e) = result {
                    eprintln!("counter: {e}")
                }
                last = Some(Instant::now());
            }
            if date(now()) != day {
                match db::cleanup(&counters, now(), &c) {
                    Ok(()) => day = date(now()),
                    Err(e) => eprintln!("cleanup: {e}"),
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    let mut last = Instant::now();
    loop {
        let wait = Duration::from_secs(settings.smart_sec.into()).saturating_sub(last.elapsed());
        let stream = match rx.recv_timeout(wait) {
            Ok(Event::Reload(s)) => {
                match Config::load(path) {
                    Ok(new) => {
                        settings = new.settings;
                        *current.lock().unwrap() = settings.clone();
                        reply(s, Ok(()));
                    }
                    Err(e) => {
                        reply(s, Err(e));
                        continue;
                    }
                }
                None
            }
            Ok(Event::Refresh(s)) => Some(s),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return Err("socket listener stopped".into()),
        };
        let result = refresh(&db, &settings, &state);
        last = Instant::now();
        if let Some(s) = stream {
            reply(s, result)
        } else if let Err(e) = result {
            eprintln!("SMART: {e}")
        }
    }
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn reset() {
    assert_eq!(delta(22, 1), 0);
    assert_eq!(delta(1, 3), 1024)
}
