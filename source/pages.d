module pages;
import std.string;

// ===== HTML shell
string escape(string s) {
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;").replace("'", "&#39;");
}

string shell(string lang) {
    return `<!doctype html><html lang="` ~ escape(lang) ~ `"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>perennis</title><link rel="stylesheet" href="/assets/style.css"><script defer src="/assets/app.js"></script><body><header></header><main></main></body></html>`;
}

unittest {
    assert(escape("<&>\"'") == "&lt;&amp;&gt;&quot;&#39;");
}
