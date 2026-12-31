module estimate;
import timeutil, jsonwriter, std.math;

// ===== Sliding windows and endurance
J calculate(long t, long start, J capacity, long total, J tbw, long[3] sums) {
    auto v = obj();
    double[] avg;
    foreach (i, n; [1, 7, 30]) avg ~= sums[i]/min(max(t-start, 1L)/86400.0, cast(double) n);
    auto limit = tbw.dbl*1e12;
    auto remaining = tbw.nil ? capacity.dbl*600 : max(limit-total, 0.0);
    auto days = remaining == 0 ? 0.0 : avg[1] > 0 ? remaining/avg[1] : double.nan;
    v["average"] = avg;
    v["days"] = isFinite(days) ? J(days) : J.init;
    v["remaining"] = isFinite(remaining) ? J(remaining) : J.init;
    v["consumed"] = tbw.nil ? J.init : J(total*100.0/limit);
    v["eta"] = !tbw.nil && ceil(days) < (long.max-t)/DAY ? J(date(t+cast(long) ceil(days)*DAY)) : J.init;
    v["tbw"] = tbw;
    v["short"] = t-start < 7*DAY;
    return v;
}

// ===== Tests
unittest {
    foreach (i, b; [J(1.0), J.init]) {
        auto e = calculate(30*DAY, 0, J(1_000_000_000), 100_000_000_000, b, [0L, 7_000_000_000, 0]);
        assert(e["days"].dbl == (i ? 600 : 900) && e["eta"].nil == b.nil);
    }
}

unittest {
    assert(calculate(DAY, 0, J.init, 10, J(1.0), [0L, 0, 0])["eta"].nil);
    auto e = calculate(DAY, 0, J.init, 2_000_000_000_000, J(1.0), [0L, 0, 0]);
    assert(e["days"].dbl == 0 && e["eta"].str == date(DAY));
}
