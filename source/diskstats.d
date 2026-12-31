module diskstats;
import std.string, std.ascii, std.algorithm, std.conv, std.file;
struct Sectors {
    ulong written, read;
}

alias Disks = Sectors[string];

// ===== Whole physical devices
bool physical(string n) {
    if (n.startsWith("nvme")) {
        auto f = n[4..$].split("n");
        return f.length == 2 && f.all!(x => x.length && x.all!isDigit);
    }
    foreach (p; ["sd", "vd", "xvd"]) if (n.startsWith(p)) return n.length > p.length && n[p.length..$].all!isLower;
    return false;
}

Disks parseDisks(string data) {
    Disks d;
    foreach (line; data.splitLines) {
        auto f = line.split;
        if (f.length >= 10 && physical(f[2])) try {
            d[f[2]] = Sectors(to!ulong(f[9]), to!ulong(f[5]));
        } catch (Exception) {
        }
    }
    return d;
}

Disks scan() {
    return parseDisks(readText("/proc/diskstats"));
}

unittest {
    string s;
    foreach (n; ["sdaa", "sda1", "nvme0n1", "nvme0n1p2", "dm-0", "loop0", "vda", "xvdb", "ram0"]) s ~= "8 0 " ~ n ~ " 1 2 3 4 5 6 7 8\n";
    auto d = parseDisks(s);
    assert(d.length == 4 && d["nvme0n1"] == Sectors(7, 3));
}
