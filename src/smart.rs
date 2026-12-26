// ============================================================
// smart
// ============================================================
use serde_json::Value;
use std::{path::PathBuf, process::Command};
pub fn tool(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .chain([PathBuf::from("/usr/sbin")])
        .map(|p| p.join(name))
        .find(|p| {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}
pub struct Smart {
    pub json: Value,
    pub status: i32,
    pub serial: String,
    pub model: String,
    pub capacity: Option<i64>,
    pub firmware: String,
    pub temperature: Option<f64>,
    pub hours: Option<i64>,
    pub cycles: Option<i64>,
    pub used: Option<i64>,
    pub total: Option<i64>,
    pub wear: Option<f64>,
    pub passed: Option<bool>,
    // Baseline provenance for DESIGN §11: where `total` came from, its
    // reporting unit in bytes, and whether the unit is calibrated.
    pub source: Option<String>,
    pub unit_bytes: Option<i64>,
    pub calibrated: bool,
}
pub fn parse(device: &str, status: i32, j: Value) -> Smart {
    let n = &j["nvme_smart_health_information_log"];
    let model = j["model_name"].as_str().unwrap_or(device);
    let (total, wear, source, unit_bytes, calibrated) = if n.is_object() {
        (
            n["data_units_written"]
                .as_i64()
                .filter(|v| *v > 0)
                .and_then(|v| v.checked_mul(512000)),
            None,
            Some("nvme_duw".to_string()),
            Some(512000),
            true,
        )
    } else {
        let r = crate::sata_models::interpret(model, &j["ata_smart_attributes"]["table"]);
        (
            r.total,
            r.wear,
            r.attr.map(|id| format!("sata_attr:{id}")),
            r.unit_bytes,
            r.calibrated,
        )
    };
    Smart {
        serial: j["serial_number"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("unknown:{device}")),
        model: model.into(),
        capacity: j["user_capacity"]["bytes"].as_i64(),
        firmware: j["firmware_version"].as_str().unwrap_or_default().into(),
        temperature: j["temperature"]["current"]
            .as_f64()
            .or(n["temperature"].as_f64()),
        hours: j["power_on_time"]["hours"]
            .as_i64()
            .or(n["power_on_hours"].as_i64()),
        cycles: j["power_cycle_count"]
            .as_i64()
            .or(n["power_cycles"].as_i64()),
        used: n["percentage_used"].as_i64(),
        passed: j["smart_status"]["passed"].as_bool(),
        total,
        wear,
        source: if total.is_some() { source } else { None },
        unit_bytes: if total.is_some() { unit_bytes } else { None },
        calibrated: calibrated && total.is_some(),
        status,
        json: j,
    }
}
pub fn get(device: &str) -> Smart {
    let read = |extra: &[&str]| -> crate::Result<Smart> {
        let o = Command::new(tool("smartctl").ok_or("smartctl missing")?)
            .args(["-j", "-a"])
            .args(extra)
            .arg(format!("/dev/{device}"))
            .output()?;
        Ok(parse(
            device,
            o.status.code().unwrap_or(-1),
            serde_json::from_slice(&o.stdout)?,
        ))
    };
    let mut s = read(&[]).unwrap_or_else(|e| {
        eprintln!("{device}: {e}");
        parse(device, -1, Value::Null)
    });
    if s.serial.starts_with("unknown:") {
        match read(&["-d", "sat"]) {
            Ok(sat) if !sat.serial.starts_with("unknown:") => s = sat,
            Ok(_) => {}
            Err(e) => eprintln!("{device} (-d sat): {e}"),
        }
    }
    if s.capacity.is_none() {
        s.capacity = std::fs::read_to_string(format!("/sys/block/{device}/size"))
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok()?.checked_mul(512))
    }
    s
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn fixtures() {
    let n = parse(
        "nvme0n1",
        8,
        serde_json::json!({"serial_number":"N","nvme_smart_health_information_log":{"data_units_written":2,"percentage_used":103,"temperature":45}}),
    );
    assert_eq!(
        (n.status, n.total, n.used, n.temperature),
        (8, Some(1024000), Some(103), Some(45.))
    );
    assert_eq!(n.source.as_deref(), Some("nvme_duw"));
    assert_eq!(n.unit_bytes, Some(512000));
    assert!(n.calibrated);
    let s = parse(
        "sda",
        0,
        serde_json::json!({"model_name":"CT1000MX500SSD1","ata_smart_attributes":{"table":[{"id":202,"value":80}]},"smart_status":{"passed":false}}),
    );
    assert_eq!((s.wear, s.passed), (Some(20.), Some(false)))
}
