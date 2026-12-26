// ============================================================
// pages
// ============================================================
pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub fn shell(lang: &str) -> String {
    format!(
        r#"<!doctype html><html lang="{}"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>perennis</title><link rel="stylesheet" href="/assets/style.css"><script defer src="/assets/app.js"></script><body><header></header><main></main></body></html>"#,
        escape(lang)
    )
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn html() {
    assert_eq!(escape("<&>\"'"), "&lt;&amp;&gt;&quot;&#39;")
}
