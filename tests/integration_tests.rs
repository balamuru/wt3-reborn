use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use num_complex::Complex64;
use rustfft::FftPlanner;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tower::ServiceExt;
use wt3_reborn::audio::{AudioBackend, LiveFrame, PlayRecResult};
use wt3_reborn::calibration::{compute_impedance_sol, validate_and_build_calibration};
use wt3_reborn::dsp::{
    analyze_log_chirp, analyze_spot_tone, analyze_stepped_sine, build_log_chirp, build_spot_tone,
    build_stepped_sine, frame_with_pilot, generate_log_freqs,
};
use wt3_reborn::export::{sweep_to_csv, sweep_to_zma};
use wt3_reborn::lcr::interpret_lcr;
use wt3_reborn::models::{
    AudioDeviceInfo, CalibrationCapture, CalibrationStepKind, ComponentType, EnclosureKind,
    ImpedanceSweep, LiveModeConfig, SecondSweepMethod, SweepMode, TsAnalysisRequest,
};
use wt3_reborn::server::{build_router, AppState};
use wt3_reborn::storage::Storage;
use wt3_reborn::ts_params::{analyze_enclosure, fit_free_air_ts, solve_ts_analysis};

#[derive(Clone, Copy)]
enum BridgeTopology {
    /// Ch0 = V_source (or buffered ref), Ch1 = V_dut across divider with R_sense
    SingleEndedDivider,
    /// Ch0 = I * R_sense (current channel), Ch1 = V_dut, swapped vs topology A
    DifferentialSwapped,
}

#[derive(Clone)]
enum VirtualLoad {
    Open,
    Short,
    Resistor(f64),
    Inductor { l_h: f64, dcr: f64 },
    Capacitor { c_f: f64, esr: f64 },
    Speaker {
        re: f64,
        r_es: f64,
        fs: f64,
        qms: f64,
        k_leach: f64,
        beta: f64,
    },
}

impl VirtualLoad {
    fn impedance_at(&self, freq: f64) -> Complex64 {
        let w = 2.0 * PI * freq.max(1e-3);
        match *self {
            VirtualLoad::Open => Complex64::new(1e9, 0.0),
            VirtualLoad::Short => Complex64::new(0.0, 0.0),
            VirtualLoad::Resistor(r) => Complex64::new(r, 0.0),
            VirtualLoad::Inductor { l_h, dcr } => Complex64::new(dcr, w * l_h),
            VirtualLoad::Capacitor { c_f, esr } => Complex64::new(esr, -1.0 / (w * c_f)),
            VirtualLoad::Speaker {
                re,
                r_es,
                fs,
                qms,
                k_leach,
                beta,
            } => {
                let ws = 2.0 * PI * fs;
                let c_mes = qms / (ws * r_es);
                let l_ces = r_es / (ws * qms);
                let y_mot = Complex64::new(1.0 / r_es, w * c_mes - 1.0 / (w * l_ces));
                let z_mot = Complex64::new(1.0, 0.0) / y_mot;
                let ang = 0.5 * PI * beta;
                let mag_vc = k_leach * w.powf(beta);
                let z_vc = Complex64::new(mag_vc * ang.cos(), mag_vc * ang.sin());
                Complex64::new(re, 0.0) + z_vc + z_mot
            }
        }
    }
}

struct VirtualWt3Backend {
    topology: BridgeTopology,
    r_sense: f64,
    gain_skew_r: f64,
    one_sample_skew: bool,
    latency_samples: usize,
    inject_hd2: f64,
    load: Mutex<VirtualLoad>,
    live_tx: broadcast::Sender<LiveFrame>,
}

impl VirtualWt3Backend {
    fn new(topology: BridgeTopology, r_sense: f64) -> Self {
        let (live_tx, _) = broadcast::channel(8);
        Self {
            topology,
            r_sense,
            gain_skew_r: 1.045,
            one_sample_skew: true,
            latency_samples: 1700,
            inject_hd2: 0.0,
            load: Mutex::new(VirtualLoad::Resistor(1000.0)),
            live_tx,
        }
    }

    fn set_load(&self, load: VirtualLoad) {
        *self.load.lock().unwrap() = load;
    }

    /// Frequency-domain simulation of realistic non-ideal WT3 analog bridge + lead parasitics + ADC skew.
    fn simulate_capture(&self, tx: &[f32], sample_rate: u32) -> (Vec<f32>, Vec<f32>) {
        let n_total = self.latency_samples + tx.len() + 512;
        let fft_len = n_total.next_power_of_two();
        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(fft_len);
        let ifft = planner.plan_fft_inverse(fft_len);

        let mut x_spec = vec![Complex64::new(0.0, 0.0); fft_len];
        for (i, &s) in tx.iter().enumerate() {
            let nl = if self.inject_hd2 > 0.0 {
                self.inject_hd2 * (s as f64) * (s as f64)
            } else {
                0.0
            };
            x_spec[i] = Complex64::new(s as f64 + nl, 0.0);
        }
        fft.process(&mut x_spec);

        let mut l_spec = vec![Complex64::new(0.0, 0.0); fft_len];
        let mut r_spec = vec![Complex64::new(0.0, 0.0); fft_len];
        let load = self.load.lock().unwrap().clone();
        let sr = sample_rate as f64;

        for k in 0..fft_len {
            let bin = if k <= fft_len / 2 {
                k as f64
            } else {
                (k as isize - fft_len as isize) as f64
            };
            let freq = bin * sr / fft_len as f64;
            let abs_f = freq.abs().max(0.5);
            let sign = if freq >= 0.0 { 1.0 } else { -1.0 };
            let w = sign * 2.0 * PI * abs_f;

            let mut z_dut = load.impedance_at(abs_f);
            if freq < 0.0 {
                z_dut = z_dut.conj();
            }

            // Realistic fixture parasitics: lead R + L in series, stray C in parallel
            let z_lead = Complex64::new(0.18, w * 2.0e-6);
            let z_series = z_dut + z_lead;
            let y_stray = Complex64::new(0.0, w * 50e-12);
            let z_eff = Complex64::new(1.0, 0.0) / (Complex64::new(1.0, 0.0) / z_series + y_stray);

            let (h_l, h_r) = match self.topology {
                BridgeTopology::SingleEndedDivider => {
                    let h_src = Complex64::new(0.85, 0.0);
                    let h_dut = h_src * (z_eff / (z_eff + self.r_sense));
                    (h_src, h_dut)
                }
                BridgeTopology::DifferentialSwapped => {
                    let h_dut = 0.85 * (z_eff / (z_eff + self.r_sense));
                    let h_i = 0.85 * (self.r_sense / (z_eff + self.r_sense));
                    (h_i, h_dut)
                }
            };

            let lat_phase = Complex64::from_polar(1.0, -w * (self.latency_samples as f64 / sr));
            let skew_phase = if self.one_sample_skew {
                Complex64::from_polar(1.0, -w * (1.0 / sr))
            } else {
                Complex64::new(1.0, 0.0)
            };

            l_spec[k] = x_spec[k] * h_l * lat_phase;
            r_spec[k] = x_spec[k] * h_r * lat_phase * skew_phase * self.gain_skew_r;
        }

        ifft.process(&mut l_spec);
        ifft.process(&mut r_spec);
        let norm = 1.0 / fft_len as f64;
        let left: Vec<f32> = l_spec[..n_total].iter().map(|c| (c.re * norm) as f32).collect();
        let right: Vec<f32> = r_spec[..n_total].iter().map(|c| (c.re * norm) as f32).collect();
        (left, right)
    }
}

impl AudioBackend for VirtualWt3Backend {
    fn list_devices(&self) -> anyhow::Result<Vec<AudioDeviceInfo>> {
        Ok(vec![AudioDeviceInfo {
            id: "virtual-wt3".to_string(),
            name: "Burr-Brown from TI USB Audio CODEC (Virtual)".to_string(),
            is_input: true,
            is_output: true,
            recommended_wt3: true,
            supported_rates: vec![48000, 44100],
        }])
    }

    fn play_and_record(
        &self,
        payload: &[f32],
        sample_rate: u32,
        drive_level: f64,
        _input_device: Option<&str>,
        _output_device: Option<&str>,
    ) -> anyhow::Result<PlayRecResult> {
        let framed = frame_with_pilot(payload, sample_rate, drive_level);
        let (raw_l, raw_r) = self.simulate_capture(&framed.tx, sample_rate);
        let (aligned_l, aligned_r) =
            wt3_reborn::dsp::align_with_pilot(&raw_l, &raw_r, &framed, sample_rate)
                .ok_or_else(|| anyhow::anyhow!("Pilot sync failed in simulator"))?;
        let levels = wt3_reborn::dsp::compute_levels(&aligned_l, &aligned_r);
        Ok(PlayRecResult {
            left: aligned_l,
            right: aligned_r,
            levels,
            sample_rate,
        })
    }

    fn set_live_mode(&self, _config: LiveModeConfig) -> anyhow::Result<()> {
        Ok(())
    }

    fn subscribe_live_frames(&self) -> broadcast::Receiver<LiveFrame> {
        self.live_tx.subscribe()
    }
}

fn calibrate_virtual(backend: &VirtualWt3Backend, r_cal: f64) -> wt3_reborn::models::CalibrationProfile {
    let freqs = generate_log_freqs(10.0, 15000.0, 12);
    let cap = |step: CalibrationStepKind, load: VirtualLoad| -> CalibrationCapture {
        backend.set_load(load);
        let plan = build_stepped_sine(&freqs, 48000, 0.5);
        let rec = backend.play_and_record(&plan.tx, 48000, 0.5, None, None).unwrap();
        let phasors = analyze_stepped_sine(&rec.left, &rec.right, &plan);
        CalibrationCapture {
            step,
            freqs: freqs.clone(),
            phasors,
            levels: rec.levels,
            sample_rate: 48000,
            device_key: "virtual".to_string(),
        }
    };

    let o = cap(CalibrationStepKind::Open, VirtualLoad::Open);
    let s = cap(CalibrationStepKind::Short, VirtualLoad::Short);
    let l = cap(CalibrationStepKind::Load, VirtualLoad::Resistor(r_cal));
    validate_and_build_calibration(&o, &s, &l, r_cal).unwrap()
}

#[test]
fn test_sol_calibration_both_topologies_and_skew() {
    for (topo, rs) in [
        (BridgeTopology::SingleEndedDivider, 100.0),
        (BridgeTopology::DifferentialSwapped, 1000.0),
    ] {
        let backend = VirtualWt3Backend::new(topo, rs);
        let cal = calibrate_virtual(&backend, 1000.0);

        // Measure an 8.2 ohm resistor + 0.45 mH inductor load on a DIFFERENT frequency grid
        let test_freqs = generate_log_freqs(20.0, 12000.0, 8);
        let load = VirtualLoad::Inductor {
            l_h: 0.45e-3,
            dcr: 8.2,
        };
        backend.set_load(load.clone());
        let plan = build_stepped_sine(&test_freqs, 48000, 0.5);
        let rec = backend.play_and_record(&plan.tx, 48000, 0.5, None, None).unwrap();
        let phasors = analyze_stepped_sine(&rec.left, &rec.right, &plan);
        let z_meas = compute_impedance_sol(&phasors, &test_freqs, &cal);

        for (i, &f) in test_freqs.iter().enumerate() {
            let z_true = load.impedance_at(f);
            let mag_err_pct = ((z_meas[i].norm() - z_true.norm()).abs() / z_true.norm()) * 100.0;
            let ph_err = (z_meas[i].arg() - z_true.arg()).to_degrees().abs();
            assert!(
                mag_err_pct < 0.25,
                "Mag error too high at {f:.1} Hz: {mag_err_pct:.3}% (meas={}, true={})",
                z_meas[i].norm(),
                z_true.norm()
            );
            assert!(ph_err < 0.25, "Phase error too high at {f:.1} Hz: {ph_err:.3}°");
        }
    }
}

#[test]
fn test_ess_log_chirp_rejects_harmonics_and_recovers_load() {
    let mut backend = VirtualWt3Backend::new(BridgeTopology::DifferentialSwapped, 220.0);
    let cal = calibrate_virtual(&backend, 1000.0);

    // Inject strong 2nd harmonic distortion (5%) to verify ESS time-windowing rejects harmonics
    backend.inject_hd2 = 0.05;
    let load = VirtualLoad::Resistor(16.0);
    backend.set_load(load);

    let freqs = generate_log_freqs(25.0, 12000.0, 12);
    let plan = build_log_chirp(15.0, 18000.0, 2.5, 48000, 0.5);
    let rec = backend.play_and_record(&plan.tx, 48000, 0.5, None, None).unwrap();
    let phasors = analyze_log_chirp(&rec.left, &rec.right, &plan, &freqs);
    let z_meas = compute_impedance_sol(&phasors, &freqs, &cal);

    for (i, &f) in freqs.iter().enumerate() {
        let err = (z_meas[i].norm() - 16.0).abs() / 16.0 * 100.0;
        assert!(err < 1.5, "ESS error at {f:.1} Hz = {err:.2}% (|Z|={:.3})", z_meas[i].norm());
    }
}

#[test]
fn test_calibration_rejects_swapped_open_short() {
    let backend = VirtualWt3Backend::new(BridgeTopology::SingleEndedDivider, 100.0);
    let freqs = generate_log_freqs(20.0, 10000.0, 6);
    let plan = build_stepped_sine(&freqs, 48000, 0.5);
    backend.set_load(VirtualLoad::Open);
    let rec = backend.play_and_record(&plan.tx, 48000, 0.5, None, None).unwrap();
    let phasors = analyze_stepped_sine(&rec.left, &rec.right, &plan);
    let open_cap = CalibrationCapture {
        step: CalibrationStepKind::Open,
        freqs: freqs.clone(),
        phasors: phasors.clone(),
        levels: rec.levels.clone(),
        sample_rate: 48000,
        device_key: "v".to_string(),
    };
    let fake_short = CalibrationCapture {
        step: CalibrationStepKind::Short,
        ..open_cap.clone()
    };
    let load_cap = CalibrationCapture {
        step: CalibrationStepKind::Load,
        ..open_cap.clone()
    };
    assert!(validate_and_build_calibration(&open_cap, &fake_short, &load_cap, 1000.0).is_err());
}

#[test]
fn test_ts_solver_free_air_added_mass_and_sealed_box() {
    // Ground-truth 6.5" midwoofer
    let re_true = 5.8;
    let fs_true = 44.0;
    let qms_true = 4.2;
    let qes_true = 0.42;
    let r_es_true = re_true * (qms_true / qes_true);
    let k_leach = 0.00045;
    let beta_true = 0.74;

    let sd_cm2 = 132.7; // ~130 mm dia
    let sd_m2 = sd_cm2 * 1e-4;
    let mms_g_true = 14.5;
    let mms_kg = mms_g_true * 1e-3;
    let cms_true = 1.0 / ((2.0 * PI * fs_true).powi(2) * mms_kg);
    let c_sound = 331.3 + 0.606 * 22.0;
    let rho0 = 1.2929 * (273.15 / (273.15 + 22.0));
    let vas_m3_true = rho0 * c_sound * c_sound * cms_true * sd_m2 * sd_m2;
    let vas_l_true = vas_m3_true * 1000.0;

    let make_sweep = |id: &str, fs: f64, qms: f64, r_es: f64| -> ImpedanceSweep {
        let load = VirtualLoad::Speaker {
            re: re_true,
            r_es,
            fs,
            qms,
            k_leach,
            beta: beta_true,
        };
        let freqs = generate_log_freqs(5.0, 20000.0, 24);
        let z_vec: Vec<Complex64> = freqs.iter().map(|&f| load.impedance_at(f)).collect();
        ImpedanceSweep {
            id: id.to_string(),
            name: id.to_string(),
            created_at: "2026-12-10T00:00:00Z".to_string(),
            mode: SweepMode::SteppedSine,
            freqs,
            z_real: z_vec.iter().map(|z| z.re).collect(),
            z_imag: z_vec.iter().map(|z| z.im).collect(),
            z_mag: z_vec.iter().map(|z| z.norm()).collect(),
            phase_deg: z_vec.iter().map(|z| z.arg().to_degrees()).collect(),
            snr_db: vec![70.0; z_vec.len()],
            levels: Default::default(),
            enclosure_analysis: None,
        }
    };

    let free = make_sweep("free", fs_true, qms_true, r_es_true);
    let (fit, _, _, _, r2, _) = fit_free_air_ts(&free.freqs, &free.z_real, &free.z_imag, None).unwrap();
    assert!(r2 > 0.999, "R2={r2}");
    assert!((fit.re_ohm - re_true).abs() / re_true < 0.01);
    assert!((fit.fs_hz - fs_true).abs() / fs_true < 0.005);
    assert!((fit.qms - qms_true).abs() / qms_true < 0.01);
    assert!((fit.qes - qes_true).abs() / qes_true < 0.01);

    // Added mass 15 g
    let m_add_g = 15.0;
    let fs_mass = fs_true / (1.0 + m_add_g / mms_g_true).sqrt();
    let ratio = fs_true / fs_mass;
    let qms_mass = qms_true * ratio;
    let mass_sw = make_sweep("mass", fs_mass, qms_mass, r_es_true);

    let req_mass = TsAnalysisRequest {
        free_air_sweep_id: "free".to_string(),
        dmm_re_ohm: None,
        piston_diameter_mm: None,
        sd_cm2: Some(sd_cm2),
        air_temp_c: Some(22.0),
        second_sweep_id: Some("mass".to_string()),
        method: Some(SecondSweepMethod::AddedMass),
        added_mass_g: Some(m_add_g),
        box_volume_l: None,
    };
    let res_mass = solve_ts_analysis(&free, Some(&mass_sw), &req_mass).unwrap();
    let full = res_mass.full.unwrap();
    assert!((full.mms_g - mms_g_true).abs() / mms_g_true < 0.01);
    assert!((full.vas_liters - vas_l_true).abs() / vas_l_true < 0.015);

    // Known sealed box 14 L
    let vb_l = 14.0;
    let alpha = vas_l_true / vb_l;
    let fs_box = fs_true * (1.0 + alpha).sqrt();
    let qms_box = qms_true * (1.0 + alpha).sqrt();
    let box_sw = make_sweep("box", fs_box, qms_box, r_es_true);

    let req_box = TsAnalysisRequest {
        free_air_sweep_id: "free".to_string(),
        dmm_re_ohm: Some(re_true),
        piston_diameter_mm: None,
        sd_cm2: Some(sd_cm2),
        air_temp_c: Some(22.0),
        second_sweep_id: Some("box".to_string()),
        method: Some(SecondSweepMethod::SealedBox),
        added_mass_g: None,
        box_volume_l: Some(vb_l),
    };
    let res_box = solve_ts_analysis(&free, Some(&box_sw), &req_box).unwrap();
    let full_b = res_box.full.unwrap();
    assert!((full_b.vas_liters - vas_l_true).abs() / vas_l_true < 0.015);
}

#[test]
fn test_enclosure_vented_dual_peak_detection() {
    let freqs = generate_log_freqs(10.0, 1000.0, 24);
    let z_mag: Vec<f64> = freqs
        .iter()
        .map(|&f| {
            let p1 = 38.0 * (-((f.ln() - 26.0_f64.ln()) / 0.14).powi(2)).exp();
            let p2 = 42.0 * (-((f.ln() - 68.0_f64.ln()) / 0.16).powi(2)).exp();
            6.5 + p1 + p2
        })
        .collect();
    let ea = analyze_enclosure(&freqs, &z_mag);
    assert_eq!(ea.kind, EnclosureKind::VentedDualPeak);
    let fb = ea.f_b_hz.unwrap();
    assert!(fb > 34.0 && fb < 52.0, "fb={fb}");
}

#[test]
fn test_lcr_classification_and_exports() {
    let backend = VirtualWt3Backend::new(BridgeTopology::SingleEndedDivider, 100.0);
    let cal = calibrate_virtual(&backend, 1000.0);

    // 4.7 uF cap + 0.35 ohm ESR at 1000 Hz
    backend.set_load(VirtualLoad::Capacitor {
        c_f: 4.7e-6,
        esr: 0.35,
    });
    let plan = build_spot_tone(1000.0, 48000, 0.5, 0.1);
    let rec = backend.play_and_record(&plan.tx, 48000, 0.5, None, None).unwrap();
    let ph = analyze_spot_tone(&rec.left, &rec.right, &plan);
    let z = compute_impedance_sol(&[ph], &[1000.0], &cal)[0];
    let lcr = interpret_lcr(z, 1000.0, ph.snr_db, rec.levels);
    assert_eq!(lcr.component_type, ComponentType::Capacitor);
    let c_uf = lcr.c_farads.unwrap() * 1e6;
    assert!((c_uf - 4.7).abs() < 0.08, "c_uf={c_uf}");

    // Export check
    let sw = ImpedanceSweep {
        id: "1".to_string(),
        name: "Test".to_string(),
        created_at: "2026-12-10T00:00:00Z".to_string(),
        mode: SweepMode::SteppedSine,
        freqs: vec![10.0, 100.0],
        z_real: vec![8.0, 8.2],
        z_imag: vec![0.5, 1.2],
        z_mag: vec![8.015, 8.287],
        phase_deg: vec![3.5, 8.3],
        snr_db: vec![70.0, 72.0],
        levels: Default::default(),
        enclosure_analysis: None,
    };
    let zma = sweep_to_zma(&sw);
    assert!(zma.contains("* Freq(Hz)\tMag(Ohms)\tPhase(Deg)"));
    assert!(zma.contains("10.0000\t8.015000\t3.5000"));
    let csv = sweep_to_csv(&sw);
    assert!(csv.starts_with("freq_hz,z_mag_ohm,phase_deg"));
}

#[tokio::test]
async fn test_http_api_end_to_end() {
    let backend = Arc::new(VirtualWt3Backend::new(BridgeTopology::SingleEndedDivider, 100.0));
    let tmp = std::env::temp_dir().join(format!("wt3_test_{}", uuid::Uuid::new_v4()));
    let storage = Storage::new(&tmp).unwrap();
    let state = AppState::new(backend.clone(), storage);
    let app = build_router(state);

    // 1. Static HTML
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let html = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("WT3 Reborn"));

    // 2. Devices
    let res = app
        .clone()
        .oneshot(Request::builder().uri("/api/devices").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 3. Calibration Open -> Short -> Load -> Finalize
    for (step, load) in [
        ("open", VirtualLoad::Open),
        ("short", VirtualLoad::Short),
        ("load", VirtualLoad::Resistor(1000.0)),
    ] {
        backend.set_load(load);
        let req = Request::builder()
            .method("POST")
            .uri("/api/calibration/step")
            .header("content-type", "application/json")
            .body(Body::from(format!(r#"{{"step":"{step}","drive_level":0.5}}"#)))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/calibration/finalize")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"r_cal_ohm":1000.0}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 4. Run sweep & export .zma
    backend.set_load(VirtualLoad::Resistor(8.0));
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/sweep")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"name":"8 Ohm Test","mode":"log_chirp","f_start":20,"f_stop":10000,"points_per_octave":12}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let id = body["id"].as_str().unwrap();

    let exp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/sweeps/{id}/export?format=zma"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp.status(), StatusCode::OK);

    // 5. Driver database status & autocomplete search
    let drv_status = app
        .clone()
        .oneshot(Request::builder().uri("/api/drivers/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(drv_status.status(), StatusCode::OK);
    let drv_st_json: serde_json::Value =
        serde_json::from_slice(&drv_status.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(drv_st_json["count"].as_u64().unwrap() > 1000);

    let drv_search = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/drivers/search?q=dayton")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(drv_search.status(), StatusCode::OK);
    let hits: Vec<serde_json::Value> =
        serde_json::from_slice(&drv_search.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(!hits.is_empty());
    assert!(hits[0]["manufacturer"].as_str().unwrap().contains("Dayton"));

    let _ = std::fs::remove_dir_all(&tmp);
}
