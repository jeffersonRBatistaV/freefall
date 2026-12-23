//! The tokens each day's requests used, by model, in
//! `%APPDATA%\Freefall\usage.json`. Counts only: nothing of what was asked.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Used {
    pub calls: u64,
    #[serde(rename = "in")]
    pub input: u64,
    #[serde(rename = "out")]
    pub output: u64,
    /// Calls whose provider did not say how many tokens they took.
    pub silent: u64,
}

/// Day ("2026-12-23") -> model -> what it used.
pub type Days = BTreeMap<String, BTreeMap<String, Used>>;
const KEPT_DAYS: usize = 400;

pub fn load(path: &Path) -> Days {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Add what the brain just told ("Tokens" label).
pub fn add(path: &Path, day: &str, model: &str, used: &Used) -> Result<(), String> {
    let mut days = load(path);
    let sum = days.entry(day.into()).or_default().entry(model.into()).or_default();
    sum.calls += used.calls;
    sum.input += used.input;
    sum.output += used.output;
    sum.silent += used.silent;
    while days.len() > KEPT_DAYS {
        days.pop_first();
    }
    let text = serde_json::to_string(&days).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_day_and_model_adds_up() {
        let path = std::env::temp_dir().join(format!("freefall-usage-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let told: Used = serde_json::from_str(r#"{"calls": 2, "in": 1200, "out": 30, "silent": 0}"#).unwrap();
        for day in ["2026-12-22", "2026-12-23", "2026-12-23"] {
            add(&path, day, "deepseek:deepseek-flash", &told).unwrap();
        }
        let days = load(&path);
        assert_eq!(days["2026-12-23"]["deepseek:deepseek-flash"], Used { calls: 4, input: 2400, output: 60, silent: 0 });
        assert_eq!(days.len(), 2);
        std::fs::remove_file(&path).unwrap();
        assert!(load(&path).is_empty());
    }
}
