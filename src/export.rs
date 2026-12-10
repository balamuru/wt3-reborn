use crate::models::ImpedanceSweep;
use std::fmt::Write;

/// Standard 3-column .zma impedance export compatible with VituixCAD, WinISD, Hornresp, XSim, REW.
pub fn sweep_to_zma(sweep: &ImpedanceSweep) -> String {
    let mut out = String::with_capacity(sweep.freqs.len() * 42);
    let _ = writeln!(out, "* wt3-reborn impedance export");
    let _ = writeln!(out, "* Trace: {}", sweep.name);
    let _ = writeln!(out, "* Date: {}", sweep.created_at);
    let _ = writeln!(out, "* Freq(Hz)\tMag(Ohms)\tPhase(Deg)");
    for i in 0..sweep.freqs.len() {
        let _ = writeln!(
            out,
            "{:.4}\t{:.6}\t{:.4}",
            sweep.freqs[i], sweep.z_mag[i], sweep.phase_deg[i]
        );
    }
    out
}

pub fn sweep_to_csv(sweep: &ImpedanceSweep) -> String {
    let mut out = String::with_capacity(sweep.freqs.len() * 64);
    let _ = writeln!(out, "freq_hz,z_mag_ohm,phase_deg,z_real_ohm,z_imag_ohm,snr_db");
    for i in 0..sweep.freqs.len() {
        let _ = writeln!(
            out,
            "{:.6},{:.6},{:.4},{:.6},{:.6},{:.2}",
            sweep.freqs[i],
            sweep.z_mag[i],
            sweep.phase_deg[i],
            sweep.z_real[i],
            sweep.z_imag[i],
            sweep.snr_db.get(i).copied().unwrap_or(0.0)
        );
    }
    out
}
