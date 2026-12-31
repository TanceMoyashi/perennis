module fio;
import jsonwriter, smart, timeutil, std.file, std.path, std.typecons, std.math;
import core.sys.posix.sys.stat, core.sys.posix.unistd, core.sys.posix.fcntl;
import core.sys.posix.stdlib : realpath;
import core.stdc.stdlib : free;

// ===== Job schema and limits
string canonical(string path) {
    enforce(path.length && !path.canFind('\0'), "invalid directory");
    auto p = enforce(realpath(path.toStringz, null), "invalid directory");
    scope (exit) free(p);
    return p.fromStringz.idup;
}

J job(J input) {
    auto j = parseJSON(`{"directory":"","kind":"","size_bytes":1073741824,"runtime_sec":30,"numjobs":1,"confirm_write":false}`);
    foreach (k, v; input.object) {
        enforce(k in j.object, "unknown field " ~ k);
        if (k == "confirm_write") enforce(v.yes || v.type == JSONType.false_, "invalid confirmation");
        else if (k == "directory" || k == "kind") enforce(v.type == JSONType.string, "invalid string");
        else enforce(v.num(-1) >= 0 && (k == "size_bytes" || v.num <= uint.max), "invalid limits");
        j[k] = v;
    }
    return j;
}

struct Plan {
    string dir, rw;
    long bs, estimate;
}

Plan validateJob(J j) {
    auto modes = ["seq_read" : "read", "seq_write" : "write", "rand_read" : "randread", "rand_write" : "randwrite"];
    auto rw = modes.get(j["kind"].str, "");
    enforce(rw.length, "invalid kind");
    auto bs = rw.startsWith("rand") ? 4096 : 1 << 20;
    auto size = j["size_bytes"].num, runtime = j["runtime_sec"].num, n = j["numjobs"].num;
    enforce(size >= bs && size <= 16L << 30 && runtime >= 1 && runtime <= 120 && n >= 1 && n <= 4, "invalid limits");
    auto path = j["directory"].str;
    auto dir = canonical(path);
    enforce(path.isAbsolute && dir.isDir, "invalid directory");
    foreach (root; ["/dev", "/proc", "/sys"]) enforce(dir != root && !dir.startsWith(root ~ "/"), "invalid directory");
    bool writing = rw.endsWith("write");
    enforce(!writing || j["confirm_write"].yes, "confirmation required");
    return Plan(dir, rw, bs, writing ? size*n : 0);
}

alias Metrics = Tuple!(long, "bw", double, "iops");
Metrics metrics(J v, bool writing) {
    auto a = v.field("jobs");
    enforce(a.type == JSONType.array && a.array.length, "missing bandwidth");
    auto first = a[0];
    enforce(!first.field("error").num, "fio job failed");
    auto r = first.field(writing ? "write" : "read");
    auto bw = r.field("bw_bytes").integerOnly.otherwise(product(r.field("bw"), 1024));
    enforce(!bw.nil, "missing bandwidth");
    auto iops = r.field("iops").dbl;
    enforce(isFinite(iops), "missing IOPS");
    return Metrics(bw.num, iops);
}

// ===== Pin the parent and private working directory through open descriptors
Metrics runJob(J j, Plan p) {
    auto exe = canonical(enforce(tool("fio"), "fio missing"));
    auto parent = open(p.dir.toStringz, O_RDONLY|O_DIRECTORY|O_CLOEXEC);
    enforce(parent >= 0, "invalid directory");
    scope (exit) close(parent);
    auto target = format("/proc/self/fd/%d", parent);
    enforce(canonical(target) == p.dir, "directory changed");
    auto tmp = format("%s/.perennis-%d-%d", target, getpid(), now());
    enforce(mkdir(tmp.toStringz, octal!700) == 0, "cannot create directory");
    auto fd = open(tmp.toStringz, O_RDONLY|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC);
    enforce(fd >= 0, "unsafe test directory");
    scope (exit) close(fd);
    auto pinned = format("/proc/self/fd/%d", fd);
    stat_t a, b;
    enforce(fstat(parent, &a) == 0 && fstat(fd, &b) == 0 && S_ISDIR(b.st_mode) && b.st_uid == geteuid()
        && !(b.st_mode&63) && a.st_dev == b.st_dev && dirEntries(pinned, SpanMode.shallow).empty, "unsafe test directory");
    scope (exit) {
        foreach (i; 0..j["numjobs"].num) {
            auto f = format("%s/perennis.%d.0", pinned, i);
            if (exists(f)) std.file.remove(f);
        }
        std.file.rmdir(tmp);
    }
    auto o = output([exe, "--name=perennis", "--directory=.", "--rw=" ~ p.rw, format("--bs=%d", p.bs),
        "--size=" ~ encode(j["size_bytes"]), "--numjobs=" ~ encode(j["numjobs"]), "--time_based",
        "--runtime=" ~ encode(j["runtime_sec"]), "--output-format=json", "--group_reporting"], pinned);
    enforce(o[0] == 0, "fio failed");
    return metrics(o[1], p.estimate > 0);
}

// ===== Tests
unittest {
    auto j = job(parseJSON(`{"directory":"/tmp","kind":"rand_write","numjobs":4}`));
    assertThrown(validateJob(j));
    j["confirm_write"] = true;
    assert(validateJob(j).estimate == 4L << 30);
    j["numjobs"] = 5;
    assertThrown(validateJob(j));
    j["numjobs"] = 1;
    j["runtime_sec"] = 121;
    assertThrown(validateJob(j));
    j["runtime_sec"] = 30;
    j["size_bytes"] = (16L << 30)+1;
    assertThrown(validateJob(j));
    j["size_bytes"] = 1 << 30;
    j["directory"] = "/dev";
    assertThrown(validateJob(j));
    assert(metrics(parseJSON(`{"jobs":[{"read":{"bw_bytes":50,"iops":2.5}}]}`), false) == Metrics(50, 2.5));
}

unittest {
    auto path = absolutePath(format("perennis-alias-%d", getpid()));
    std.file.symlink("/dev", path);
    scope (exit) std.file.remove(path);
    auto j = job(obj());
    j["directory"] = path;
    j["kind"] = "seq_read";
    assertThrown(validateJob(j));
}
