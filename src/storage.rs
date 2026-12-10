use crate::models::{CalibrationProfile, ImpedanceSweep};
use anyhow::Result;
use directories::ProjectDirs;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Storage {
    dir: PathBuf,
}

impl Storage {
    pub fn default_platform() -> Result<Self> {
        let dir = if let Some(pd) = ProjectDirs::from("org", "wt3reborn", "wt3-reborn") {
            pd.config_dir().to_path_buf()
        } else {
            PathBuf::from(".wt3-reborn")
        };
        Self::new(dir)
    }

    pub fn new(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn calibration_path(&self) -> PathBuf {
        self.dir.join("calibration.json")
    }

    fn sweeps_path(&self) -> PathBuf {
        self.dir.join("sweeps.json")
    }

    pub fn load_calibration(&self) -> Option<CalibrationProfile> {
        let data = fs::read_to_string(self.calibration_path()).ok()?;
        serde_json::from_str(&data).ok()
    }

    pub fn save_calibration(&self, profile: &CalibrationProfile) -> Result<()> {
        let json = serde_json::to_string_pretty(profile)?;
        fs::write(self.calibration_path(), json)?;
        Ok(())
    }

    pub fn load_sweeps(&self) -> Vec<ImpedanceSweep> {
        let Ok(data) = fs::read_to_string(self.sweeps_path()) else {
            return Vec::new();
        };
        serde_json::from_str(&data).unwrap_or_default()
    }

    pub fn save_sweeps(&self, sweeps: &[ImpedanceSweep]) -> Result<()> {
        let json = serde_json::to_string_pretty(sweeps)?;
        fs::write(self.sweeps_path(), json)?;
        Ok(())
    }
}
