use crate::audio::{AudioBackend, LiveFrame, ProgressCallback};
use crate::calibration::{compute_impedance_sol, validate_and_build_calibration};
use crate::drivers::DriverDatabase;
use crate::dsp::{
    analyze_log_chirp, analyze_spot_tone, analyze_stepped_sine, build_log_chirp, build_spot_tone,
    build_stepped_sine, coherent_lockin, generate_log_freqs,
};
use crate::export::{sweep_to_csv, sweep_to_zma};
use crate::lcr::interpret_lcr;
use crate::models::{
    CalibrationCapture, CalibrationProfile, CalibrationStepKind, ImpedanceSweep, LiveModeConfig,
    LiveModeKind, SweepConfig, SweepMode, TsAnalysisRequest, WsBroadcast,
};
use crate::storage::Storage;
use crate::ts_params::{analyze_enclosure, solve_ts_analysis};
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

const INDEX_HTML: &str = include_str!("../web/index.html");
const STYLES_CSS: &str = include_str!("../web/styles.css");
const APP_JS: &str = include_str!("../web/app.js");
const CHARTS_JS: &str = include_str!("../web/charts.js");
const UPLOT_JS: &str = include_str!("../web/vendor/uPlot.iife.min.js");
const UPLOT_CSS: &str = include_str!("../web/vendor/uPlot.min.css");

pub struct AppState {
    pub audio: Arc<dyn AudioBackend>,
    pub storage: Storage,
    pub drivers: Mutex<DriverDatabase>,
    pub pending_cal: Mutex<HashMap<String, CalibrationCapture>>,
    pub calibration: Mutex<Option<CalibrationProfile>>,
    pub sweeps: Mutex<Vec<ImpedanceSweep>>,
    pub live_config: Mutex<LiveModeConfig>,
    pub ws_tx: broadcast::Sender<WsBroadcast>,
}

impl AppState {
    pub fn new(audio: Arc<dyn AudioBackend>, storage: Storage) -> Arc<Self> {
        let calibration = storage.load_calibration();
        let sweeps = storage.load_sweeps();
        let drivers = DriverDatabase::load(storage.dir());
        let (ws_tx, _) = broadcast::channel::<WsBroadcast>(64);

        let state = Arc::new(Self {
            audio,
            storage,
            drivers: Mutex::new(drivers),
            pending_cal: Mutex::new(HashMap::new()),
            calibration: Mutex::new(calibration),
            sweeps: Mutex::new(sweeps),
            live_config: Mutex::new(LiveModeConfig::default()),
            ws_tx,
        });

        // Forward audio live frames into WebSocket broadcasts (including live LCR computation)
        let mut rx = state.audio.subscribe_live_frames();
        let state_weak = Arc::downgrade(&state);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(frame) => {
                        if let Some(st) = state_weak.upgrade() {
                            st.handle_live_frame(frame);
                        } else {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        state
    }

    fn handle_live_frame(&self, frame: LiveFrame) {
        let mode = frame.config.mode;
        let _ = self.ws_tx.send(WsBroadcast::Levels {
            levels: frame.levels.clone(),
            mode,
        });

        if mode == LiveModeKind::Lcr {
            let cal_opt = self.calibration.lock().unwrap().clone();
            if let Some(cal) = cal_opt {
                let phasor = coherent_lockin(
                    &frame.left,
                    &frame.right,
                    frame.config.freq_hz,
                    frame.config.sample_rate,
                );
                let z_vec = compute_impedance_sol(&[phasor], &[frame.config.freq_hz], &cal);
                if let Some(&z) = z_vec.first() {
                    let reading = interpret_lcr(z, frame.config.freq_hz, phasor.snr_db, frame.levels);
                    let _ = self.ws_tx.send(WsBroadcast::Lcr { reading });
                }
            }
        }
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/styles.css", get(serve_css))
        .route("/app.js", get(serve_app_js))
        .route("/charts.js", get(serve_charts_js))
        .route("/vendor/uPlot.iife.min.js", get(serve_uplot_js))
        .route("/vendor/uPlot.min.css", get(serve_uplot_css))
        .route("/api/devices", get(api_devices))
        .route("/api/status", get(api_status))
        .route("/api/calibration", get(api_get_calibration))
        .route("/api/calibration/step", post(api_calibration_step))
        .route("/api/calibration/finalize", post(api_calibration_finalize))
        .route("/api/calibration/verify", post(api_calibration_verify))
        .route("/api/sweep", post(api_run_sweep))
        .route("/api/sweeps", get(api_list_sweeps))
        .route("/api/sweeps/{id}", patch(api_rename_sweep).delete(api_delete_sweep))
        .route("/api/sweeps/{id}/export", get(api_export_sweep))
        .route("/api/ts/analyze", post(api_ts_analyze))
        .route("/api/drivers/search", get(api_drivers_search))
        .route("/api/drivers/status", get(api_drivers_status))
        .route("/api/drivers/sync", post(api_drivers_sync))
        .route("/api/live/mode", post(api_set_live_mode))
        .route("/ws/live", get(ws_live_handler))
        .with_state(state)
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn serve_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLES_CSS)
}

async fn serve_app_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], APP_JS)
}

async fn serve_charts_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], CHARTS_JS)
}

async fn serve_uplot_js() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], UPLOT_JS)
}

async fn serve_uplot_css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], UPLOT_CSS)
}

fn api_error(status: StatusCode, msg: impl ToString) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": msg.to_string() })),
    )
        .into_response()
}

#[derive(Serialize)]
struct StatusResponse {
    version: &'static str,
    calibrated: bool,
    calibration_r_cal: Option<f64>,
    calibration_r_sense: Option<f64>,
    calibration_date: Option<String>,
    pending_steps: Vec<CalibrationStepKind>,
    sweep_count: usize,
    live_mode: LiveModeConfig,
}

async fn api_devices(State(state): State<Arc<AppState>>) -> Response {
    let audio = Arc::clone(&state.audio);
    match tokio::task::spawn_blocking(move || audio.list_devices()).await {
        Ok(Ok(devs)) => Json(devs).into_response(),
        Ok(Err(e)) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_status(State(state): State<Arc<AppState>>) -> Response {
    let cal = state.calibration.lock().unwrap().clone();
    let pending: Vec<CalibrationStepKind> = state
        .pending_cal
        .lock()
        .unwrap()
        .values()
        .map(|c| c.step)
        .collect();
    let sweep_count = state.sweeps.lock().unwrap().len();
    let live_mode = state.live_config.lock().unwrap().clone();

    Json(StatusResponse {
        version: env!("CARGO_PKG_VERSION"),
        calibrated: cal.is_some(),
        calibration_r_cal: cal.as_ref().map(|c| c.r_cal_ohm),
        calibration_r_sense: cal.as_ref().map(|c| c.estimated_r_sense_ohm),
        calibration_date: cal.as_ref().map(|c| c.created_at.clone()),
        pending_steps: pending,
        sweep_count,
        live_mode,
    })
    .into_response()
}

#[derive(Serialize)]
struct CalibrationInfoResponse {
    profile: Option<CalibrationProfile>,
    pending_steps: Vec<CalibrationStepKind>,
}

async fn api_get_calibration(State(state): State<Arc<AppState>>) -> Response {
    let profile = state.calibration.lock().unwrap().clone();
    let pending_steps: Vec<CalibrationStepKind> = state
        .pending_cal
        .lock()
        .unwrap()
        .values()
        .map(|c| c.step)
        .collect();
    Json(CalibrationInfoResponse {
        profile,
        pending_steps,
    })
    .into_response()
}

#[derive(Deserialize)]
struct CalStepRequest {
    step: CalibrationStepKind,
    drive_level: Option<f64>,
    sample_rate: Option<u32>,
    input_device: Option<String>,
    output_device: Option<String>,
}

#[derive(Serialize)]
struct CalStepResponse {
    step: CalibrationStepKind,
    levels: crate::models::ChannelLevels,
    mean_snr_db: f64,
    points: usize,
}

async fn api_calibration_step(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CalStepRequest>,
) -> Response {
    let sr = req.sample_rate.unwrap_or(48000);
    let drive = req.drive_level.unwrap_or(0.5).clamp(0.05, 0.95);
    let freqs = generate_log_freqs(5.0, 20000.0, 12);
    let audio = Arc::clone(&state.audio);
    let ws_tx = state.ws_tx.clone();
    let in_dev = req.input_device.clone();
    let out_dev = req.output_device.clone();
    let step_kind = req.step;

    let res = tokio::task::spawn_blocking(move || {
        let _ = ws_tx.send(WsBroadcast::CalibrationProgress {
            step: step_kind,
            progress: 0.02,
            freq_hz: freqs.first().copied(),
            levels: crate::models::ChannelLevels::default(),
        });
        let plan = build_stepped_sine(&freqs, sr, drive);
        let segments = plan.segments.clone();
        let ws_cb = ws_tx.clone();
        let cb: ProgressCallback = Arc::new(move |progress, payload_idx, levels| {
            let freq_hz = segments
                .iter()
                .find(|s| payload_idx < s.active_start + s.active_len)
                .or_else(|| segments.last())
                .map(|s| s.freq_hz);
            let _ = ws_cb.send(WsBroadcast::CalibrationProgress {
                step: step_kind,
                progress,
                freq_hz,
                levels,
            });
        });

        let rec = audio.play_and_record_with_progress(
            &plan.tx,
            sr,
            drive,
            in_dev.as_deref(),
            out_dev.as_deref(),
            Some(cb),
        )?;
        let phasors = analyze_stepped_sine(&rec.left, &rec.right, &plan);
        let _ = ws_tx.send(WsBroadcast::CalibrationProgress {
            step: step_kind,
            progress: 1.0,
            freq_hz: freqs.last().copied(),
            levels: rec.levels.clone(),
        });
        let device_key = format!(
            "{}|{}",
            in_dev.as_deref().unwrap_or("auto"),
            out_dev.as_deref().unwrap_or("auto")
        );
        Ok::<_, anyhow::Error>(CalibrationCapture {
            step: step_kind,
            freqs,
            phasors,
            levels: rec.levels,
            sample_rate: sr,
            device_key,
        })
    })
    .await;

    match res {
        Ok(Ok(cap)) => {
            if cap.levels.clipped {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Input clipped (L: {:.1} dBFS, R: {:.1} dBFS). Lower the drive level and retry.",
                        cap.levels.left_peak_dbfs, cap.levels.right_peak_dbfs
                    ),
                );
            }
            if cap.levels.low_signal {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "Signal too weak (L: {:.1} dBFS, R: {:.1} dBFS). Raise drive level or check USB/mixer volume.",
                        cap.levels.left_peak_dbfs, cap.levels.right_peak_dbfs
                    ),
                );
            }
            let mean_snr_db =
                cap.phasors.iter().map(|p| p.snr_db).sum::<f64>() / cap.phasors.len().max(1) as f64;
            let resp = CalStepResponse {
                step: cap.step,
                levels: cap.levels.clone(),
                mean_snr_db,
                points: cap.freqs.len(),
            };
            let key = format!("{:?}", cap.step);
            state.pending_cal.lock().unwrap().insert(key, cap);
            Json(resp).into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_REQUEST, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct CalFinalizeRequest {
    r_cal_ohm: Option<f64>,
}

async fn api_calibration_finalize(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CalFinalizeRequest>,
) -> Response {
    let r_cal = req.r_cal_ohm.unwrap_or(1000.0);
    if !(1.0..=1_000_000.0).contains(&r_cal) {
        return api_error(StatusCode::BAD_REQUEST, "Reference resistor must be between 1 Ω and 1 MΩ.");
    }

    let pending = state.pending_cal.lock().unwrap().clone();
    let open = pending.get("Open");
    let short = pending.get("Short");
    let load = pending.get("Load");

    let (Some(o), Some(s), Some(l)) = (open, short, load) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "All three steps (Open, Short, Load) must be captured before finalizing.",
        );
    };

    match validate_and_build_calibration(o, s, l, r_cal) {
        Ok(profile) => {
            if let Err(e) = state.storage.save_calibration(&profile) {
                return api_error(StatusCode::INTERNAL_SERVER_ERROR, e);
            }
            *state.calibration.lock().unwrap() = Some(profile.clone());
            Json(profile).into_response()
        }
        Err(e) => api_error(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct CalVerifyRequest {
    freq_hz: Option<f64>,
    drive_level: Option<f64>,
    sample_rate: Option<u32>,
    input_device: Option<String>,
    output_device: Option<String>,
}

async fn api_calibration_verify(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CalVerifyRequest>,
) -> Response {
    let Some(cal) = state.calibration.lock().unwrap().clone() else {
        return api_error(StatusCode::BAD_REQUEST, "No saved calibration profile found.");
    };
    let freq = req.freq_hz.unwrap_or(1000.0).clamp(20.0, 20000.0);
    let drive = req.drive_level.unwrap_or(0.5).clamp(0.05, 0.95);
    let sr = req.sample_rate.unwrap_or(cal.sample_rate);
    let audio = Arc::clone(&state.audio);

    let res = tokio::task::spawn_blocking(move || {
        let plan = build_spot_tone(freq, sr, drive, 0.12);
        let rec = audio.play_and_record(
            &plan.tx,
            sr,
            drive,
            req.input_device.as_deref(),
            req.output_device.as_deref(),
        )?;
        let phasor = analyze_spot_tone(&rec.left, &rec.right, &plan);
        let z_vec = compute_impedance_sol(&[phasor], &[freq], &cal);
        let reading = interpret_lcr(z_vec[0], freq, phasor.snr_db, rec.levels);
        Ok::<_, anyhow::Error>(reading)
    })
    .await;

    match res {
        Ok(Ok(reading)) => Json(reading).into_response(),
        Ok(Err(e)) => api_error(StatusCode::BAD_REQUEST, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct RunSweepRequest {
    name: Option<String>,
    #[serde(flatten)]
    config: SweepConfig,
}

async fn api_run_sweep(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RunSweepRequest>,
) -> Response {
    let Some(cal) = state.calibration.lock().unwrap().clone() else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Please complete SOL Calibration before running a sweep.",
        );
    };

    let cfg = req.config;
    let freqs = generate_log_freqs(cfg.f_start, cfg.f_stop, cfg.points_per_octave);
    let audio = Arc::clone(&state.audio);
    let ws_tx = state.ws_tx.clone();
    let cal_clone = cal.clone();

    let res = tokio::task::spawn_blocking(move || {
        let sr = cfg.sample_rate;
        let drive = cfg.drive_level.clamp(0.05, 0.95);
        let (phasors, levels) = match cfg.mode {
            SweepMode::LogChirp => {
                let _ = ws_tx.send(WsBroadcast::SweepProgress {
                    progress: 0.05,
                    freq_hz: Some(cfg.f_start),
                    z_mag_ohm: None,
                    phase_deg: None,
                });
                let plan = build_log_chirp(cfg.f_start, cfg.f_stop, 3.5, sr, drive);
                let ws_cb = ws_tx.clone();
                let f1 = cfg.f_start;
                let f2 = cfg.f_stop;
                let cb: ProgressCallback = Arc::new(move |progress, _payload_idx, levels| {
                    let _ = ws_cb.send(WsBroadcast::Levels {
                        levels,
                        mode: LiveModeKind::Monitor,
                    });
                    let est_f = f1 * (f2 / f1).powf(progress.clamp(0.0, 1.0));
                    let _ = ws_cb.send(WsBroadcast::SweepProgress {
                        progress: 0.05 + progress * 0.85,
                        freq_hz: Some(est_f),
                        z_mag_ohm: None,
                        phase_deg: None,
                    });
                });
                let rec = audio.play_and_record_with_progress(
                    &plan.tx,
                    sr,
                    drive,
                    cfg.input_device.as_deref(),
                    cfg.output_device.as_deref(),
                    Some(cb),
                )?;
                let _ = ws_tx.send(WsBroadcast::SweepProgress {
                    progress: 0.92,
                    freq_hz: None,
                    z_mag_ohm: None,
                    phase_deg: None,
                });
                let ph = analyze_log_chirp(&rec.left, &rec.right, &plan, &freqs);
                (ph, rec.levels)
            }
            SweepMode::SteppedSine => {
                let chunk_count = 4usize;
                let chunk_size = (freqs.len() + chunk_count - 1) / chunk_count;
                let mut all_phasors = Vec::with_capacity(freqs.len());
                let mut worst_levels = crate::models::ChannelLevels::default();
                let mut first = true;

                for (ci, chunk) in freqs.chunks(chunk_size).enumerate() {
                    let plan = build_stepped_sine(chunk, sr, drive);
                    let segments = plan.segments.clone();
                    let ws_cb = ws_tx.clone();
                    let cb: ProgressCallback = Arc::new(move |progress, payload_idx, levels| {
                        let _ = ws_cb.send(WsBroadcast::Levels {
                            levels,
                            mode: LiveModeKind::Monitor,
                        });
                        let freq_hz = segments
                            .iter()
                            .find(|s| payload_idx < s.active_start + s.active_len)
                            .or_else(|| segments.last())
                            .map(|s| s.freq_hz);
                        let overall = (ci as f64 + progress) / chunk_count as f64;
                        let _ = ws_cb.send(WsBroadcast::SweepProgress {
                            progress: overall,
                            freq_hz,
                            z_mag_ohm: None,
                            phase_deg: None,
                        });
                    });
                    let rec = audio.play_and_record_with_progress(
                        &plan.tx,
                        sr,
                        drive,
                        cfg.input_device.as_deref(),
                        cfg.output_device.as_deref(),
                        Some(cb),
                    )?;
                    if first {
                        worst_levels = rec.levels.clone();
                        first = false;
                    } else {
                        worst_levels.left_peak_dbfs = worst_levels.left_peak_dbfs.max(rec.levels.left_peak_dbfs);
                        worst_levels.right_peak_dbfs = worst_levels.right_peak_dbfs.max(rec.levels.right_peak_dbfs);
                        worst_levels.clipped |= rec.levels.clipped;
                        worst_levels.low_signal &= rec.levels.low_signal;
                    }
                    let ph = analyze_stepped_sine(&rec.left, &rec.right, &plan);
                    let z_chunk = compute_impedance_sol(&ph, chunk, &cal_clone);
                    let last_z = z_chunk.last().copied();
                    all_phasors.extend(ph);
                    let _ = ws_tx.send(WsBroadcast::SweepProgress {
                        progress: (ci + 1) as f64 / chunk_count as f64,
                        freq_hz: chunk.last().copied(),
                        z_mag_ohm: last_z.map(|z| z.norm()),
                        phase_deg: last_z.map(|z| z.arg().to_degrees()),
                    });
                }
                (all_phasors, worst_levels)
            }
        };

        let z_complex = compute_impedance_sol(&phasors, &freqs, &cal_clone);
        let z_real: Vec<f64> = z_complex.iter().map(|z| z.re).collect();
        let z_imag: Vec<f64> = z_complex.iter().map(|z| z.im).collect();
        let z_mag: Vec<f64> = z_complex.iter().map(|z| z.norm()).collect();
        let phase_deg: Vec<f64> = z_complex.iter().map(|z| z.arg().to_degrees()).collect();
        let snr_db: Vec<f64> = phasors.iter().map(|p| p.snr_db).collect();
        let enclosure = analyze_enclosure(&freqs, &z_mag);

        let sweep = ImpedanceSweep {
            id: Uuid::new_v4().to_string(),
            name: req.name.unwrap_or_else(|| {
                format!(
                    "Sweep {}",
                    Utc::now().format("%H:%M:%S")
                )
            }),
            created_at: Utc::now().to_rfc3339(),
            mode: cfg.mode,
            freqs,
            z_real,
            z_imag,
            z_mag,
            phase_deg,
            snr_db,
            levels,
            enclosure_analysis: Some(enclosure),
        };
        Ok::<_, anyhow::Error>(sweep)
    })
    .await;

    match res {
        Ok(Ok(sweep)) => {
            let mut sweeps = state.sweeps.lock().unwrap();
            sweeps.insert(0, sweep.clone());
            let _ = state.storage.save_sweeps(&sweeps);
            Json(sweep).into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_REQUEST, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_list_sweeps(State(state): State<Arc<AppState>>) -> Response {
    let sweeps = state.sweeps.lock().unwrap().clone();
    Json(sweeps).into_response()
}

#[derive(Deserialize)]
struct RenameSweepRequest {
    name: String,
}

async fn api_rename_sweep(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<RenameSweepRequest>,
) -> Response {
    let mut sweeps = state.sweeps.lock().unwrap();
    if let Some(sw) = sweeps.iter_mut().find(|s| s.id == id) {
        sw.name = req.name;
        let updated = sw.clone();
        let _ = state.storage.save_sweeps(&sweeps);
        Json(updated).into_response()
    } else {
        api_error(StatusCode::NOT_FOUND, "Sweep not found")
    }
}

async fn api_delete_sweep(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let mut sweeps = state.sweeps.lock().unwrap();
    let orig = sweeps.len();
    sweeps.retain(|s| s.id != id);
    if sweeps.len() == orig {
        api_error(StatusCode::NOT_FOUND, "Sweep not found")
    } else {
        let _ = state.storage.save_sweeps(&sweeps);
        Json(serde_json::json!({ "deleted": id })).into_response()
    }
}

#[derive(Deserialize)]
struct ExportQuery {
    format: Option<String>,
}

async fn api_export_sweep(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<ExportQuery>,
) -> Response {
    let sweep = {
        let sweeps = state.sweeps.lock().unwrap();
        sweeps.iter().find(|s| s.id == id).cloned()
    };
    let Some(sweep) = sweep else {
        return api_error(StatusCode::NOT_FOUND, "Sweep not found");
    };

    let fmt = q.format.as_deref().unwrap_or("zma").to_ascii_lowercase();
    let safe_name: String = sweep
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();

    match fmt.as_str() {
        "csv" => {
            let body = sweep_to_csv(&sweep);
            (
                [
                    (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{safe_name}.csv\""),
                    ),
                ],
                body,
            )
                .into_response()
        }
        _ => {
            let body = sweep_to_zma(&sweep);
            (
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{safe_name}.zma\""),
                    ),
                ],
                body,
            )
                .into_response()
        }
    }
}

async fn api_ts_analyze(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TsAnalysisRequest>,
) -> Response {
    let sweeps = state.sweeps.lock().unwrap().clone();
    let Some(free) = sweeps.iter().find(|s| s.id == req.free_air_sweep_id) else {
        return api_error(StatusCode::NOT_FOUND, "Free-air sweep not found");
    };
    let second = req
        .second_sweep_id
        .as_ref()
        .and_then(|sid| sweeps.iter().find(|s| &s.id == sid));

    if req.second_sweep_id.is_some() && second.is_none() {
        return api_error(StatusCode::NOT_FOUND, "Second sweep not found");
    }

    match solve_ts_analysis(free, second, &req) {
        Ok(res) => Json(res).into_response(),
        Err(e) => api_error(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct DriverSearchQuery {
    q: Option<String>,
    limit: Option<usize>,
}

async fn api_drivers_search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DriverSearchQuery>,
) -> Response {
    let db = state.drivers.lock().unwrap();
    let hits = db.search(query.q.as_deref().unwrap_or(""), query.limit.unwrap_or(12));
    Json(hits).into_response()
}

async fn api_drivers_status(State(state): State<Arc<AppState>>) -> Response {
    let db = state.drivers.lock().unwrap();
    Json(serde_json::json!({
        "count": db.count(),
        "source": db.source(),
        "attribution": "Data from driver-base (https://github.com/JonathanDCohen/driver-base), CC BY 4.0"
    }))
    .into_response()
}

async fn api_drivers_sync(State(state): State<Arc<AppState>>) -> Response {
    let dir = state.storage.dir().to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        let mut fresh = DriverDatabase::load(&dir);
        let count = fresh.sync_from_github(&dir)?;
        Ok::<_, anyhow::Error>((fresh, count))
    })
    .await;

    match res {
        Ok(Ok((fresh, count))) => {
            *state.drivers.lock().unwrap() = fresh;
            Json(serde_json::json!({ "count": count, "source": "synced" })).into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_GATEWAY, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn api_set_live_mode(
    State(state): State<Arc<AppState>>,
    Json(cfg): Json<LiveModeConfig>,
) -> Response {
    let audio = Arc::clone(&state.audio);
    let cfg_clone = cfg.clone();
    match tokio::task::spawn_blocking(move || audio.set_live_mode(cfg_clone)).await {
        Ok(Ok(())) => {
            *state.live_config.lock().unwrap() = cfg.clone();
            Json(cfg).into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_REQUEST, e),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn ws_live_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(|socket| handle_ws(socket, state))
}

async fn handle_ws(mut socket: WebSocket, state: Arc<AppState>) {
    let mut rx = state.ws_tx.subscribe();
    while let Ok(msg) = rx.recv().await {
        if let Ok(text) = serde_json::to_string(&msg) {
            if socket.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    }
}
