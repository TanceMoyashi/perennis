module timeutil;
import core.stdc.time, std.file, std.format, std.bitmanip;
enum long DAY = 86400;
long now() {
    return time(null);
}

// ===== Freeze the first TZif block's current offset
private __gshared long zone;
shared static this() {
    try {
        auto b = cast(ubyte[]) read("/etc/localtime");
        if (b.length < 44) return;
        auto n = peek!uint(b, 32);
        if (n > (b.length-44)/5) return;
        uint kind;
        auto t = now();
        foreach (i; 0..n) {
            if (peek!int(b, 44+4*i) > t) break;
            kind = b[44+4*n+i];
        }
        auto p = 44+5*n+6*kind;
        if (p+4 <= b.length) zone = peek!int(b, p);
    } catch (Exception) {
    }
}

long offset() {
    return zone;
}

long midnight(long t) {
    return t-((t+zone)%DAY+DAY)%DAY;
}

string date(long t) {
    return civil((midnight(t)+zone)/DAY);
}

// ===== Gregorian calendar
string civil(long days) {
    auto z = days+719468;
    auto d = (z%146097+146097)%146097;
    auto era = (z-d)/146097;
    auto y = (d-d/1460+d/36524-d/146096)/365;
    auto doy = d-(365*y+y/4-y/100);
    auto mp = (5*doy+2)/153;
    auto day = doy-(153*mp+2)/5+1;
    auto month = mp < 10 ? mp+3 : mp-9;
    return format("%04d-%02d-%02d", y+era*400+(month <= 2), month, day);
}

unittest {
    assert(civil(0) == "1970-01-01" && civil(11016) == "2000-02-29" && civil(-1) == "1969-12-31");
}
