use crate::models::{CalibrationCapture, CalibrationProfile, CalibrationStepKind, PhasorPair};
use chrono::Utc;
use num_complex::Complex64;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CalibrationError {
    #[error("Calibration capture for '{0:?}' clipped (>= -0.17 dBFS). Lower the drive level and retry.")]
    Clipped(CalibrationStepKind),
    #[error("Calibration capture for '{0:?}' has too little signal (< -45 dBFS). Check USB connection and mixer volume.")]
    LowSignal(CalibrationStepKind),
    #[error("Open and Short captures are indistinguishable — check that leads are actually separated for Open and clipped together for Short.")]
    OpenShortIndistinguishable,
    #[error("Load capture is too close to Open or Short — verify the {0} Ω calibration resistor is firmly connected.")]
    BadLoadStandard(f64),
    #[error("Calibration profile has mismatched frequency vector lengths")]
    LengthMismatch,
}

/// Normalize every phasor pair to unit L2 norm in C^2 and align gauge phase across adjacent bins
/// (parallel transport) so complex linear interpolation in log(f) stays smooth and singularity-free.
pub fn normalize_and_align_phasors(phasors: &[PhasorPair]) -> Vec<PhasorPair> {
    if phasors.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(phasors.len());
    let mut prev: Option<(Complex64, Complex64)> = None;

    for p in phasors {
        let mut vl = p.vl();
        let mut vr = p.vr();
        let norm = (vl.norm_sqr() + vr.norm_sqr()).sqrt();
        if norm > 1e-15 {
            vl /= norm;
            vr /= norm;
        }
        if let Some((pl, pr)) = prev {
            let dot = pl.conj() * vl + pr.conj() * vr;
            let mag = dot.norm();
            if mag > 1e-12 {
                let phase_corr = dot.conj() / mag;
                vl *= phase_corr;
                vr *= phase_corr;
            }
        }
        prev = Some((vl, vr));
        out.push(PhasorPair::new(vl, vr, p.snr_db));
    }
    out
}

#[inline]
fn det2(a: (Complex64, Complex64), b: (Complex64, Complex64)) -> Complex64 {
    a.0 * b.1 - a.1 * b.0
}

fn unwrap_angle_near(a: f64, reference: f64) -> f64 {
    let two_pi = 2.0 * std::f64::consts::PI;
    let mut d = a - reference;
    while d > std::f64::consts::PI {
        d -= two_pi;
    }
    while d < -std::f64::consts::PI {
        d += two_pi;
    }
    reference + d
}

fn interp_complex_polar(a: Complex64, b: Complex64, t: f64) -> Complex64 {
    let ma = a.norm();
    let mb = b.norm();
    let mag = ma + t * (mb - ma);
    if mag < 1e-18 {
        return Complex64::new(0.0, 0.0);
    }
    let pa = a.arg();
    let pb = unwrap_angle_near(b.arg(), pa);
    let ang = pa + t * (pb - pa);
    Complex64::from_polar(mag, ang)
}

fn interp_phasor(freqs: &[f64], phasors: &[PhasorPair], target_f: f64) -> (Complex64, Complex64) {
    if freqs.is_empty() || phasors.is_empty() {
        return (Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0));
    }
    if target_f <= freqs[0] || freqs.len() == 1 {
        return (phasors[0].vl(), phasors[0].vr());
    }
    let last = freqs.len() - 1;
    if target_f >= freqs[last] {
        return (phasors[last].vl(), phasors[last].vr());
    }

    let idx = freqs.partition_point(|&f| f < target_f);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    if i0 == i1 {
        return (phasors[i0].vl(), phasors[i0].vr());
    }
    let f0 = freqs[i0];
    let f1 = freqs[i1];
    // Linear in frequency preserves constant-time-delay phase (e.g., 1-sample ADC skew)
    let t = ((target_f - f0) / (f1 - f0)).clamp(0.0, 1.0);

    let vl = interp_complex_polar(phasors[i0].vl(), phasors[i1].vl(), t);
    let vr = interp_complex_polar(phasors[i0].vr(), phasors[i1].vr(), t);
    (vl, vr)
}

/// Validate Open, Short, and Load captures and construct a persistent CalibrationProfile.
pub fn validate_and_build_calibration(
    open_cap: &CalibrationCapture,
    short_cap: &CalibrationCapture,
    load_cap: &CalibrationCapture,
    r_cal_ohm: f64,
) -> Result<CalibrationProfile, CalibrationError> {
    for cap in [open_cap, short_cap, load_cap] {
        if cap.levels.clipped {
            return Err(CalibrationError::Clipped(cap.step));
        }
        if cap.levels.low_signal {
            return Err(CalibrationError::LowSignal(cap.step));
        }
    }

    if open_cap.freqs.len() != short_cap.freqs.len()
        || open_cap.freqs.len() != load_cap.freqs.len()
        || open_cap.freqs.len() != open_cap.phasors.len()
        || short_cap.freqs.len() != short_cap.phasors.len()
        || load_cap.freqs.len() != load_cap.phasors.len()
    {
        return Err(CalibrationError::LengthMismatch);
    }

    let open_norm = normalize_and_align_phasors(&open_cap.phasors);
    let short_norm = normalize_and_align_phasors(&short_cap.phasors);
    let load_norm = normalize_and_align_phasors(&load_cap.phasors);

    // Check separation around midband (median bin)
    let mid = open_cap.freqs.len() / 2;
    let o_mid = (open_norm[mid].vl(), open_norm[mid].vr());
    let s_mid = (short_norm[mid].vl(), short_norm[mid].vr());
    let l_mid = (load_norm[mid].vl(), load_norm[mid].vr());

    let d_os = det2(o_mid, s_mid).norm();
    let d_ls = det2(l_mid, s_mid).norm();
    let d_ol = det2(o_mid, l_mid).norm();

    if d_os < 0.02 {
        return Err(CalibrationError::OpenShortIndistinguishable);
    }
    if d_ls < 0.005 || d_ol < 0.005 {
        return Err(CalibrationError::BadLoadStandard(r_cal_ohm));
    }

    // Estimate effective internal sense resistor magnitude at ~1 kHz
    // For a simple divider, |Z_sense| ~ R_cal * |det(O, L)| / |det(L, S)| * norm correction
    // More concretely, evaluate cross-ratio sensitivity at midband:
    let k_idx = open_cap
        .freqs
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| ((*a - 1000.0).abs()).total_cmp(&((*b - 1000.0).abs())))
        .map(|(i, _)| i)
        .unwrap_or(mid);
    let o_k = (open_norm[k_idx].vl(), open_norm[k_idx].vr());
    let s_k = (short_norm[k_idx].vl(), short_norm[k_idx].vr());
    let l_k = (load_norm[k_idx].vl(), load_norm[k_idx].vr());
    let ratio = det2(o_k, l_k).norm() / det2(l_k, s_k).norm().max(1e-9);
    let estimated_r_sense_ohm = (r_cal_ohm * ratio).clamp(1.0, 100_000.0);

    // Estimate lead resistance from residual difference near short vs DC/1kHz (informational)
    let estimated_lead_r_ohm = 0.0;

    Ok(CalibrationProfile {
        device_key: load_cap.device_key.clone(),
        sample_rate: load_cap.sample_rate,
        r_cal_ohm,
        freqs: open_cap.freqs.clone(),
        short_phasors: short_norm,
        open_phasors: open_norm,
        load_phasors: load_norm,
        estimated_r_sense_ohm,
        estimated_lead_r_ohm,
        created_at: Utc::now().to_rfc3339(),
    })
}

/// Compute complex DUT impedance using the exact 3-standard SOL projective cross-ratio:
/// Z = R_cal * (det(DUT, S) * det(O, L)) / (det(O, DUT) * det(L, S))
pub fn compute_impedance_sol(
    dut_phasors: &[PhasorPair],
    dut_freqs: &[f64],
    cal: &CalibrationProfile,
) -> Vec<Complex64> {
    dut_freqs
        .iter()
        .zip(dut_phasors.iter())
        .map(|(&f, dut)| {
            let s = interp_phasor(&cal.freqs, &cal.short_phasors, f);
            let o = interp_phasor(&cal.freqs, &cal.open_phasors, f);
            let l = interp_phasor(&cal.freqs, &cal.load_phasors, f);
            let x = (dut.vl(), dut.vr());

            let num = det2(x, s) * det2(o, l);
            let den = det2(o, x) * det2(l, s);
            if den.norm() < 1e-18 {
                Complex64::new(1e7, 0.0)
            } else {
                let z = cal.r_cal_ohm * (num / den);
                // Clamp absurd open-circuit noise spikes cleanly
                if z.norm() > 1e7 {
                    z / z.norm() * 1e7
                } else {
                    z
                }
            }
        })
        .collect()
}
