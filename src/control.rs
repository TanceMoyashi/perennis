// ============================================================
// control
// ============================================================
use crate::{fio::Job, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};
#[derive(Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    SmartRefresh,
    ConfigReload,
    Speedtest(Job),
}
pub fn receive<T: serde::de::DeserializeOwned>(s: &UnixStream, timeout: u64) -> Result<T> {
    s.set_read_timeout(Some(Duration::from_secs(timeout)))?;
    let mut line = String::new();
    BufReader::new(s.take(65536)).read_line(&mut line)?;
    if !line.ends_with('\n') {
        return Err("invalid frame".into());
    }
    Ok(serde_json::from_str(&line)?)
}
pub fn send(path: &str, req: Request) -> Result<Value> {
    let mut s = UnixStream::connect(path)?;
    writeln!(s, "{}", serde_json::to_string(&req)?)?;
    let v: Value = receive(&s, 300)?;
    if v["ok"] != true {
        return Err(v["error"].to_string().into());
    }
    Ok(v)
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn fixed() {
    assert!(serde_json::from_str::<Request>(r#"{"cmd":"shell"}"#).is_err());
    assert!(serde_json::from_str::<Request>(
        r#"{"cmd":"speedtest","kind":"seq_read","directory":"/tmp"}"#
    )
    .is_ok())
}
