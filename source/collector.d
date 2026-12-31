module collector;
import jsonwriter, db, sqlite, smart, diskstats, procio, config, control, fio, timeutil;
import std.socket, std.file, std.path, std.stdio;
import core.thread, core.sync.mutex, core.sync.condition, core.time, core.sys.posix.sys.stat;

// ===== Counters shared by the polling and SMART threads
ulong delta(ulong a, ulong b) {
    if (b <= a) return 0;
    return b-a > ulong.max/512 ? ulong.max : (b-a)*512;
}

struct Previous {
    string serial;
    Sectors sectors;
}

final class State {
    string[string] names;
    Previous[string] previous;
    string active;
    bool[string] pending;
    Snapshot processes;
    long lastPoll;
    J settings;
    void append(ref Sample[] values, string device, string id, Sectors cur) {
        auto prev = device in previous;
        if (!prev || prev.serial != id) return;
        bool test = active == "*" || active == id || (id in pending) || ("*" in pending);
        values ~= Sample(id, delta(prev.sectors.written, cur.written), delta(prev.sectors.read, cur.read), test);
    }

    void poll(DB conn, J c) {
        auto t = now();
        auto current = procio.scan();
        Previous[string] next;
        Sample[] values;
        auto disks = diskstats.scan();
        foreach (device; disks.keys.sort) {
            auto id = names.get(device, "");
            if (!id.length || c["drives"].field(id).field("excluded").yes) continue;
            append(values, device, id, disks[device]);
            next[device] = Previous(id, disks[device]);
        }
        samples(conn, t, values, procio.delta(processes, current, lastPoll));
        pending = null;
        previous = next;
        processes = current;
        lastPoll = t;
    }

    void refresh(DB conn) {
        auto disks = diskstats.scan();
        foreach (device; disks.keys.sort) {
            auto s = getSmart(device);
            synchronized (this) {
                auto id = s.serial;
                names[device] = id;
                if (settings["drives"].field(id).field("excluded").yes) continue;
                auto scan = diskstats.scan();
                enforce(device in scan, "device missing from diskstats");
                Sample[] values;
                append(values, device, id, scan[device]);
                if (values.length) samples(conn, now(), values);
                previous[device] = Previous(id, scan[device]);
                snapshot(conn, now(), device, s, J(observedTotal(conn, id)));
            }
        }
        synchronized (this) foreach (k; names.keys) if (k !in disks) names.remove(k);
    }

    void counters(DB conn) {
        string day;
        auto last = MonoTime.currTime;
        bool first = true;
        while (true) {
            J c;
            synchronized (this) c = settings;
            if (first || (MonoTime.currTime-last).total!"seconds" >= c["counter_sec"].num) {
                try {
                    synchronized (this) poll(conn, c);
                } catch (Exception e) {
                    stderr.writeln("counter: ", e.msg);
                }
                first = false;
                last = MonoTime.currTime;
            }
            if (date(now()) != day) try {
                cleanup(conn, now(), c);
                day = date(now());
            }
                catch (Exception e) {
                    stderr.writeln("cleanup: ", e.msg);
                }
            Thread.sleep(1.seconds);
        }
    }

    // ===== Map the pinned filesystem to a physical device when possible
    J resolve(string path) {
        stat_t st;
        if (stat(path.toStringz, &st) != 0) return J.init;
        auto dev = st.st_dev;
        auto major = ((dev >> 8)&0xfff)|((dev >> 32)&0xfffff000);
        auto minor = (dev&255)|((dev >> 12)&0xffffff00);
        try {
            auto p = canonical(format("/sys/dev/block/%d:%d", major, minor));
            while (p != "/") {
                if (auto id = baseName(p) in names) return J(*id);
                p = dirName(p);
            }
        } catch (Exception) {
        }
        return J.init;
    }
    Mutex busy;
    this(J c) {
        settings = c;
        busy = new Mutex;
    }

    void speedtest(Socket s, J j, string path) {
        try {
            enforce(busy.tryLock(), "test in progress");
            scope (exit) busy.unlock();
            auto plan = validateJob(j);
            J id;
            synchronized (this) {
                id = resolve(plan.dir);
                active = id.textOf("*");
            }
            auto t = now();
            Metrics m;
            try {
                m = runJob(j, plan);
            }
            finally {
                synchronized (this) {
                    pending[active] = true;
                    active = null;
                }
            }
            auto conn = new DB(path);
            scope (exit) conn.close();
            speed(conn, t, id, j, plan.bs, plan.estimate, m.bw, m.iops);
            reply(s);
        } catch (Exception e) {
            reply(s, e.msg);
        }
    }

    void launch(Socket s, J j, string path) {
        new Thread({
            speedtest(s, j, path);
        }).start();
    }
}

// ===== Control listener and serialized refresh queue
void reply(Socket s, string error = null) {
    scope (exit) s.close();
    auto v = obj();
    v["ok"] = error is null;
    if (error !is null) v["error"] = error;
    try {
        writeAll(s, encode(v) ~ "\n");
    } catch (Exception) {
    }
}

struct Event {
    Socket socket;
    bool reload;
}

final class Queue {
    Mutex lock;
    Condition ready;
    Event[] events;
    this() {
        lock = new Mutex;
        ready = new Condition(lock);
    }

    Event next(Duration wait) {
        synchronized (lock) {
            if (!events.length && wait > Duration.zero) ready.wait(wait);
            if (!events.length) return Event.init;
            auto e = events[0];
            events = events[1..$];
            return e;
        }
    }

    void listen(Socket listener, State state, string path) {
        while (true) {
            Socket s;
            try {
                s = listener.accept();
                auto j = request(frame(s, 5));
                auto cmd = j["cmd"].str;
                if (cmd == "speedtest") {
                    j.object.remove("cmd");
                    state.launch(s, j, path);
                }
                else synchronized (lock) {
                    events ~= Event(s, cmd == "config_reload");
                    ready.notify();
                }
            } catch (Exception e) {
                if (s) reply(s, e.msg);
            }
        }
    }
}

// ===== Service startup
void runCollector(string path) {
    Config c;
    try {
        c = Config.load(path);
    }
    catch (Exception e) {
        stderr.writeln("Using defaults: ", e.msg);
        c.settings = defaults();
    }
    auto conn = initialize(c.db_path);
    auto addr = new UnixAddress(c.socket_path);
    stat_t st;
    if (lstat(c.socket_path.toStringz, &st) == 0 && S_ISSOCK(st.st_mode)) {
        auto probe = unixSocket();
        scope (exit) probe.close();
        bool live;
        try {
            probe.connect(addr);
            live = true;
        } catch (Exception) {
        }
        enforce(!live, "already running");
        std.file.remove(c.socket_path);
    }
    auto listener = unixSocket();
    listener.bind(addr);
    listener.listen(128);
    enforce(chmod(c.socket_path.toStringz, octal!660) == 0, "socket permissions");
    auto state = new State(c.settings);
    auto queue = new Queue;
    auto worker = new Thread({
        queue.listen(listener, state, c.db_path);
    });
    worker.isDaemon = true;
    worker.start();
    state.refresh(conn);
    auto counters = new DB(c.db_path);
    new Thread({
        state.counters(counters);
    }).start();
    auto last = MonoTime.currTime;
    while (true) {
        auto e = queue.next(state.settings["smart_sec"].num.seconds-(MonoTime.currTime-last));
        if (e.reload) {
            try {
                auto settings = Config.load(path).settings;
                synchronized (state) state.settings = settings;
                reply(e.socket);
                e.socket = null;
            } catch (Exception err) {
                reply(e.socket, err.msg);
                continue;
            }
        }
        try {
            state.refresh(conn);
            if (e.socket) reply(e.socket);
        }
        catch (Exception err) {
            if (e.socket) reply(e.socket, err.msg);
            else stderr.writeln("SMART: ", err.msg);
        }
        last = MonoTime.currTime;
    }
}

unittest {
    assert(delta(22, 1) == 0 && delta(1, 3) == 1024);
}
