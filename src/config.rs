// ============================================================
// config
// ============================================================
use crate::Result;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, path::Path};
#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub db_path: String,
    pub socket_path: String,
    pub webui: Web,
    #[serde(flatten)]
    pub settings: Settings,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Web {
    pub bind: String,
    pub port: u16,
    pub token: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub counter_sec: u32,
    pub smart_sec: u32,
    pub raw_days: u32,
    pub process_days: u32,
    pub wear: u8,
    pub temperature: i16,
    pub language: String,
    #[serde(default)]
    pub drives: BTreeMap<String, Drive>,
}
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Drive {
    pub name: String,
    pub tbw: Option<f64>,
    // DESIGN §11.7: provenance of the TBW value ("official" or
    // "estimated") and an optional source URL memo.
    #[serde(alias = "tbw_source")]
    pub source_kind: Option<String>,
    pub tbw_url: String,
    pub excluded: bool,
    pub wear: Option<u8>,
    pub temperature: Option<i16>,
}
impl Default for Config {
    fn default() -> Self {
        toml::from_str(include_str!("../config.example.toml")).unwrap()
    }
}
impl Settings {
    pub fn validate(&self) -> Result<()> {
        // Raw samples must cover the longest daily average window (30 days).
        if self.raw_days < 30
            || [self.counter_sec, self.smart_sec, self.process_days].contains(&0)
            || !matches!(self.language.as_str(), "ja" | "en")
            || self.drives.values().any(|d| {
                d.tbw.is_some_and(|v| v <= 0. || !(v * 1e12).is_finite())
                    || !matches!(
                        d.source_kind.as_deref(),
                        None | Some("official") | Some("estimated")
                    )
                    || d.tbw_url.len() > 2000
                    || d.tbw_url.chars().any(|ch| ch.is_control())
            })
        {
            return Err("invalid settings".into());
        }
        Ok(())
    }
}

// ============================================================
// Configuration files
// ============================================================
impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let mut defaults = toml::Value::try_from(Self::default())?;
        let input = fs::read_to_string(path)?.parse::<toml::Table>()?;
        for (key, v) in input {
            if key == "webui" {
                defaults["webui"]
                    .as_table_mut()
                    .unwrap()
                    .extend(v.as_table().ok_or("invalid webui")?.clone())
            } else {
                defaults.as_table_mut().unwrap().insert(key, v);
            }
        }
        let c: Self = defaults.try_into()?;
        c.settings.validate()?;
        Ok(c)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        self.settings.validate()?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let tmp = path.with_extension(format!("tmp-{}-{timestamp}", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| {
            f.write_all(toml::to_string_pretty(self)?.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

// ============================================================
// Unit tests
// ============================================================
#[test]
fn raw_retention_covers_average_window() {
    let mut settings = Config::default().settings;
    settings.raw_days = 29;
    assert!(settings.validate().is_err());
    settings.raw_days = 30;
    assert!(settings.validate().is_ok());
}

#[test]
fn roundtrip() {
    let p = std::env::temp_dir().join(format!("cfg-{}", std::process::id()));
    let mut c = Config::default();
    assert_eq!(c.settings.counter_sec, 60);
    c.settings.drives.insert(
        "a.b".into(),
        Drive {
            tbw: Some(10.),
            ..Default::default()
        },
    );
    c.save(&p).unwrap();
    assert_eq!(
        Config::load(&p).unwrap().settings.drives["a.b"].tbw,
        Some(10.)
    );
    fs::remove_file(p).unwrap();
}
