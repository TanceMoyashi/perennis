// ============================================================
// tbw_prompt
// ============================================================
// DESIGN §11.7: render a ready-to-paste research prompt that asks an
// external AI for a drive model's rated TBW. perennis never queries
// anything itself; the serial number is deliberately not included.
// The texts live in the language dictionary (assets/i18n.json) and
// follow the UI language.
use serde_json::Value;
fn capacity(bytes: Option<i64>) -> String {
    let Some(b) = bytes.filter(|v| *v > 0) else {
        return "-".into();
    };
    let (v, u) = if b >= 1_000_000_000_000 {
        (b as f64 / 1e12, "TB")
    } else {
        (b as f64 / 1e9, "GB")
    };
    let human = format!("{v:.2}");
    let human = human.trim_end_matches('0').trim_end_matches('.');
    format!("{human} {u} ({b} bytes)")
}
pub fn render(lang: &str, model: &str, capacity_bytes: Option<i64>) -> String {
    let dict: Value = serde_json::from_str(include_str!("../assets/i18n.json")).unwrap();
    let lang = if dict.get(lang).is_some() { lang } else { "ja" };
    dict[lang]["tbw_prompt_text"]
        .as_str()
        .unwrap_or_default()
        .replace("{model}", model)
        .replace("{capacity}", &capacity(capacity_bytes))
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn prompt_contents() {
    let ja = render("ja", "ACME SSD 2000", Some(500107862016));
    assert!(ja.contains("ACME SSD 2000"));
    assert!(ja.contains("500.11 GB (500107862016 bytes)"));
    assert!(ja.contains("でっち上げず"));
    let en = render("en", "ACME SSD 2000", Some(1000204886016));
    assert!(en.contains("1 TB (1000204886016 bytes)"));
    assert!(en.contains("official"));
    assert!(render("ja", "X", None).contains("容量：-"));
    assert!(render("fr", "X", None).contains("型番：X"));
}
