// ============================================================
// sata_models
// ============================================================
use serde::Deserialize;
use serde_json::Value;
#[derive(Deserialize)]
struct Table {
    model: Vec<Model>,
}
#[derive(Deserialize)]
struct Model {
    r#match: String,
    total_written_attr: Option<i64>,
    total_written_unit_bytes: Option<i64>,
    wear_attr: i64,
    wear_kind: String,
    // True only when the byte unit was verified against known writes (DESIGN §11.1).
    #[serde(default)]
    calibrated: bool,
}
pub struct Interpreted {
    pub total: Option<i64>,
    pub wear: Option<f64>,
    pub attr: Option<i64>,
    pub unit_bytes: Option<i64>,
    pub calibrated: bool,
}
pub fn interpret(model: &str, json: &Value) -> Interpreted {
    let table: Table = toml::from_str(include_str!("../data/sata_models.toml")).unwrap();
    let none = Interpreted {
        total: None,
        wear: None,
        attr: None,
        unit_bytes: None,
        calibrated: false,
    };
    let Some(m) = table.model.iter().find(|m| model.starts_with(&m.r#match)) else {
        return none;
    };
    let attr = |id| {
        json.as_array()?
            .iter()
            .find(|a| a["id"].as_i64() == Some(id))
    };
    let total = m.total_written_attr.and_then(|id| {
        attr(id)?["raw"]["value"]
            .as_i64()?
            .checked_mul(m.total_written_unit_bytes?)
    });
    let wear = attr(m.wear_attr).and_then(|a| match m.wear_kind.as_str() {
        "lifetime_remain" => Some(100. - a["value"].as_f64()?),
        _ => None,
    });
    Interpreted {
        total,
        wear,
        attr: m.total_written_attr.filter(|_| total.is_some()),
        unit_bytes: m.total_written_unit_bytes.filter(|_| total.is_some()),
        calibrated: m.calibrated && total.is_some(),
    }
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn mx() {
    let a = serde_json::json!([{"id":246,"raw":{"value":20}},{"id":202,"value":91}]);
    let r = interpret("CT1000MX500SSD1 rev", &a);
    assert_eq!(r.total, Some(10240));
    assert_eq!(r.wear, Some(9.));
    assert_eq!(r.attr, Some(246));
    assert_eq!(r.unit_bytes, Some(512));
    assert!(r.calibrated);
    let other = interpret("other", &a);
    assert_eq!(other.total, None);
    assert!(!other.calibrated);
}

#[test]
fn sandisk_x400() {
    let a = serde_json::json!([
        {"id": 241, "raw": {"value": 141277}},
        {"id": 201, "value": 99}
    ]);
    let r = interpret("SanDisk SD8SB8U-512G", &a);
    assert_eq!(r.total, Some(141277 * 16777216));
    assert_eq!(r.wear, Some(1.0));
    assert_eq!(r.unit_bytes, Some(16777216));
    assert!(r.calibrated);
}
