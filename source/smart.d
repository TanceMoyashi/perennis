module smart;
import jsonwriter, sata, std.process, std.file, std.path, std.stdio, std.math;
string tool(string name) {
    foreach (dir; environment.get("PATH", "").split(":") ~ "/usr/sbin") {
        auto path = buildPath(dir, name);
        try {
            if (path.isFile && (getAttributes(path)&73)) return path;
        } catch (Exception) {
        }
    }
    return null;
}

struct Smart {
    J json;
    int status;
    string serial, model, firmware, source;
    J capacity, temperature, hours, cycles, used, total, wear, passed, unit;
    bool calibrated;
}

// ===== SMART interpretation
Smart parseSmart(string device, int status, J j) {
    Smart s;
    auto n = j.field("nvme_smart_health_information_log");
    s.json = j;
    s.status = status;
    s.model = j.field("model_name").textOf(device);
    s.serial = j.field("serial_number").textOf;
    if (!s.serial.length) s.serial = "unknown:" ~ device;
    s.firmware = j.field("firmware_version").textOf;
    s.capacity = j.field("user_capacity").field("bytes").integerOnly;
    auto temp = j.field("temperature").field("current").dbl(n.field("temperature").dbl);
    if (isFinite(temp)) s.temperature = temp;
    s.hours = j.field("power_on_time").field("hours").integerOnly.otherwise(n.field("power_on_hours").integerOnly);
    s.cycles = j.field("power_cycle_count").integerOnly.otherwise(n.field("power_cycles").integerOnly);
    s.used = n.field("percentage_used").integerOnly;
    auto passed = j.field("smart_status").field("passed");
    if (passed.yes || passed.type == JSONType.false_) s.passed = passed;
    if (n.type == JSONType.object) {
        auto units = n.field("data_units_written");
        if (units.num > 0) s.total = product(units, 512000);
        if (!s.total.nil) {
            s.source = "nvme_duw";
            s.unit = 512000;
            s.calibrated = true;
        }
    } else {
        auto r = interpret(s.model, j.field("ata_smart_attributes").field("table"));
        s.total = r.total;
        s.unit = r.unit;
        s.wear = r.wear;
        s.calibrated = r.calibrated;
        if (!r.attr.nil) s.source = "sata_attr:" ~ to!string(r.attr.num);
    }
    return s;
}

// ===== Capture stdout separately from diagnostics
auto output(string[] args, string cwd = null) {
    import std.typecons : tuple;
    auto pipes = pipeProcess(args, Redirect.stdout, null, Config.none, cwd);
    auto data = pipes.stdout.byChunk(8192).join;
    return tuple(wait(pipes.pid), parseJSON(cast(string) data));
}

Smart getSmart(string device) {
    Smart s = parseSmart(device, -1, J.init);
    foreach (sat; [false, true]) {
        try {
            auto exe = enforce(tool("smartctl"), "smartctl missing");
            string[] args = [exe, "-j", "-a"];
            if (sat) args ~= ["-d", "sat"];
            auto o = output(args ~ ("/dev/" ~ device));
            auto x = parseSmart(device, o[0], o[1]);
            if (!sat || !x.serial.startsWith("unknown:")) s = x;
            if (!s.serial.startsWith("unknown:")) break;
        } catch (Exception e) {
            stderr.writeln(device, sat ? " (-d sat): " : ": ", e.msg);
        }
    }
    if (s.capacity.nil) try {
        s.capacity = product(J(to!long(readText("/sys/block/" ~ device ~ "/size").strip)), 512);
    } catch (Exception) {
    }
    return s;
}

unittest {
    auto n = parseSmart("nvme0n1", 8, parseJSON(`{"serial_number":"N","nvme_smart_health_information_log":{"data_units_written":2,"percentage_used":103,"temperature":45}}`));
    assert(n.status == 8 && n.total.num == 1024000 && n.used.num == 103 && n.temperature.dbl == 45);
    assert(n.source == "nvme_duw" && n.unit.num == 512000 && n.calibrated);
    auto s = parseSmart("sda", 0, parseJSON(`{"model_name":"CT1000MX500SSD1","ata_smart_attributes":{"table":[{"id":202,"value":80}]},"smart_status":{"passed":false}}`));
    assert(s.wear.dbl == 20 && s.passed.type == JSONType.false_);
}
