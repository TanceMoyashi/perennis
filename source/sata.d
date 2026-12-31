module sata;
import tomlmini, jsonwriter, std.math;
struct Interpreted {
    J total, wear, attr, unit;
    bool calibrated;
}

// ===== Model-specific calibrated counters
Interpreted interpret(string model, J attrs, string rules = import("sata_models.toml")) {
    Interpreted r;
    if (attrs.type != JSONType.array) return r;
    J attribute(long id) {
        foreach (a; attrs.array) if (a.field("id").num == id) return a;
        return J.init;
    }
    // Parse each embedded model separately to preserve file order.
    foreach (section; rules.split("[[model]]")[1..$]) {
        auto m = parseToml(section);
        if (!model.startsWith(m["match"].str)) continue;
        auto unit = m.field("total_written_unit_bytes");
        auto id = m.field("total_written_attr");
        if (unit.num > 0 && !id.nil) {
            r.total = product(attribute(id.num).field("raw").field("value"), unit.num);
            if (!r.total.nil) {
                r.unit = unit;
                r.attr = id;
                r.calibrated = m.field("calibrated").yes;
            }
        }
        auto wear = attribute(m["wear_attr"].num).field("value").dbl;
        if (m["wear_kind"].str == "lifetime_remain" && isFinite(wear)) r.wear = 100-wear;
        break;
    }
    return r;
}

// ===== Tests
unittest {
    auto a = parseJSON(`[{"id":246,"raw":{"value":20}},{"id":202,"value":91}]`);
    auto r = interpret("CT1000MX500SSD1 rev", a);
    assert(r.total.num == 10240 && r.wear.dbl == 9 && r.attr.num == 246 && r.unit.num == 512 && r.calibrated);
    r = interpret("other", a);
    assert(r.total.nil && !r.calibrated);
}

unittest {
    auto a = parseJSON(`[{"id":241,"raw":{"value":141277}},{"id":201,"value":99}]`);
    auto r = interpret("SanDisk SD8SB8U-512G", a);
    assert(r.total.num == 141277L*16777216 && r.wear.dbl == 1 && r.unit.num == 16777216 && r.calibrated);
}

unittest {
    enum general = `[[model]]
match = "SSD"
wear_attr = 201
wear_kind = "lifetime_remain"
`;
    enum specific = `[[model]]
match = "SSD Pro"
wear_attr = 202
wear_kind = "lifetime_remain"
`;
    auto attrs = parseJSON(`[{"id":201,"value":90},{"id":202,"value":80}]`);
    assert(interpret("SSD Pro", attrs, general ~ specific).wear.dbl == 10);
    assert(interpret("SSD Pro", attrs, specific ~ general).wear.dbl == 20);
}
