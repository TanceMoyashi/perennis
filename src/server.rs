// ============================================================
// server
// ============================================================
use crate::{
    config::{Config, Settings},
    control::{self, Request},
    db,
    fio::Job,
    pages, smart,
    timeutil::now,
    Result,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::Mutex,
    thread,
    time::Duration,
};
fn decode(s: &str) -> Option<String> {
    let mut bytes = s.bytes();
    let mut out = vec![];
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let mut digit = || (bytes.next()? as char).to_digit(16);
                (digit()? * 16 + digit()?) as u8
            }
            b'+' => b' ',
            _ => b,
        })
    }
    String::from_utf8(out).ok()
}
fn param(q: &str, k: &str) -> Option<String> {
    q.split('&')
        .filter_map(|v| v.split_once('='))
        .find(|(key, _)| *key == k)
        .and_then(|(_, v)| decode(v))
}
fn response(mut s: &TcpStream, status: &str, kind: &str, body: &str, extra: &str) -> Result<()> {
    write!(s,"HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'\r\nX-Content-Type-Options: nosniff\r\n{extra}\r\n{body}",body.len())?;
    Ok(())
}

// ============================================================
// API routes
// ============================================================
fn api(c: &Config, file: &Path, method: &str, path: &str, q: &str, body: &[u8]) -> Result<Value> {
    if method == "POST" {
        return match path {
            "/api/settings" => {
                static LOCK: Mutex<()> = Mutex::new(());
                let _guard = LOCK.lock().unwrap();
                let settings: Settings = serde_json::from_slice(body)?;
                let mut cfg = Config::load(file)?;
                cfg.settings = settings;
                cfg.save(file)?;
                control::send(&c.socket_path, Request::ConfigReload)
            }
            "/api/smart/refresh" => control::send(&c.socket_path, Request::SmartRefresh),
            "/api/speedtest" => {
                let job: Job = serde_json::from_slice(body)?;
                job.validate()?;
                control::send(&c.socket_path, Request::Speedtest(job))
            }
            _ => Err("unknown endpoint".into()),
        };
    }
    if path == "/api/settings" {
        return Ok(serde_json::to_value(&c.settings)?);
    }
    let db = db::reader(c)?;
    match path {
        "/api/drives" => db::drives(&db, &c.settings, None, now()),
        "/api/drive" => db::drives(
            &db,
            &c.settings,
            Some(&param(q, "serial").ok_or("missing serial")?),
            now(),
        ),
        "/api/processes" => db::processes(
            &db,
            now(),
            &param(q, "range").unwrap_or_else(|| "24h".into()),
        ),
        "/api/tbw-prompt" => {
            let serial = param(q, "serial").ok_or("missing serial")?;
            let (model, capacity) = db::find_drive(&db, &serial)?;
            let lang = param(q, "lang")
                .filter(|l| matches!(l.as_str(), "ja" | "en"))
                .unwrap_or_else(|| c.settings.language.clone());
            Ok(json!({"prompt": crate::tbw_prompt::render(&lang, &model, capacity)}))
        }
        "/api/speedtests" => db::history(&db),
        "/api/dbinfo" => {
            let mut info = db::info(&db, c)?;
            info["missing"] = json!(["smartctl", "fio"]
                .into_iter()
                .filter(|s| smart::tool(s).is_none())
                .collect::<Vec<_>>());
            info["smart_sec"] = json!(c.settings.smart_sec);
            Ok(info)
        }
        _ => Err("unknown endpoint".into()),
    }
}

// ============================================================
// HTTP framing and authentication
// ============================================================
fn valid_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b";,\"\\".contains(&b))
}
fn handle(s: &TcpStream, file: &Path) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(15)))?;
    let mut reader = BufReader::new(s);
    let mut headers = String::new();
    loop {
        let n = reader.by_ref().take(16385).read_line(&mut headers)?;
        if n == 0 || headers.len() > 16384 {
            return Err("invalid headers".into());
        }
        if headers.ends_with("\r\n\r\n") {
            break;
        }
    }
    let mut lines = headers.lines();
    let mut request = lines.next().ok_or("request")?.split_whitespace();
    let method = request.next().ok_or("method")?;
    let target = request.next().ok_or("target")?;
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let c = Config::load(file)?;
    let token = &c.webui.token;
    if !valid_token(token) {
        return Err("authentication disabled".into());
    }
    let mut auth = false;
    let mut len = 0usize;
    let mut json_type = false;
    for line in lines.filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once(':').ok_or("header")?;
        match k.to_ascii_lowercase().as_str() {
            "cookie" => {
                auth = v
                    .split(';')
                    .any(|p| p.trim().strip_prefix("perennis_token=") == Some(token))
            }
            "content-length" => len = v.trim().parse()?,
            "content-type" => json_type = v.trim().split(';').next() == Some("application/json"),
            "transfer-encoding" => return Err("unsupported encoding".into()),
            _ => {}
        }
    }
    if method == "GET" && param(q, "t").as_ref() == Some(token) {
        let location = if matches!(
            path,
            "/" | "/drive" | "/settings" | "/processes" | "/speedtest"
        ) {
            path
        } else {
            "/"
        };
        let rest = q
            .split('&')
            .filter(|p| !p.starts_with("t=") && !p.is_empty())
            .collect::<Vec<_>>()
            .join("&");
        let suffix = if rest.is_empty() {
            String::new()
        } else {
            format!("?{rest}")
        };
        return response(s,"303 See Other","text/plain","",&format!("Location: {location}{suffix}\r\nSet-Cookie: perennis_token={token}; HttpOnly; Path=/; SameSite=Strict\r\n"));
    }
    if !auth {
        return response(s, "401 Unauthorized", "text/plain", "Unauthorized", "");
    }
    if !matches!(method, "GET" | "POST") || len > 1048576 || method == "POST" && !json_type {
        return Err("invalid request".into());
    }
    if path.starts_with("/api/") {
        let mut body = vec![0; len];
        reader.read_exact(&mut body)?;
        let v = api(&c, file, method, path, q, &body)?;
        return response(s, "200 OK", "application/json", &v.to_string(), "");
    }
    if method != "GET" {
        return Err("invalid method".into());
    }
    let (kind, data) = match path {
        "/" | "/drive" | "/settings" | "/processes" | "/speedtest" => {
            return response(
                s,
                "200 OK",
                "text/html",
                &pages::shell(&c.settings.language),
                "",
            )
        }
        "/assets/app.js" => ("text/javascript", include_str!("../assets/app.js")),
        "/assets/style.css" => ("text/css", include_str!("../assets/style.css")),
        "/assets/i18n.json" => ("application/json", include_str!("../assets/i18n.json")),
        _ => return response(s, "404 Not Found", "text/plain", "404", ""),
    };
    response(s, "200 OK", kind, data, "")
}

// ============================================================
// Service startup
// ============================================================
pub fn run(path: &Path) -> Result<()> {
    let web = Config::load(path)?.webui;
    if !valid_token(&web.token) {
        return Err("set a nonempty cookie-safe webui.token".into());
    }
    let listener = TcpListener::bind((web.bind.as_str(), web.port))?;
    thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| {
                for s in listener.incoming().flatten() {
                    if let Err(e) = handle(&s, path) {
                        let _ = response(
                            &s,
                            "400 Bad Request",
                            "application/json",
                            &json!({"error":e.to_string()}).to_string(),
                            "",
                        );
                    }
                }
            });
        }
    });
    Ok(())
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn query() {
    assert_eq!(
        param("t=x&serial=A%2BB+1", "serial").as_deref(),
        Some("A+B 1")
    );
    assert!(decode("%g0").is_none())
}

#[test]
fn cookie_value() {
    assert!(!valid_token(""));
    assert!(!valid_token("bad\r\nheader"));
    assert!(valid_token("safe_123-xyz"));
}
