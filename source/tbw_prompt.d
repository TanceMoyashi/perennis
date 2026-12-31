module tbw_prompt;
import jsonwriter;

// ===== Localized prompt without serial
string render(string lang, string model, J cap) {
    auto b = cap.num;
    auto tb = b >= 1_000_000_000_000;
    auto human = format("%.2f", b/(tb ? 1e12 : 1e9)).stripRight("0").stripRight(".");
    auto capacity = b > 0 ? format("%s %s (%s bytes)", human, tb ? "TB" : "GB", b) : "-";
    auto dict = parseJSON(import("i18n.json"));
    return dict[lang == "en" ? "en" : "ja"]["tbw_prompt_text"].str.replace("{model}", model).replace("{capacity}", capacity);
}

unittest {
    auto ja = render("ja", "ACME SSD 2000", J(500107862016));
    assert(ja.canFind("ACME SSD 2000") && ja.canFind("500.11 GB (500107862016 bytes)") && ja.canFind("でっち上げず"));
    auto en = render("en", "ACME SSD 2000", J(1000204886016));
    assert(en.canFind("1 TB (1000204886016 bytes)") && en.canFind("official"));
    assert(render("ja", "X", J.init).canFind("容量：-") && render("fr", "X", J.init).canFind("型番：X"));
}
