use crate::models::{ChannelLevels, ComponentType, LcrReading};
use num_complex::Complex64;
use std::f64::consts::PI;

pub fn interpret_lcr(
    z: Complex64,
    freq_hz: f64,
    snr_db: f64,
    levels: ChannelLevels,
) -> LcrReading {
    let z_mag = z.norm();
    let phase_deg = z.arg().to_degrees();
    let r_series = z.re;
    let x_series = z.im;
    let omega = 2.0 * PI * freq_hz.max(1.0);

    let component_type = if z_mag > 200_000.0 {
        ComponentType::Open
    } else if z_mag < 0.05 {
        ComponentType::Short
    } else if phase_deg.abs() < 5.0 {
        ComponentType::Resistor
    } else if phase_deg >= 5.0 {
        ComponentType::Inductor
    } else {
        ComponentType::Capacitor
    };

    let l_henries = if x_series > 0.0 && matches!(component_type, ComponentType::Inductor) {
        Some(x_series / omega)
    } else {
        None
    };

    let c_farads = if x_series < 0.0 && matches!(component_type, ComponentType::Capacitor) {
        Some(-1.0 / (omega * x_series))
    } else {
        None
    };

    let r_abs = r_series.abs().max(1e-6);
    let q_factor = if matches!(component_type, ComponentType::Inductor | ComponentType::Capacitor) {
        Some(x_series.abs() / r_abs)
    } else {
        None
    };

    let d_factor = q_factor.map(|q| if q > 1e-6 { 1.0 / q } else { 999.0 });

    LcrReading {
        freq_hz,
        z_mag_ohm: z_mag,
        phase_deg,
        r_series_ohm: r_series,
        x_series_ohm: x_series,
        l_henries,
        c_farads,
        q_factor,
        d_factor,
        component_type,
        snr_db,
        levels,
    }
}
