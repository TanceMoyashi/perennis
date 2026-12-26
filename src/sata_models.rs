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
}
pub fn interpret(model: &str, json: &Value) -> (Option<i64>, Option<f64>) {
    let table: Table = toml::from_str(include_str!("../data/sata_models.toml")).unwrap();
    let Some(m) = table.model.iter().find(|m| model.starts_with(&m.r#match)) else {
        return (None, None);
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
    (total, wear)
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn mx() {
    let a = serde_json::json!([{"id":246,"raw":{"value":20}},{"id":202,"value":91}]);
    assert_eq!(
        interpret("CT1000MX500SSD1 rev", &a),
        (Some(10240), Some(9.))
    );
    assert_eq!(interpret("other", &a), (None, None))
}

#[test]
fn sandisk_x400() {
    let a = serde_json::json!([
        {"id": 241, "raw": {"value": 141277}},
        {"id": 201, "value": 99}
    ]);
    assert_eq!(
        interpret("SanDisk SD8SB8U-512G", &a),
        (Some(141277 * 16777216), Some(1.0))
    );
}
