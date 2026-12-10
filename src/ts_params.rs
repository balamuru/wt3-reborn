use crate::models::{
    EnclosureAnalysis, EnclosureKind, FreeAirTsParams, FullTsParams, ImpedanceSweep,
    SecondSweepMethod, TsAnalysisRequest, TsAnalysisResult,
};
use anyhow::{anyhow, Result};
use num_complex::Complex64;
use std::f64::consts::PI;

fn eval_model(
    f: f64,
    re: f64,
    r_es: f64,
    fs: f64,
    qms: f64,
    k_leach: f64,
    beta: f64,
) -> Complex64 {
    let w = 2.0 * PI * f;
    let ws = 2.0 * PI * fs;
    let c_mes = qms / (ws * r_es);
    let l_ces = r_es / (ws * qms);

    let y_mot = Complex64::new(1.0 / r_es, w * c_mes - 1.0 / (w * l_ces));
    let z_mot = if y_mot.norm_sqr() > 1e-30 {
        Complex64::new(1.0, 0.0) / y_mot
    } else {
        Complex64::new(r_es, 0.0)
    };

    let angle = 0.5 * PI * beta;
    let mag_vc = k_leach * w.powf(beta);
    let z_vc = Complex64::new(mag_vc * angle.cos(), mag_vc * angle.sin());

    Complex64::new(re, 0.0) + z_vc + z_mot
}

fn sigmoid_beta(u: f64) -> f64 {
    let s = 1.0 / (1.0 + (-u.clamp(-12.0, 12.0)).exp());
    0.25 + 0.75 * s
}

fn inv_sigmoid_beta(beta: f64) -> f64 {
    let p = ((beta.clamp(0.26, 0.995) - 0.25) / 0.75).clamp(1e-4, 1.0 - 1e-4);
    (p / (1.0 - p)).ln()
}

fn solve_linear_system(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for i in 0..n {
        let mut piv = i;
        let mut max_v = a[i][i].abs();
        for r in (i + 1)..n {
            if a[r][i].abs() > max_v {
                max_v = a[r][i].abs();
                piv = r;
            }
        }
        if max_v < 1e-18 {
            return None;
        }
        a.swap(i, piv);
        b.swap(i, piv);

        let diag = a[i][i];
        for c in i..n {
            a[i][c] /= diag;
        }
        b[i] /= diag;

        for r in 0..n {
            if r != i {
                let factor = a[r][i];
                if factor.abs() > 0.0 {
                    for c in i..n {
                        a[r][c] -= factor * a[i][c];
                    }
                    b[r] -= factor * b[i];
                }
            }
        }
    }
    Some(b)
}

fn interp_x_crossing(f0: f64, z0: f64, f1: f64, z1: f64, target: f64) -> f64 {
    if (z1 - z0).abs() < 1e-12 {
        return 0.5 * (f0 + f1);
    }
    let t = ((target - z0) / (z1 - z0)).clamp(0.0, 1.0);
    (f0.ln() + t * (f1.ln() - f0.ln())).exp()
}

pub fn fit_free_air_ts(
    freqs: &[f64],
    z_real: &[f64],
    z_imag: &[f64],
    dmm_re_ohm: Option<f64>,
) -> Result<(FreeAirTsParams, Vec<f64>, Vec<f64>, Vec<f64>, f64, f64)> {
    let n = freqs.len().min(z_real.len()).min(z_imag.len());
    if n < 12 {
        return Err(anyhow!("Need at least 12 frequency points for T/S parameter fitting"));
    }

    let z_mag: Vec<f64> = (0..n)
        .map(|i| Complex64::new(z_real[i], z_imag[i]).norm())
        .collect();

    // Primary resonance search (prefer < 2500 Hz for woofers/mids; fallback to full band for tweeters)
    let low_band_end = freqs.partition_point(|&f| f <= 2500.0).max(n.min(8));
    let mut i_peak = 0usize;
    let mut z_max = 0.0_f64;
    for i in 0..low_band_end {
        if z_mag[i] > z_max {
            z_max = z_mag[i];
            i_peak = i;
        }
    }
    if z_max < 1.15 * z_mag.iter().copied().fold(f64::INFINITY, f64::min) {
        for i in 0..n {
            if z_mag[i] > z_max {
                z_max = z_mag[i];
                i_peak = i;
            }
        }
    }
    let fs_init = freqs[i_peak].clamp(5.0, 15000.0);

    // Estimate Re if not provided via DMM
    let re_init = if let Some(re_dmm) = dmm_re_ohm {
        re_dmm.max(0.2)
    } else {
        let mut re_candidates: Vec<f64> = freqs
            .iter()
            .zip(z_real.iter())
            .filter(|&(&f, &r)| (f > fs_init * 1.8 && f < fs_init * 8.0 && r > 0.2) || (f < fs_init * 0.45 && r > 0.2))
            .map(|(_, &r)| r)
            .collect();
        if re_candidates.is_empty() {
            re_candidates = z_real.iter().copied().filter(|&r| r > 0.2).collect();
        }
        re_candidates.sort_by(|a, b| a.total_cmp(b));
        let idx_q = (re_candidates.len() / 10).min(re_candidates.len().saturating_sub(1));
        re_candidates
            .get(idx_q)
            .copied()
            .unwrap_or(z_max * 0.2)
            .clamp(0.4, (z_max * 0.85).max(0.5))
    };

    let r0 = (re_init * z_max).sqrt();
    let mut f1_init = freqs[0];
    for i in (1..=i_peak).rev() {
        if z_mag[i] >= r0 && z_mag[i - 1] <= r0 {
            f1_init = interp_x_crossing(freqs[i - 1], z_mag[i - 1], freqs[i], z_mag[i], r0);
            break;
        }
    }
    let mut f2_init = freqs[n - 1];
    for i in (i_peak + 1)..n {
        if z_mag[i - 1] >= r0 && z_mag[i] <= r0 {
            f2_init = interp_x_crossing(freqs[i - 1], z_mag[i - 1], freqs[i], z_mag[i], r0);
            break;
        }
    }

    let bw = (f2_init - f1_init).max(fs_init * 0.02);
    let r_ratio = (z_max / re_init).max(1.1);
    let qms_init = (fs_init * r_ratio.sqrt() / bw).clamp(0.4, 35.0);
    let r_es_init = (z_max - re_init).max(0.5);

    // Leach inductance seed from high-frequency reactance
    let beta_init = 0.72_f64;
    let mut k_samples = Vec::new();
    for i in 0..n {
        if freqs[i] > (fs_init * 4.0).max(800.0) && z_imag[i] > 0.05 {
            let w = 2.0 * PI * freqs[i];
            let k_est = z_imag[i] / (w.powf(beta_init) * (0.5 * PI * beta_init).sin());
            if k_est.is_finite() && k_est > 0.0 {
                k_samples.push(k_est);
            }
        }
    }
    k_samples.sort_by(|a, b| a.total_cmp(b));
    let k_init = k_samples
        .get(k_samples.len() / 2)
        .copied()
        .unwrap_or(1e-4)
        .clamp(1e-7, 0.5);

    // Parameter vector packing
    let re_fixed = dmm_re_ohm.map(|v| v.max(0.2));
    let mut p: Vec<f64> = if re_fixed.is_some() {
        vec![
            r_es_init.ln(),
            fs_init.ln(),
            qms_init.ln(),
            k_init.ln(),
            inv_sigmoid_beta(beta_init),
        ]
    } else {
        vec![
            re_init.ln(),
            r_es_init.ln(),
            fs_init.ln(),
            qms_init.ln(),
            k_init.ln(),
            inv_sigmoid_beta(beta_init),
        ]
    };

    let unpack = |params: &[f64]| -> (f64, f64, f64, f64, f64, f64) {
        if let Some(re_val) = re_fixed {
            (
                re_val,
                params[0].clamp(-2.0, 9.0).exp(),
                params[1].clamp(1.0, 10.0).exp(),
                params[2].clamp(-1.5, 4.5).exp(),
                params[3].clamp(-18.0, 0.0).exp(),
                sigmoid_beta(params[4]),
            )
        } else {
            (
                params[0].clamp(-1.5, 6.0).exp(),
                params[1].clamp(-2.0, 9.0).exp(),
                params[2].clamp(1.0, 10.0).exp(),
                params[3].clamp(-1.5, 4.5).exp(),
                params[4].clamp(-18.0, 0.0).exp(),
                sigmoid_beta(params[5]),
            )
        }
    };

    // Residuals vector (2 * n real/imag normalized residuals)
    let residuals_fn = |params: &[f64]| -> Vec<f64> {
        let (re, r_es, fs, qms, k_leach, beta) = unpack(params);
        let mut res = Vec::with_capacity(2 * n);
        for i in 0..n {
            let pred = eval_model(freqs[i], re, r_es, fs, qms, k_leach, beta);
            let meas = Complex64::new(z_real[i], z_imag[i]);
            let diff = pred - meas;
            // Balanced scale + extra emphasis around resonance
            let res_band = if freqs[i] >= fs_init * 0.3 && freqs[i] <= fs_init * 3.5 {
                1.4
            } else {
                1.0
            };
            let denom = (meas.norm() + 1.0) * 0.5;
            let weight = res_band / denom;
            // Mild Huber compression against single-bin glitches
            let huber = |x: f64| -> f64 {
                let ax = x.abs();
                let delta = 0.25;
                if ax <= delta {
                    x
                } else {
                    x.signum() * (delta * (2.0 * ax - delta)).sqrt()
                }
            };
            res.push(huber(diff.re * weight));
            res.push(huber(diff.im * weight));
        }
        res
    };

    let cost_fn = |r: &[f64]| -> f64 { r.iter().map(|&x| x * x).sum::<f64>() };

    // Damped Levenberg-Marquardt loop
    let m = p.len();
    let mut lambda = 1e-2_f64;
    let mut r_curr = residuals_fn(&p);
    let mut cost_curr = cost_fn(&r_curr);

    for _iter in 0..80 {
        let mut jac = vec![vec![0.0_f64; m]; 2 * n];
        for j in 0..m {
            let eps = 1e-5;
            let mut p_hi = p.clone();
            let mut p_lo = p.clone();
            p_hi[j] += eps;
            p_lo[j] -= eps;
            let r_hi = residuals_fn(&p_hi);
            let r_lo = residuals_fn(&p_lo);
            for i in 0..(2 * n) {
                jac[i][j] = (r_hi[i] - r_lo[i]) / (2.0 * eps);
            }
        }

        let mut jt_j = vec![vec![0.0_f64; m]; m];
        let mut jt_r = vec![0.0_f64; m];
        for i in 0..(2 * n) {
            for a in 0..m {
                jt_r[a] -= jac[i][a] * r_curr[i];
                for b in a..m {
                    jt_j[a][b] += jac[i][a] * jac[i][b];
                }
            }
        }
        for a in 0..m {
            for b in 0..a {
                jt_j[a][b] = jt_j[b][a];
            }
            jt_j[a][a] += lambda * (jt_j[a][a].max(1e-6));
        }

        let Some(step) = solve_linear_system(jt_j, jt_r) else {
            lambda *= 10.0;
            continue;
        };

        let step_norm: f64 = step.iter().map(|&x| x * x).sum::<f64>().sqrt();
        if step_norm < 1e-7 {
            break;
        }

        let p_next: Vec<f64> = p.iter().zip(step.iter()).map(|(&a, &b)| a + b).collect();
        let r_next = residuals_fn(&p_next);
        let cost_next = cost_fn(&r_next);

        if cost_next < cost_curr {
            let rel_improv = (cost_curr - cost_next) / cost_curr.max(1e-12);
            p = p_next;
            r_curr = r_next;
            cost_curr = cost_next;
            lambda = (lambda * 0.35).max(1e-7);
            if rel_improv < 1e-7 {
                break;
            }
        } else {
            lambda = (lambda * 5.0).min(1e6);
        }
    }

    let (re, r_es, fs, qms, k_leach, beta) = unpack(&p);
    let ws = 2.0 * PI * fs;
    let c_mes_f = qms / (ws * r_es);
    let l_ces_h = r_es / (ws * qms);
    let qes = qms * (re / r_es);
    let qts = (qms * qes) / (qms + qes);

    let le_at = |f: f64| -> f64 {
        let w = 2.0 * PI * f;
        k_leach * w.powf(beta - 1.0) * (0.5 * PI * beta).sin() * 1000.0
    };

    // Predicted model curve + goodness of fit
    let mut model_z_mag = Vec::with_capacity(n);
    let mut model_phase_deg = Vec::with_capacity(n);
    let mut sq_err = 0.0_f64;
    let mean_mag = z_mag.iter().sum::<f64>() / n as f64;
    let mut ss_tot = 0.0_f64;
    let mut model_zmax = 0.0_f64;

    for i in 0..n {
        let z_p = eval_model(freqs[i], re, r_es, fs, qms, k_leach, beta);
        let m_p = z_p.norm();
        if m_p > model_zmax {
            model_zmax = m_p;
        }
        model_z_mag.push(m_p);
        model_phase_deg.push(z_p.arg().to_degrees());

        let err = m_p - z_mag[i];
        sq_err += err * err;
        let dt = z_mag[i] - mean_mag;
        ss_tot += dt * dt;
    }

    let rmse_ohm = (sq_err / n as f64).sqrt();
    let r_squared = if ss_tot > 1e-12 {
        (1.0 - sq_err / ss_tot).clamp(-1.0, 1.0)
    } else {
        1.0
    };

    // Exact geometric-mean f1/f2 from the fitted model
    let z_at_fs = eval_model(fs, re, r_es, fs, qms, k_leach, beta).norm().max(model_zmax);
    let r0_fit = (re * z_at_fs).sqrt();
    let mut f1 = f1_init;
    let mut f2 = f2_init;
    let peak_idx_m = model_z_mag
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(i, _)| i)
        .unwrap_or(i_peak);
    for i in (1..=peak_idx_m).rev() {
        if model_z_mag[i] >= r0_fit && model_z_mag[i - 1] <= r0_fit {
            f1 = interp_x_crossing(freqs[i - 1], model_z_mag[i - 1], freqs[i], model_z_mag[i], r0_fit);
            break;
        }
    }
    for i in (peak_idx_m + 1)..n {
        if model_z_mag[i - 1] >= r0_fit && model_z_mag[i] <= r0_fit {
            f2 = interp_x_crossing(freqs[i - 1], model_z_mag[i - 1], freqs[i], model_z_mag[i], r0_fit);
            break;
        }
    }

    let params = FreeAirTsParams {
        re_ohm: re,
        fs_hz: fs,
        z_max_ohm: z_at_fs,
        qms,
        qes,
        qts,
        le_1khz_mh: le_at(1000.0),
        le_10khz_mh: le_at(10000.0),
        leach_k: k_leach,
        leach_beta: beta,
        r_es_ohm: r_es,
        c_mes_uf: c_mes_f * 1e6,
        l_ces_mh: l_ces_h * 1e3,
        f1_hz: f1,
        f2_hz: f2,
    };

    Ok((
        params,
        freqs[..n].to_vec(),
        model_z_mag,
        model_phase_deg,
        r_squared,
        rmse_ohm,
    ))
}

pub fn solve_ts_analysis(
    free_sweep: &ImpedanceSweep,
    second_sweep: Option<&ImpedanceSweep>,
    req: &TsAnalysisRequest,
) -> Result<TsAnalysisResult> {
    let (free_air, model_freqs, model_z_mag, model_phase_deg, r_squared, rmse_ohm) =
        fit_free_air_ts(
            &free_sweep.freqs,
            &free_sweep.z_real,
            &free_sweep.z_imag,
            req.dmm_re_ohm,
        )?;

    let mut warnings = Vec::new();
    if r_squared < 0.97 {
        warnings.push(format!(
            "Model fit R² = {r_squared:.4} is lower than expected — check alligator clips or ensure driver is mounted rigidly in free air."
        ));
    }

    let temp_c = req.air_temp_c.unwrap_or(22.0);
    let c_sound = 331.3 + 0.606 * temp_c;
    let rho0 = 1.2929 * (273.15 / (273.15 + temp_c));

    let sd_cm2 = if let Some(sd) = req.sd_cm2 {
        Some(sd)
    } else if let Some(d_mm) = req.piston_diameter_mm {
        let r_cm = (d_mm * 0.1) * 0.5;
        Some(PI * r_cm * r_cm)
    } else {
        None
    };

    let mut second_fit = None;
    let mut full = None;

    if let Some(sec) = second_sweep {
        let (sec_params, _, _, _, sec_r2, _) = fit_free_air_ts(
            &sec.freqs,
            &sec.z_real,
            &sec.z_imag,
            req.dmm_re_ohm.or(Some(free_air.re_ohm)),
        )?;
        if sec_r2 < 0.96 {
            warnings.push(format!("Second sweep fit R² = {sec_r2:.4} is noisy."));
        }

        let Some(sd_cm2_val) = sd_cm2 else {
            return Err(anyhow!(
                "Piston diameter (mm) or effective area Sd (cm²) is required when computing full T/S parameters."
            ));
        };
        let sd_m2 = sd_cm2_val * 1e-4;
        let method = req.method.unwrap_or(SecondSweepMethod::AddedMass);

        let (mms_kg, cms_m_per_n, vas_m3, method_label) = match method {
            SecondSweepMethod::AddedMass => {
                let m_add_g = req
                    .added_mass_g
                    .filter(|&m| m > 0.0)
                    .ok_or_else(|| anyhow!("Added mass (grams) must be > 0"))?;
                if sec_params.fs_hz >= free_air.fs_hz * 0.95 {
                    return Err(anyhow!(
                        "Added-mass resonance ({:.2} Hz) is not sufficiently lower than free-air Fs ({:.2} Hz).",
                        sec_params.fs_hz,
                        free_air.fs_hz
                    ));
                }
                let shift_pct = (free_air.fs_hz - sec_params.fs_hz) / free_air.fs_hz * 100.0;
                if shift_pct < 15.0 {
                    warnings.push(format!(
                        "Frequency shift with added mass was only {shift_pct:.1}% (recommended 20–40% for highest Vas accuracy)."
                    ));
                }
                let qes_drift = (sec_params.qes - free_air.qes).abs() / free_air.qes;
                let expected_qes_ratio = free_air.fs_hz / sec_params.fs_hz;
                let actual_qes_ratio = sec_params.qes / free_air.qes;
                let ratio_err = (actual_qes_ratio - expected_qes_ratio).abs() / expected_qes_ratio;
                if ratio_err > 0.15 && qes_drift > 0.15 {
                    warnings.push(
                        "Added-mass Qes shifted slightly differently than ideal mass loading — verify mass is rigidly coupled to dust cap/cone."
                            .to_string(),
                    );
                }

                let m_add_kg = m_add_g * 1e-3;
                let ratio_sq = (free_air.fs_hz / sec_params.fs_hz).powi(2);
                let mms_kg = m_add_kg / (ratio_sq - 1.0);
                let cms = 1.0 / ((2.0 * PI * free_air.fs_hz).powi(2) * mms_kg);
                let vas_m3 = rho0 * c_sound * c_sound * cms * sd_m2 * sd_m2;
                (mms_kg, cms, vas_m3, "Added Mass".to_string())
            }
            SecondSweepMethod::SealedBox => {
                let vb_l = req
                    .box_volume_l
                    .filter(|&v| v > 0.0)
                    .ok_or_else(|| anyhow!("Sealed test box net volume (liters) must be > 0"))?;
                let vb_m3 = vb_l * 1e-3;
                let factor = (sec_params.fs_hz * sec_params.qes) / (free_air.fs_hz * free_air.qes) - 1.0;
                if factor <= 0.02 {
                    return Err(anyhow!(
                        "Sealed-box Fc*Qec ({:.2} * {:.3}) must exceed free-air Fs*Qes ({:.2} * {:.3}).",
                        sec_params.fs_hz,
                        sec_params.qes,
                        free_air.fs_hz,
                        free_air.qes
                    ));
                }
                let vas_m3 = vb_m3 * factor;
                let cms = vas_m3 / (rho0 * c_sound * c_sound * sd_m2 * sd_m2);
                let mms_kg = 1.0 / ((2.0 * PI * free_air.fs_hz).powi(2) * cms);
                (mms_kg, cms, vas_m3, "Known Sealed Box".to_string())
            }
        };

        let ws = 2.0 * PI * free_air.fs_hz;
        let rms = ws * mms_kg / free_air.qms;
        let bl = (ws * mms_kg * free_air.re_ohm / free_air.qes).sqrt();
        let eta0 = (4.0 * PI * PI * free_air.fs_hz.powi(3) * vas_m3)
            / (c_sound.powi(3) * free_air.qes);
        let spl_1w = 112.1 + 10.0 * eta0.max(1e-12).log10();
        let spl_2v83 = spl_1w + 10.0 * (8.0 / free_air.re_ohm).log10();
        let ebp = free_air.fs_hz / free_air.qes;

        second_fit = Some(sec_params);
        full = Some(FullTsParams {
            sd_cm2: sd_cm2_val,
            vas_liters: vas_m3 * 1000.0,
            mms_g: mms_kg * 1000.0,
            cms_mm_per_n: cms_m_per_n * 1000.0,
            rms_kg_per_s: rms,
            bl_tm: bl,
            eta0_percent: eta0 * 100.0,
            spl_1w_1m_db: spl_1w,
            spl_2v83_1m_db: spl_2v83,
            ebp_hz: ebp,
            method: method_label,
        });
    }

    Ok(TsAnalysisResult {
        free_air,
        second_fit,
        full,
        model_freqs,
        model_z_mag,
        model_phase_deg,
        r_squared,
        rmse_ohm,
        warnings,
    })
}

/// Automatic peak / vented saddle detector for in-box or free-air impedance curves.
pub fn analyze_enclosure(freqs: &[f64], z_mag: &[f64]) -> EnclosureAnalysis {
    let n = freqs.len().min(z_mag.len());
    if n < 7 {
        return EnclosureAnalysis {
            kind: EnclosureKind::FlatOrComponent,
            f_peak_1_hz: None,
            z_peak_1_ohm: None,
            f_peak_2_hz: None,
            z_peak_2_ohm: None,
            f_b_hz: None,
            z_fb_ohm: None,
        };
    }

    // Light 3-point smoothing for peak detection
    let mut smooth = z_mag[..n].to_vec();
    for i in 1..(n - 1) {
        smooth[i] = 0.25 * z_mag[i - 1] + 0.5 * z_mag[i] + 0.25 * z_mag[i + 1];
    }

    let mut sorted = smooth.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let baseline = sorted[n / 4].max(0.5);

    // Search local peaks in speaker bass/mid band (up to 1500 Hz)
    let end_idx = freqs.partition_point(|&f| f <= 1500.0).min(n - 1).max(2);
    let mut peaks: Vec<(usize, f64, f64)> = Vec::new();
    for i in 1..end_idx {
        if smooth[i] > smooth[i - 1] && smooth[i] >= smooth[i + 1] && smooth[i] > baseline * 1.35 {
            // Merge very close micro-peaks within 15% frequency
            if let Some(last) = peaks.last_mut() {
                if freqs[i] / last.1 < 1.18 {
                    if smooth[i] > last.2 {
                        *last = (i, freqs[i], z_mag[i]);
                    }
                    continue;
                }
            }
            peaks.push((i, freqs[i], z_mag[i]));
        }
    }

    // Keep top 2 peaks by height
    if peaks.len() >= 2 {
        let mut by_height = peaks.clone();
        by_height.sort_by(|a, b| b.2.total_cmp(&a.2));
        let mut top2 = vec![by_height[0], by_height[1]];
        top2.sort_by_key(|p| p.0);

        let (i1, f1, z1) = top2[0];
        let (i2, f2, z2) = top2[1];
        if i2 > i1 + 1 {
            let mut min_i = i1 + 1;
            let mut min_z = z_mag[min_i];
            for i in (i1 + 1)..i2 {
                if z_mag[i] < min_z {
                    min_z = z_mag[i];
                    min_i = i;
                }
            }
            if min_z < 0.78 * z1.min(z2) {
                return EnclosureAnalysis {
                    kind: EnclosureKind::VentedDualPeak,
                    f_peak_1_hz: Some(f1),
                    z_peak_1_ohm: Some(z1),
                    f_peak_2_hz: Some(f2),
                    z_peak_2_ohm: Some(z2),
                    f_b_hz: Some(freqs[min_i]),
                    z_fb_ohm: Some(min_z),
                };
            }
        }
    }

    if let Some(&(_, f1, z1)) = peaks.iter().max_by(|a, b| a.2.total_cmp(&b.2)) {
        return EnclosureAnalysis {
            kind: EnclosureKind::SinglePeak,
            f_peak_1_hz: Some(f1),
            z_peak_1_ohm: Some(z1),
            f_peak_2_hz: None,
            z_peak_2_ohm: None,
            f_b_hz: None,
            z_fb_ohm: None,
        };
    }

    EnclosureAnalysis {
        kind: EnclosureKind::FlatOrComponent,
        f_peak_1_hz: None,
        z_peak_1_ohm: None,
        f_peak_2_hz: None,
        z_peak_2_ohm: None,
        f_b_hz: None,
        z_fb_ohm: None,
    }
}
