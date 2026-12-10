use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fs;
use std::path::Path;

const BUNDLED_DRIVERS_JSON: &str = include_str!("../data/drivers_slim.json");
const DRIVER_BASE_URL: &str =
    "https://raw.githubusercontent.com/JonathanDCohen/driver-base/main/web/drivers.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriverSpec {
    pub manufacturer: String,
    pub model: String,
    #[serde(default)]
    pub canonical_id: Option<String>,
    #[serde(default)]
    pub driver_kind: Option<String>,
    #[serde(default)]
    pub impedance_nominal_ohm: Option<f64>,
    #[serde(default)]
    pub nominal_size_mm: Option<f64>,
    #[serde(default)]
    pub sd_cm2: Option<f64>,
    #[serde(default)]
    pub re_ohm: Option<f64>,
    #[serde(default)]
    pub fs_hz: Option<f64>,
    #[serde(default)]
    pub qms: Option<f64>,
    #[serde(default)]
    pub qes: Option<f64>,
    #[serde(default)]
    pub qts: Option<f64>,
    #[serde(default)]
    pub vas_liters: Option<f64>,
    #[serde(default)]
    pub mms_g: Option<f64>,
    #[serde(default)]
    pub cms_mm_per_n: Option<f64>,
    #[serde(default)]
    pub bl_tm: Option<f64>,
    #[serde(default)]
    pub le_mh: Option<f64>,
    #[serde(default)]
    pub sensitivity_db_1w_1m: Option<f64>,
    #[serde(default)]
    pub sensitivity_db_2_83v_1m: Option<f64>,
}

impl DriverSpec {
    pub fn piston_diameter_mm(&self) -> Option<f64> {
        self.sd_cm2
            .filter(|&sd| sd > 0.0)
            .map(|sd| 20.0 * (sd / PI).sqrt())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DriverSearchHit {
    #[serde(flatten)]
    pub spec: DriverSpec,
    pub piston_diameter_mm: Option<f64>,
}

impl From<&DriverSpec> for DriverSearchHit {
    fn from(spec: &DriverSpec) -> Self {
        Self {
            spec: spec.clone(),
            piston_diameter_mm: spec.piston_diameter_mm(),
        }
    }
}

pub struct DriverDatabase {
    drivers: Vec<DriverSpec>,
    source: String,
}

impl DriverDatabase {
    pub fn load(storage_dir: &Path) -> Self {
        let cached_path = storage_dir.join("drivers.json");
        if let Ok(raw) = fs::read_to_string(&cached_path) {
            if let Ok(drivers) = serde_json::from_str::<Vec<DriverSpec>>(&raw) {
                if !drivers.is_empty() {
                    return Self {
                        drivers,
                        source: "cached".to_string(),
                    };
                }
            }
        }

        let drivers: Vec<DriverSpec> =
            serde_json::from_str(BUNDLED_DRIVERS_JSON).unwrap_or_default();
        Self {
            drivers,
            source: "bundled".to_string(),
        }
    }

    pub fn count(&self) -> usize {
        self.drivers.len()
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<DriverSearchHit> {
        let q = query.trim().to_ascii_lowercase();
        let limit = limit.clamp(1, 50);
        if q.is_empty() {
            return self
                .drivers
                .iter()
                .filter(|d| d.sd_cm2.is_some())
                .take(limit)
                .map(DriverSearchHit::from)
                .collect();
        }

        let tokens: Vec<&str> = q.split_whitespace().collect();
        let mut scored: Vec<(i32, &DriverSpec)> = self
            .drivers
            .iter()
            .filter_map(|d| {
                let mfg = d.manufacturer.to_ascii_lowercase();
                let mdl = d.model.to_ascii_lowercase();
                let cid = d
                    .canonical_id
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let imp = d
                    .impedance_nominal_ohm
                    .map(|z| format!("{z:.0}ohm {z:.0} ohm"))
                    .unwrap_or_default();
                let hay = format!("{mfg} {mdl} {cid} {imp}");

                if !tokens.iter().all(|t| hay.contains(t)) {
                    return None;
                }

                let mut score = 0i32;
                if mdl == q {
                    score += 200;
                } else if mdl.starts_with(&q) {
                    score += 120;
                } else if mdl.contains(&q) {
                    score += 60;
                }
                if mfg.starts_with(tokens[0]) {
                    score += 30;
                }
                if d.sd_cm2.is_some() {
                    score += 25;
                }
                if d.mms_g.is_some() {
                    score += 10;
                }
                Some((score, d))
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.manufacturer.cmp(&b.1.manufacturer))
                .then_with(|| a.1.model.cmp(&b.1.model))
        });

        scored
            .into_iter()
            .take(limit)
            .map(|(_, d)| DriverSearchHit::from(d))
            .collect()
    }

    pub fn sync_from_github(&mut self, storage_dir: &Path) -> Result<usize> {
        let resp = ureq::get(DRIVER_BASE_URL)
            .timeout(std::time::Duration::from_secs(25))
            .call()
            .map_err(|e| anyhow!("Failed to fetch driver database: {e}"))?;

        let root: serde_json::Value = resp
            .into_json()
            .map_err(|e| anyhow!("Invalid JSON from driver-base: {e}"))?;

        let arr = root
            .get("drivers")
            .and_then(|v| v.as_array())
            .or_else(|| root.as_array())
            .ok_or_else(|| anyhow!("Unexpected driver-base JSON format"))?;

        let mut slim = Vec::with_capacity(arr.len());
        for item in arr {
            if let Ok(spec) = serde_json::from_value::<DriverSpec>(item.clone()) {
                if !spec.manufacturer.is_empty() && !spec.model.is_empty() {
                    slim.push(spec);
                }
            }
        }
        if slim.is_empty() {
            return Err(anyhow!("Downloaded driver database was empty"));
        }

        fs::create_dir_all(storage_dir)?;
        let out_json = serde_json::to_string(&slim)?;
        fs::write(storage_dir.join("drivers.json"), out_json)?;

        let count = slim.len();
        self.drivers = slim;
        self.source = "synced".to_string();
        Ok(count)
    }
}
