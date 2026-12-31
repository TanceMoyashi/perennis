module config;
import jsonwriter, tomlmini, std.file, std.math;
import core.sys.posix.unistd, core.sys.posix.fcntl;
import std.conv : octal;

// ===== Schema, defaults and field validation
J defaults() {
    return parseJSON(`{"counter_sec":60,"smart_sec":600,"raw_days":90,"process_days":365,"temperature":70,"wear":80,"language":"ja","drives":{}}`);
}

J driveDefaults() {
    return parseJSON(`{"name":"","tbw":null,"source_kind":null,"tbw_url":"","excluded":false,"wear":null,"temperature":null}`);
}

void checkRange(J v, long lo, long hi) {
    enforce(!v.integerOnly.nil && v.num >= lo && v.num <= hi, "invalid settings");
}

bool controlChar(dchar c) {
    return c < 32 || (c >= 127 && c <= 159);
}

J settingsFrom(J input, bool partial) {
    auto result = defaults();
    foreach (k, ref v; result.object) {
        if (k == "drives") continue;
        enforce(partial || k in input.object, "missing field " ~ k);
        v = input.field(k, v);
        if (k == "language") enforce(["ja", "en"].canFind(v.textOf), "invalid settings");
        else if (k == "wear") checkRange(v, 0, 255);
        else if (k == "temperature") checkRange(v, short.min, short.max);
        else checkRange(v, k == "raw_days" ? 30 : 1, uint.max);
    }
    foreach (id, raw; input.field("drives", obj()).object) {
        auto d = driveDefaults();
        enforce(!("source_kind" in raw.object && "tbw_source" in raw.object), "duplicate source_kind");
        foreach (k, ref v; d.object) v = raw.field(k, k == "source_kind" ? raw.field("tbw_source") : v);
        auto b = d["tbw"];
        if (!b.nil) {
            enforce(b.dbl > 0 && isFinite(b.dbl*1e12), "invalid settings");
            d["tbw"] = b.dbl;
        }
        auto origin = d["source_kind"];
        enforce(origin.nil || ["estimated", "official"].canFind(origin.textOf), "invalid settings");
        auto url = d["tbw_url"].str;
        enforce(url.length <= 2000 && !url.any!controlChar, "invalid settings");
        enforce(d["name"].type == JSONType.string && [JSONType.true_, JSONType.false_].canFind(d["excluded"].type), "invalid settings");
        if (!d["wear"].nil) checkRange(d["wear"], 0, 255);
        if (!d["temperature"].nil) checkRange(d["temperature"], short.min, short.max);
        result["drives"][id] = d;
    }
    return result;
}

struct Config {
    string db_path = "/var/lib/perennis/perennis.db", socket_path = "/run/perennis/control.sock";
    string bind = "0.0.0.0", token = "";
    ushort port = 8790;
    J settings;
    static Config load(string path, bool missing = false) {
        Config c;
        auto v = missing && !exists(path) ? obj() : parseToml(readText(path));
        c.db_path = v.field("db_path", J(c.db_path)).str;
        c.socket_path = v.field("socket_path", J(c.socket_path)).str;
        auto web = v.field("webui", obj());
        enforce(web.type == JSONType.object, "invalid webui");
        c.bind = web.field("bind", J(c.bind)).str;
        c.token = web.field("token", J("")).str;
        auto p = web.field("port", J(c.port));
        checkRange(p, 0, 65535);
        c.port = cast(ushort) p.num;
        c.settings = settingsFrom(v, true);
        return c;
    }

    // ===== Atomic replacement with private permissions
    void save(string path) {
        auto cfg = settingsFrom(settings, false);
        string data = "db_path = " ~ encode(J(db_path)) ~ "\nsocket_path = " ~ encode(J(socket_path)) ~ "\n";
        void fields(J j) {
            foreach (k; j.object.keys.sort) if (k != "drives" && !j[k].nil) data ~= k ~ " = " ~ encode(j[k]) ~ "\n";
        }
        fields(cfg);
        data ~= format("\n[webui]\nbind = %s\nport = %d\ntoken = %s\n", encode(J(bind)), port, encode(J(token)));
        foreach (id; cfg["drives"].object.keys.sort) {
            data ~= "\n[drives." ~ encode(J(id)) ~ "]\n";
            fields(cfg["drives"][id]);
        }
        import std.datetime : Clock;
        auto tmp = format("%s.tmp-%d-%d", path, getpid(), Clock.currTime.stdTime);
        auto fd = open(tmp.toStringz, O_CREAT|O_EXCL|O_WRONLY, octal!600);
        enforce(fd >= 0, "cannot create settings file");
        scope (exit) close(fd);
        scope (failure) std.file.remove(tmp);
        while (data.length) {
            auto n = core.sys.posix.unistd.write(fd, data.ptr, data.length);
            enforce(n > 0, "write failed");
            data = data[n..$];
        }
        enforce(fsync(fd) == 0, "sync failed");
        std.file.rename(tmp, path);
    }
}

// ===== Tests
unittest {
    auto s = defaults();
    s["raw_days"] = 29;
    assertThrown(settingsFrom(s, false));
    s["raw_days"] = 30;
    settingsFrom(s, false);
}

unittest {
    auto p = format("cfg-%d", getpid());
    Config c;
    c.settings = defaults();
    assert(c.settings["counter_sec"].num == 60);
    c.settings["drives"]["a.b"] = parseJSON(`{"tbw":10.0}`);
    c.save(p);
    scope (exit) std.file.remove(p);
    assert(Config.load(p).settings["drives"]["a.b"]["tbw"].dbl == 10);
}
