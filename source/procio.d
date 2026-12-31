module procio;
import std.string, std.conv, std.file, std.path, std.algorithm, std.exception;
struct Process {
    string name, exe;
}

struct Identity {
    uint pid;
    ulong ticks;
}

struct Entry {
    Process process;
    real bytes = 0;
    long started;
}

alias Snapshot = Entry[Identity];
alias Totals = long[Process];

// ===== /proc snapshots keyed by PID and start ticks
Snapshot scan() {
    long boot;
    foreach (line; readText("/proc/stat").splitLines) if (line.startsWith("btime ")) boot = to!long(line[6..$].strip);
    enforce(boot, "invalid btime");
    Snapshot result;
    foreach (dir; dirEntries("/proc", SpanMode.shallow)) try {
        auto pid = to!uint(baseName(dir.name));
        auto stat = readText(dir.name ~ "/stat");
        auto a = stat.indexOf('('), b = stat.lastIndexOf(')');
        if (a < 0 || b <= a) continue;
        auto fields = stat[b+1..$].split;
        if (fields.length <= 19) continue;
        auto start = to!ulong(fields[19]);
        auto name = stat[a+1..b], exe = readLink(dir.name ~ "/exe");
        if (name == "perennis" || baseName(exe) == "perennis") continue;
        auto io = readText(dir.name ~ "/io").splitLines;
        real value(string key) {
            foreach (l; io) if (l.startsWith(key)) return to!real(l[key.length..$].strip);
            throw new Exception("missing counter");
        }
        result[Identity(pid, start)] = Entry(Process(name, exe), value("write_bytes:")-value("cancelled_write_bytes:"), boot+cast(long)(start/100));
    } catch (Exception) {
    }
    return result;
}

// ===== Ignore disappearing processes and previously missed old processes
Totals delta(Snapshot old, Snapshot current, long last) {
    Totals totals;
    if (old.length) foreach (id, item; current) {
        auto prev = id in old;
        if (!prev && item.started < last) continue;
        auto diff = item.bytes-(prev ? prev.bytes : 0);
        if (diff > 0) totals[item.process] += cast(long) diff;
    }
    return totals;
}

unittest {
    Snapshot snap(int n) {
        return [Identity(2, 3) : Entry(Process("a", "b"), n, 9)];
    }
    assert(!delta(snap(3), snap(-2), 10).length && !delta(snap(1), null, 10).length);
    assert(!delta(snap(1), [Identity(2, 4) : snap(4).values[0]], 10).length);
    assert(delta(snap(-2), snap(4), 10).values == [6L]);
}

unittest {
    Entry entry(int n, int t) {
        return Entry(Process("a", "b"), n, t);
    }
    auto old = [Identity(1, 10) : entry(1, 8)];
    auto cur = [Identity(1, 300) : entry(4, 10), Identity(2, 400) : entry(7, 11), Identity(3, 200) : entry(12, 9), Identity(4, 500) : entry(-2, 12)];
    assert(!delta(null, cur, 10).length && delta(old, cur, 10).values == [11L]);
}
