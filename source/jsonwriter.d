module jsonwriter;
public import std.json, std.conv, std.exception, std.format, std.string, std.algorithm;
import std.math;
alias J = JSONValue;
J obj() {
    return J(cast(J[string]) null);
}

J arr() {
    return J(cast(J[]) null);
}

bool nil(J v) {
    return v.type == JSONType.null_;
}

J field(J v, string key, J fallback = J.init) {
    if (v.type == JSONType.object) if (auto p = key in v.object) return *p;
    return fallback;
}

J otherwise(J v, J alt) {
    return v.nil ? alt : v;
}

long num(J v, long alt = 0) {
    if (v.type == JSONType.integer) return v.integer;
    if (v.type == JSONType.uinteger && v.uinteger <= long.max) return cast(long) v.uinteger;
    return alt;
}

J integerOnly(J v) {
    return v.type == JSONType.integer || (v.type == JSONType.uinteger && v.uinteger <= long.max) ? J(v.num) : J.init;
}

double dbl(J v, double alt = double.nan) {
    return v.type == JSONType.float_ ? v.floating : v.type == JSONType.integer ? v.integer : v.type == JSONType.uinteger ? v.uinteger : alt;
}

string textOf(J v, string alt = "") {
    return v.type == JSONType.string ? v.str : alt;
}

bool yes(J v) {
    return v.type == JSONType.true_;
}

J product(J v, long unit) {
    auto n = v.num;
    return v.integerOnly.nil || n > long.max/unit || n < long.min/unit ? J.init : J(n*unit);
}

// ===== Shortest round-trip decimal, with serde_json exponent thresholds
string decimal(double x) {
    if (!isFinite(x)) return "null";
    if (x < 0 || signbit(x)) return "-" ~ decimal(-x);
    string s;
    foreach (i; 1..18) {
        s = format("%.*e", i-1, x);
        if (to!double(s) == x) break;
    }
    auto parts = s.split("e");
    auto e = to!int(parts[1]);
    if (e < -5 || e >= 16) return parts[0] ~ "e" ~ (e >= 0 ? "+" : "") ~ to!string(e);
    auto digits = parts[0].replace(".", "");
    if (e < 0) return "0." ~ "00000"[0..-e-1] ~ digits;
    if (e+1 >= digits.length) return digits ~ "0000000000000000"[0..e+1-digits.length] ~ ".0";
    return digits[0..e+1] ~ "." ~ digits[e+1..$];
}

string encode(J v) {
    string[] parts;
    if (v.type == JSONType.object) {
        foreach (k; v.object.keys.sort) parts ~= encode(J(k)) ~ ":" ~ encode(v[k]);
        return "{" ~ parts.join(",") ~ "}";
    }
    if (v.type == JSONType.array) {
        foreach (x; v.array) parts ~= encode(x);
        return "[" ~ parts.join(",") ~ "]";
    }
    if (v.type == JSONType.float_) return decimal(v.floating);
    return v.toString(JSONOptions.doNotEscapeSlashes);
}
