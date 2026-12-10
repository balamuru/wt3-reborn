use crate::models::{ChannelLevels, PhasorPair};
use num_complex::Complex64;
use rustfft::FftPlanner;
use std::f64::consts::PI;

pub fn generate_log_freqs(f_start: f64, f_stop: f64, points_per_octave: usize) -> Vec<f64> {
    let f_min = f_start.max(1.0);
    let f_max = f_stop.max(f_min + 1.0);
    let ppo = points_per_octave.max(3) as f64;
    let octaves = (f_max / f_min).log2();
    let count = (octaves * ppo).round().max(2.0) as usize + 1;
    (0..count)
        .map(|i| {
            let frac = i as f64 / (count - 1) as f64;
            f_min * (f_max / f_min).powf(frac)
        })
        .collect()
}

pub fn compute_levels(left: &[f32], right: &[f32]) -> ChannelLevels {
    if left.is_empty() || right.is_empty() {
        return ChannelLevels::default();
    }
    let mut l_peak = 0.0_f64;
    let mut r_peak = 0.0_f64;
    let mut l_sq = 0.0_f64;
    let mut r_sq = 0.0_f64;

    for (&l, &r) in left.iter().zip(right.iter()) {
        let la = (l as f64).abs();
        let ra = (r as f64).abs();
        if la > l_peak {
            l_peak = la;
        }
        if ra > r_peak {
            r_peak = ra;
        }
        l_sq += (l as f64) * (l as f64);
        r_sq += (r as f64) * (r as f64);
    }

    let n = left.len().min(right.len()) as f64;
    let l_rms = (l_sq / n).sqrt();
    let r_rms = (r_sq / n).sqrt();

    let to_db = |v: f64| -> f64 {
        if v <= 1e-6 {
            -120.0
        } else {
            20.0 * v.log10()
        }
    };

    let l_peak_db = to_db(l_peak);
    let r_peak_db = to_db(r_peak);
    let clipped = l_peak >= 0.98 || r_peak >= 0.98;
    let low_signal = l_peak_db < -45.0 && r_peak_db < -45.0;

    ChannelLevels {
        left_peak_dbfs: l_peak_db,
        right_peak_dbfs: r_peak_db,
        left_rms_dbfs: to_db(l_rms),
        right_rms_dbfs: to_db(r_rms),
        clipped,
        low_signal,
    }
}

/// Build a 60 ms log pilot chirp (400 Hz -> 4000 Hz) for deterministic latency alignment.
pub fn build_pilot_chirp(sample_rate: u32, amplitude: f64) -> Vec<f32> {
    let sr = sample_rate as f64;
    let len = (0.06 * sr).round() as usize;
    let t_dur = len as f64 / sr;
    let f1 = 400.0_f64;
    let f2 = 4000.0_f64;
    let k = t_dur / (f2 / f1).ln();
    let fade = (0.005 * sr).round() as usize;

    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let t = i as f64 / sr;
        let phase = 2.0 * PI * f1 * k * ((t / k).exp() - 1.0);
        let mut env = 1.0;
        if i < fade {
            env = 0.5 * (1.0 - (PI * i as f64 / fade as f64).cos());
        } else if i >= len - fade {
            let rem = len - 1 - i;
            env = 0.5 * (1.0 - (PI * rem as f64 / fade as f64).cos());
        }
        out.push((amplitude * env * phase.sin()) as f32);
    }
    out
}

pub struct PilotFramedSignal {
    pub tx: Vec<f32>,
    pub pilot: Vec<f32>,
    pub payload_offset_in_tx: usize,
    pub payload_len: usize,
}

pub fn frame_with_pilot(payload: &[f32], sample_rate: u32, drive_level: f64) -> PilotFramedSignal {
    let sr = sample_rate as usize;
    let pre_silence = (sr as f64 * 0.10) as usize;
    let pilot_amp = drive_level.clamp(0.1, 0.9) * 0.75;
    let pilot = build_pilot_chirp(sample_rate, pilot_amp);
    let gap = (sr as f64 * 0.04) as usize;
    let post_silence = (sr as f64 * 0.22) as usize;

    let payload_offset_in_tx = pre_silence + pilot.len() + gap;
    let mut tx = Vec::with_capacity(payload_offset_in_tx + payload.len() + post_silence);
    tx.resize(pre_silence, 0.0);
    tx.extend_from_slice(&pilot);
    tx.resize(payload_offset_in_tx, 0.0);
    tx.extend_from_slice(payload);
    tx.resize(tx.len() + post_silence, 0.0);

    PilotFramedSignal {
        tx,
        pilot,
        payload_offset_in_tx,
        payload_len: payload.len(),
    }
}

/// Align recorded stereo capture to payload start using FFT cross-correlation with pilot chirp.
pub fn align_with_pilot(
    rx_left: &[f32],
    rx_right: &[f32],
    framed: &PilotFramedSignal,
    sample_rate: u32,
) -> Option<(Vec<f32>, Vec<f32>)> {
    let n_rx = rx_left.len().min(rx_right.len());
    if n_rx < framed.pilot.len() + framed.payload_len {
        return None;
    }

    // Search in the first ~1.2 seconds (covers any USB buffer delay)
    let search_len = n_rx.min((sample_rate as usize * 3) / 2);
    let fft_len = (search_len + framed.pilot.len()).next_power_of_two();

    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);

    let mut pilot_spec = vec![Complex64::new(0.0, 0.0); fft_len];
    for (i, &s) in framed.pilot.iter().enumerate() {
        pilot_spec[i] = Complex64::new(s as f64, 0.0);
    }
    fft.process(&mut pilot_spec);

    let correlate = |sig: &[f32]| -> (usize, f64) {
        let mut buf = vec![Complex64::new(0.0, 0.0); fft_len];
        for (i, &s) in sig[..search_len].iter().enumerate() {
            buf[i] = Complex64::new(s as f64, 0.0);
        }
        fft.process(&mut buf);
        for (b, p) in buf.iter_mut().zip(pilot_spec.iter()) {
            *b *= p.conj();
        }
        ifft.process(&mut buf);

        let max_valid_lag = search_len.saturating_sub(framed.pilot.len());
        let mut best_idx = 0usize;
        let mut best_val = -1.0_f64;
        for (idx, c) in buf.iter().take(max_valid_lag + 1).enumerate() {
            let v = c.re.abs();
            if v > best_val {
                best_val = v;
                best_idx = idx;
            }
        }
        (best_idx, best_val)
    };

    let (lag_l, score_l) = correlate(rx_left);
    let (lag_r, score_r) = correlate(rx_right);
    let pilot_lag = if score_l >= score_r { lag_l } else { lag_r };

    let gap_plus_pilot = framed.payload_offset_in_tx - (framed.payload_offset_in_tx - framed.pilot.len() - ((sample_rate as f64 * 0.04) as usize));
    let _ = gap_plus_pilot;
    let gap = (sample_rate as f64 * 0.04) as usize;
    let payload_start = pilot_lag + framed.pilot.len() + gap;

    if payload_start + framed.payload_len > n_rx {
        // Fallback: clip/pad if slightly near tail
        let avail = n_rx.saturating_sub(payload_start);
        if avail < framed.payload_len / 2 {
            return None;
        }
        let mut l_out = rx_left[payload_start..n_rx].to_vec();
        let mut r_out = rx_right[payload_start..n_rx].to_vec();
        l_out.resize(framed.payload_len, 0.0);
        r_out.resize(framed.payload_len, 0.0);
        return Some((l_out, r_out));
    }

    Some((
        rx_left[payload_start..payload_start + framed.payload_len].to_vec(),
        rx_right[payload_start..payload_start + framed.payload_len].to_vec(),
    ))
}

/// Coherent single-tone stimulus with settling pre-roll and integer-cycle active window.
pub struct SpotTonePlan {
    pub tx: Vec<f32>,
    pub freq_hz: f64,
    pub active_start: usize,
    pub active_len: usize,
    pub sample_rate: u32,
}

pub fn build_spot_tone(freq_hz: f64, sample_rate: u32, drive_level: f64, min_duration_s: f64) -> SpotTonePlan {
    let sr = sample_rate as f64;
    let settle_len = (0.015 * sr).round() as usize;
    let cycles = (min_duration_s * freq_hz).ceil().max(4.0);
    let active_len = ((cycles / freq_hz) * sr).round().max(64.0) as usize;
    let post_len = (0.005 * sr).round() as usize;
    let total_len = settle_len + active_len + post_len;
    let fade = ((0.003 * sr).round() as usize).min(settle_len / 2).max(1);

    let mut tx = Vec::with_capacity(total_len);
    for i in 0..total_len {
        let t = i as f64 / sr;
        let mut env = 1.0;
        if i < fade {
            env = 0.5 * (1.0 - (PI * i as f64 / fade as f64).cos());
        } else if i >= total_len - fade {
            let rem = total_len - 1 - i;
            env = 0.5 * (1.0 - (PI * rem as f64 / fade as f64).cos());
        }
        tx.push((drive_level * env * (2.0 * PI * freq_hz * t).sin()) as f32);
    }

    SpotTonePlan {
        tx,
        freq_hz,
        active_start: settle_len,
        active_len,
        sample_rate,
    }
}

pub fn coherent_lockin(
    left: &[f32],
    right: &[f32],
    freq_hz: f64,
    sample_rate: u32,
) -> PhasorPair {
    let n = left.len().min(right.len());
    if n < 3 {
        return PhasorPair::new(Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0), -120.0);
    }
    let sr = sample_rate as f64;
    let omega = 2.0 * PI * freq_hz / sr;

    // Exact 3-parameter least-squares fit: x[i] = dc + a*cos(w*i) - b*sin(w*i)
    // Eliminates DC bias and conjugate-frequency leakage completely, even when N
    // is not an exact integer multiple of cycles.
    let mut g00 = n as f64;
    let mut g01 = 0.0_f64;
    let mut g02 = 0.0_f64;
    let mut g11 = 0.0_f64;
    let mut g12 = 0.0_f64;
    let mut g22 = 0.0_f64;

    let mut bl0 = 0.0_f64;
    let mut bl1 = 0.0_f64;
    let mut bl2 = 0.0_f64;
    let mut br0 = 0.0_f64;
    let mut br1 = 0.0_f64;
    let mut br2 = 0.0_f64;

    for i in 0..n {
        let phase = omega * i as f64;
        let c = phase.cos();
        let s = -phase.sin();
        let xl = left[i] as f64;
        let xr = right[i] as f64;

        g01 += c;
        g02 += s;
        g11 += c * c;
        g12 += c * s;
        g22 += s * s;

        bl0 += xl;
        bl1 += xl * c;
        bl2 += xl * s;

        br0 += xr;
        br1 += xr * c;
        br2 += xr * s;
    }
    let _ = &mut g00;

    let solve3 = |mut a: [[f64; 3]; 3], mut b: [f64; 3]| -> Option<[f64; 3]> {
        for i in 0..3 {
            let mut piv = i;
            for r in (i + 1)..3 {
                if a[r][i].abs() > a[piv][i].abs() {
                    piv = r;
                }
            }
            if a[piv][i].abs() < 1e-15 {
                return None;
            }
            a.swap(i, piv);
            b.swap(i, piv);
            let d = a[i][i];
            for c in i..3 {
                a[i][c] /= d;
            }
            b[i] /= d;
            for r in 0..3 {
                if r != i {
                    let f = a[r][i];
                    for c in i..3 {
                        a[r][c] -= f * a[i][c];
                    }
                    b[r] -= f * b[i];
                }
            }
        }
        Some(b)
    };

    let gram = [[g00, g01, g02], [g01, g11, g12], [g02, g12, g22]];
    let sol_l = solve3(gram, [bl0, bl1, bl2]).unwrap_or([0.0, 0.0, 0.0]);
    let sol_r = solve3(gram, [br0, br1, br2]).unwrap_or([0.0, 0.0, 0.0]);

    let vl = Complex64::new(sol_l[1], sol_l[2]);
    let vr = Complex64::new(sol_r[1], sol_r[2]);

    // Exact residual noise energy against fitted DC + sine model
    let mut sig_energy = 0.0_f64;
    let mut noise_energy = 0.0_f64;
    for i in 0..n {
        let phase = omega * i as f64;
        let c = phase.cos();
        let s = -phase.sin();
        let pred_l = sol_l[1] * c + sol_l[2] * s;
        let pred_r = sol_r[1] * c + sol_r[2] * s;
        let err_l = left[i] as f64 - (sol_l[0] + pred_l);
        let err_r = right[i] as f64 - (sol_r[0] + pred_r);
        sig_energy += pred_l * pred_l + pred_r * pred_r;
        noise_energy += err_l * err_l + err_r * err_r;
    }
    let snr_db = 10.0 * (sig_energy.max(1e-12) / noise_energy.max(1e-12)).log10();

    PhasorPair::new(vl, vr, snr_db.clamp(-20.0, 120.0))
}

pub fn analyze_spot_tone(left: &[f32], right: &[f32], plan: &SpotTonePlan) -> PhasorPair {
    let end = (plan.active_start + plan.active_len).min(left.len()).min(right.len());
    if end <= plan.active_start {
        return PhasorPair::new(Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0), -120.0);
    }
    coherent_lockin(
        &left[plan.active_start..end],
        &right[plan.active_start..end],
        plan.freq_hz,
        plan.sample_rate,
    )
}

#[derive(Debug, Clone)]
pub struct SteppedSineSegment {
    pub freq_hz: f64,
    pub active_start: usize,
    pub active_len: usize,
}

pub struct SteppedSinePlan {
    pub tx: Vec<f32>,
    pub segments: Vec<SteppedSineSegment>,
    pub sample_rate: u32,
}

pub fn build_stepped_sine(freqs: &[f64], sample_rate: u32, drive_level: f64) -> SteppedSinePlan {
    let sr = sample_rate as f64;
    let mut tx = Vec::new();
    let mut segments = Vec::with_capacity(freqs.len());
    let ramp = ((0.002 * sr).round() as usize).max(4);

    for &f in freqs {
        // Adaptive settling & integration duration
        let settle_s = (3.0 / f).max(0.012).min(0.120);
        let settle_len = (settle_s * sr).round() as usize;

        let min_int_s = if f < 15.0 { 0.25 } else { 0.025 };
        let max_int_s = if f < 15.0 { 0.65 } else { 0.25 };
        let target_cycles = (6.0_f64).max((min_int_s * f).ceil());
        let max_cycles = (max_int_s * f).floor().max(2.0);
        let cycles = target_cycles.min(max_cycles);
        let active_len = ((cycles / f) * sr).round().max(32.0) as usize;
        let tail_len = ramp;
        let seg_len = settle_len + active_len + tail_len;

        let seg_start = tx.len();
        let active_start = seg_start + settle_len;

        for i in 0..seg_len {
            let t = i as f64 / sr;
            let mut env = 1.0;
            if i < ramp {
                env = 0.5 * (1.0 - (PI * i as f64 / ramp as f64).cos());
            } else if i >= seg_len - ramp {
                let rem = seg_len - 1 - i;
                env = 0.5 * (1.0 - (PI * rem as f64 / ramp as f64).cos());
            }
            tx.push((drive_level * env * (2.0 * PI * f * t).sin()) as f32);
        }

        segments.push(SteppedSineSegment {
            freq_hz: f,
            active_start,
            active_len,
        });
    }

    SteppedSinePlan {
        tx,
        segments,
        sample_rate,
    }
}

pub fn analyze_stepped_sine(
    left: &[f32],
    right: &[f32],
    plan: &SteppedSinePlan,
) -> Vec<PhasorPair> {
    let n = left.len().min(right.len());
    plan.segments
        .iter()
        .map(|seg| {
            let start = seg.active_start.min(n);
            let end = (seg.active_start + seg.active_len).min(n);
            if end <= start {
                PhasorPair::new(Complex64::new(0.0, 0.0), Complex64::new(0.0, 0.0), -120.0)
            } else {
                coherent_lockin(&left[start..end], &right[start..end], seg.freq_hz, plan.sample_rate)
            }
        })
        .collect()
}

pub struct LogChirpPlan {
    pub tx: Vec<f32>,
    pub inv_filter: Vec<f64>,
    pub f_start: f64,
    pub f_stop: f64,
    pub sweep_len: usize,
    pub sample_rate: u32,
}

/// Farina Exponential Sine Sweep (ESS) plan with exact analytic inverse filter.
pub fn build_log_chirp(
    f_start: f64,
    f_stop: f64,
    duration_s: f64,
    sample_rate: u32,
    drive_level: f64,
) -> LogChirpPlan {
    let sr = sample_rate as f64;
    let f1 = f_start.max(2.0);
    let f2 = f_stop.min(sr * 0.46).max(f1 * 1.5);
    let sweep_len = (duration_s.max(0.5) * sr).round() as usize;
    let t_dur = sweep_len as f64 / sr;
    let ln_ratio = (f2 / f1).ln();
    let l = t_dur / ln_ratio;

    let fade_in = ((0.03 * sr).round() as usize).min(sweep_len / 10).max(8);
    let fade_out = ((0.015 * sr).round() as usize).min(sweep_len / 10).max(8);

    let mut raw = Vec::with_capacity(sweep_len);
    for i in 0..sweep_len {
        let t = i as f64 / sr;
        let phase = 2.0 * PI * f1 * l * ((t / l).exp() - 1.0);
        let mut env = 1.0;
        if i < fade_in {
            env = 0.5 * (1.0 - (PI * i as f64 / fade_in as f64).cos());
        } else if i >= sweep_len - fade_out {
            let rem = sweep_len - 1 - i;
            env = 0.5 * (1.0 - (PI * rem as f64 / fade_out as f64).cos());
        }
        raw.push(env * phase.sin());
    }

    let tx: Vec<f32> = raw.iter().map(|&v| (v * drive_level) as f32).collect();

    // Inverse filter: time-reversed sweep weighted by exp(-t/L) for flat white spectrum
    let mut inv_filter = Vec::with_capacity(sweep_len);
    for i in 0..sweep_len {
        let rev = raw[sweep_len - 1 - i];
        let t = i as f64 / sr;
        let weight = (-t / l).exp();
        inv_filter.push(rev * weight);
    }

    LogChirpPlan {
        tx,
        inv_filter,
        f_start: f1,
        f_stop: f2,
        sweep_len,
        sample_rate,
    }
}

/// Deconvolve ESS capture, window the linear impulse response (rejecting harmonic peaks),
/// and evaluate complex phasors at target log frequencies.
pub fn analyze_log_chirp(
    left: &[f32],
    right: &[f32],
    plan: &LogChirpPlan,
    target_freqs: &[f64],
) -> Vec<PhasorPair> {
    let n_rx = left.len().min(right.len());
    let fft_len = (n_rx + plan.sweep_len).next_power_of_two();
    let mut planner = FftPlanner::<f64>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let ifft = planner.plan_fft_inverse(fft_len);

    let mut inv_spec = vec![Complex64::new(0.0, 0.0); fft_len];
    for (i, &v) in plan.inv_filter.iter().enumerate() {
        inv_spec[i] = Complex64::new(v, 0.0);
    }
    fft.process(&mut inv_spec);

    let deconvolve = |sig: &[f32]| -> Vec<f64> {
        let mut buf = vec![Complex64::new(0.0, 0.0); fft_len];
        for (i, &s) in sig[..n_rx].iter().enumerate() {
            buf[i] = Complex64::new(s as f64, 0.0);
        }
        fft.process(&mut buf);
        for (b, inv) in buf.iter_mut().zip(inv_spec.iter()) {
            *b *= *inv;
        }
        ifft.process(&mut buf);
        let norm = 1.0 / fft_len as f64;
        buf.iter().map(|c| c.re * norm).collect()
    };

    let ir_l = deconvolve(left);
    let ir_r = deconvolve(right);

    // Linear IR sits near index `plan.sweep_len - 1`. Search within +/- 30 ms of expected lag.
    let sr = plan.sample_rate as f64;
    let expected = plan.sweep_len.saturating_sub(1);
    let search_rad = (0.04 * sr) as usize;
    let s_start = expected.saturating_sub(search_rad);
    let s_end = (expected + search_rad).min(fft_len);

    let mut peak_idx = expected;
    let mut peak_val = 0.0_f64;
    for idx in s_start..s_end {
        let e = ir_l[idx].abs().max(ir_r[idx].abs());
        if e > peak_val {
            peak_val = e;
            peak_idx = idx;
        }
    }

    // Window linear IR tightly before harmonics (2nd harmonic is at -L*ln(2) earlier)
    let ln_ratio = (plan.f_stop / plan.f_start).ln();
    let t_dur = plan.sweep_len as f64 / sr;
    let l_const = t_dur / ln_ratio;
    let harmonic2_gap = (l_const * 2.0_f64.ln() * sr) as usize;

    let pre_win = ((0.005 * sr) as usize).min(harmonic2_gap / 3).max(8);
    let post_win = ((0.180 * sr) as usize).min(fft_len.saturating_sub(peak_idx + 1)).max(32);
    let win_start = peak_idx.saturating_sub(pre_win);
    let win_end = (peak_idx + post_win).min(fft_len);
    let win_len = win_end - win_start;

    // Fine spectral grid (at least 0.5 Hz bin resolution)
    let spec_len = win_len.max((plan.sample_rate as usize) * 2).next_power_of_two();
    let spec_fft = planner.plan_fft_forward(spec_len);

    let mut spec_l = vec![Complex64::new(0.0, 0.0); spec_len];
    let mut spec_r = vec![Complex64::new(0.0, 0.0); spec_len];
    let fade_tail = ((0.015 * sr) as usize).min(win_len / 4).max(4);
    for (k, idx) in (win_start..win_end).enumerate() {
        let mut w = 1.0;
        if k < pre_win / 2 {
            w = 0.5 * (1.0 - (PI * k as f64 / (pre_win / 2).max(1) as f64).cos());
        } else if k >= win_len - fade_tail {
            let rem = win_len - 1 - k;
            w = 0.5 * (1.0 - (PI * rem as f64 / fade_tail as f64).cos());
        }
        // Circularly shift peak_idx to t = 0 so phase does not spin across adjacent bins
        let dst = (idx as isize - peak_idx as isize).rem_euclid(spec_len as isize) as usize;
        spec_l[dst] = Complex64::new(ir_l[idx] * w, 0.0);
        spec_r[dst] = Complex64::new(ir_r[idx] * w, 0.0);
    }

    spec_fft.process(&mut spec_l);
    spec_fft.process(&mut spec_r);

    // Estimate noise floor from quiet region between 2nd harmonic and linear IR if available
    let noise_energy = if win_start > pre_win + 64 {
        let ns = (win_start - 64).max(expected.saturating_sub(harmonic2_gap / 2));
        let ne = win_start.saturating_sub(16);
        if ne > ns {
            let sum: f64 = (ns..ne).map(|i| ir_l[i] * ir_l[i] + ir_r[i] * ir_r[i]).sum();
            (sum / (ne - ns) as f64).max(1e-18)
        } else {
            1e-12
        }
    } else {
        1e-12
    };
    let sig_rms = (peak_val * peak_val / win_len as f64).max(1e-12);
    let approx_snr = (10.0 * (sig_rms / noise_energy).log10()).clamp(10.0, 95.0);

    let bin_hz = sr / spec_len as f64;
    let max_bin = spec_len / 2 - 1;

    // Evaluate directly at exact fractional bin (zero sinc rolloff with peak at t=0)
    target_freqs
        .iter()
        .map(|&f| {
            let center_bin = f / bin_hz;
            let b0 = (center_bin.floor() as usize).clamp(1, max_bin - 1);
            let frac = (center_bin - b0 as f64).clamp(0.0, 1.0);
            let vl = spec_l[b0] * (1.0 - frac) + spec_l[b0 + 1] * frac;
            let vr = spec_r[b0] * (1.0 - frac) + spec_r[b0 + 1] * frac;
            PhasorPair::new(vl, vr, approx_snr)
        })
        .collect()
}
