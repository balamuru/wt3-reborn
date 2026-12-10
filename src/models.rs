use num_complex::Complex64;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub is_output: bool,
    pub recommended_wt3: bool,
    pub supported_rates: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChannelLevels {
    pub left_peak_dbfs: f64,
    pub right_peak_dbfs: f64,
    pub left_rms_dbfs: f64,
    pub right_rms_dbfs: f64,
    pub clipped: bool,
    pub low_signal: bool,
}

impl Default for ChannelLevels {
    fn default() -> Self {
        Self {
            left_peak_dbfs: -120.0,
            right_peak_dbfs: -120.0,
            left_rms_dbfs: -120.0,
            right_rms_dbfs: -120.0,
            clipped: false,
            low_signal: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct PhasorPair {
    pub vl_re: f64,
    pub vl_im: f64,
    pub vr_re: f64,
    pub vr_im: f64,
    pub snr_db: f64,
}

impl PhasorPair {
    pub fn new(vl: Complex64, vr: Complex64, snr_db: f64) -> Self {
        Self {
            vl_re: vl.re,
            vl_im: vl.im,
            vr_re: vr.re,
            vr_im: vr.im,
            snr_db,
        }
    }

    pub fn vl(&self) -> Complex64 {
        Complex64::new(self.vl_re, self.vl_im)
    }

    pub fn vr(&self) -> Complex64 {
        Complex64::new(self.vr_re, self.vr_im)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SweepMode {
    SteppedSine,
    LogChirp,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SweepConfig {
    pub mode: SweepMode,
    pub f_start: f64,
    pub f_stop: f64,
    pub points_per_octave: usize,
    pub drive_level: f64,
    pub sample_rate: u32,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
}

impl Default for SweepConfig {
    fn default() -> Self {
        Self {
            mode: SweepMode::SteppedSine,
            f_start: 5.0,
            f_stop: 20000.0,
            points_per_octave: 24,
            drive_level: 0.5,
            sample_rate: 48000,
            input_device: None,
            output_device: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationStepKind {
    Open,
    Short,
    Load,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CalibrationCapture {
    pub step: CalibrationStepKind,
    pub freqs: Vec<f64>,
    pub phasors: Vec<PhasorPair>,
    pub levels: ChannelLevels,
    pub sample_rate: u32,
    pub device_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CalibrationProfile {
    pub device_key: String,
    pub sample_rate: u32,
    pub r_cal_ohm: f64,
    pub freqs: Vec<f64>,
    pub short_phasors: Vec<PhasorPair>,
    pub open_phasors: Vec<PhasorPair>,
    pub load_phasors: Vec<PhasorPair>,
    pub estimated_r_sense_ohm: f64,
    pub estimated_lead_r_ohm: f64,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnclosureKind {
    SinglePeak,
    VentedDualPeak,
    FlatOrComponent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnclosureAnalysis {
    pub kind: EnclosureKind,
    pub f_peak_1_hz: Option<f64>,
    pub z_peak_1_ohm: Option<f64>,
    pub f_peak_2_hz: Option<f64>,
    pub z_peak_2_ohm: Option<f64>,
    pub f_b_hz: Option<f64>,
    pub z_fb_ohm: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImpedanceSweep {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub mode: SweepMode,
    pub freqs: Vec<f64>,
    pub z_real: Vec<f64>,
    pub z_imag: Vec<f64>,
    pub z_mag: Vec<f64>,
    pub phase_deg: Vec<f64>,
    pub snr_db: Vec<f64>,
    pub levels: ChannelLevels,
    pub enclosure_analysis: Option<EnclosureAnalysis>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FreeAirTsParams {
    pub re_ohm: f64,
    pub fs_hz: f64,
    pub z_max_ohm: f64,
    pub qms: f64,
    pub qes: f64,
    pub qts: f64,
    pub le_1khz_mh: f64,
    pub le_10khz_mh: f64,
    pub leach_k: f64,
    pub leach_beta: f64,
    pub r_es_ohm: f64,
    pub c_mes_uf: f64,
    pub l_ces_mh: f64,
    pub f1_hz: f64,
    pub f2_hz: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FullTsParams {
    pub sd_cm2: f64,
    pub vas_liters: f64,
    pub mms_g: f64,
    pub cms_mm_per_n: f64,
    pub rms_kg_per_s: f64,
    pub bl_tm: f64,
    pub eta0_percent: f64,
    pub spl_1w_1m_db: f64,
    pub spl_2v83_1m_db: f64,
    pub ebp_hz: f64,
    pub method: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecondSweepMethod {
    AddedMass,
    SealedBox,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TsAnalysisRequest {
    pub free_air_sweep_id: String,
    pub dmm_re_ohm: Option<f64>,
    pub piston_diameter_mm: Option<f64>,
    pub sd_cm2: Option<f64>,
    pub air_temp_c: Option<f64>,
    pub second_sweep_id: Option<String>,
    pub method: Option<SecondSweepMethod>,
    pub added_mass_g: Option<f64>,
    pub box_volume_l: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TsAnalysisResult {
    pub free_air: FreeAirTsParams,
    pub second_fit: Option<FreeAirTsParams>,
    pub full: Option<FullTsParams>,
    pub model_freqs: Vec<f64>,
    pub model_z_mag: Vec<f64>,
    pub model_phase_deg: Vec<f64>,
    pub r_squared: f64,
    pub rmse_ohm: f64,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ComponentType {
    Resistor,
    Inductor,
    Capacitor,
    Open,
    Short,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LcrReading {
    pub freq_hz: f64,
    pub z_mag_ohm: f64,
    pub phase_deg: f64,
    pub r_series_ohm: f64,
    pub x_series_ohm: f64,
    pub l_henries: Option<f64>,
    pub c_farads: Option<f64>,
    pub q_factor: Option<f64>,
    pub d_factor: Option<f64>,
    pub component_type: ComponentType,
    pub snr_db: f64,
    pub levels: ChannelLevels,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LiveModeKind {
    Off,
    Monitor,
    Lcr,
    Tone,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveModeConfig {
    pub mode: LiveModeKind,
    pub freq_hz: f64,
    pub drive_level: f64,
    pub sample_rate: u32,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
}

impl Default for LiveModeConfig {
    fn default() -> Self {
        Self {
            mode: LiveModeKind::Off,
            freq_hz: 1000.0,
            drive_level: 0.5,
            sample_rate: 48000,
            input_device: None,
            output_device: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsBroadcast {
    Levels {
        levels: ChannelLevels,
        mode: LiveModeKind,
    },
    Lcr {
        reading: LcrReading,
    },
    SweepProgress {
        progress: f64,
        freq_hz: Option<f64>,
        z_mag_ohm: Option<f64>,
        phase_deg: Option<f64>,
    },
    CalibrationProgress {
        step: CalibrationStepKind,
        progress: f64,
        freq_hz: Option<f64>,
        levels: ChannelLevels,
    },
    Error {
        message: String,
    },
}
