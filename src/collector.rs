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
}
type Shared = Arc<Mutex<State>>;
fn refresh(db: &Connection, c: &Settings, state: &Shared) -> Result<()> {
    let mut names = Names::new();
    for device in diskstats::scan()?.keys() {
        let s = smart::get(device);
        if !c.drives.get(&s.serial).is_some_and(|d| d.excluded) {
            db::snapshot(db, now(), device, &s)?;
        }
        names.insert(device.clone(), s.serial);
    }
    state.lock().unwrap().names = names;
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
impl Counter {
    fn poll(&mut self, db: &Connection, c: &Settings, state: &Shared) -> Result<()> {
        let polled_at = now();
        let processes = procio::scan()?;
        let mut next = HashMap::new();
        let mut values = vec![];
        let mut guard = state.lock().unwrap();
        for (device, (w, r)) in diskstats::scan()? {
            let Some(id) = guard.names.get(&device) else {
                continue;
            };
            if c.drives.get(id).is_some_and(|d| d.excluded) {
                continue;
            }
            if let Some((prev, a, b)) = self.previous.get(&device) {
                if prev == id {
                    let test = guard.active.as_ref().is_some_and(|s| s == "*" || s == id)
                        || guard.pending.contains(id)
                        || guard.pending.contains("*");
                    values.push((id.clone(), delta(*a, w), delta(*b, r), test));
                }
            }
            next.insert(device, (id.clone(), w, r));
        }
        db::samples(
            db,
            polled_at,
            &values,
            procio::delta(&self.processes, &processes, self.last_poll),
        )?;
        guard.pending.clear();
        self.previous = next;
        self.processes = processes;
        self.last_poll = polled_at;
        Ok(())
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
        let mut counter = Counter::default();
        let mut last = None;
        let mut day = String::new();
        loop {
            let c = shared.lock().unwrap().clone();
            if last.is_none_or(|t: Instant| t.elapsed().as_secs() >= c.counter_sec as u64) {
                if let Err(e) = counter.poll(&counters, &c, &worker) {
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
