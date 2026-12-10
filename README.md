# WT3 Reborn

Cross-platform, dependency-free speaker impedance, Thiele-Small (T/S) parameter, and LCR measurement suite for the legacy **Dayton Audio WT3** (TI PCM2900 USB Audio Class 1.0 codec).

* **Zero custom kernel drivers:** Uses standard OS USB Audio Class 1.0 drivers via `cpal` (ALSA/PipeWire on Linux, WASAPI on Windows, CoreAudio on macOS).
* **Single portable binary (~9.7 MB):** DSP engine, nonlinear T/S solver, HTTP/WebSocket server, bundled 2,432-driver index, and offline `uPlot` Web UI are compiled into one executable with zero runtime dependencies.
* **Headless / LAN ready:** Plug the WT3 into a bench PC or Raspberry Pi and control measurements from any browser on your local network.

---

## Feature Parity with Dayton WT3

| Capability | Details in `wt3-reborn` |
| :--- | :--- |
| **Calibration** | Guided 3-step **Short–Open–Load (SOL)** projective cross-ratio calibration (Open → Short → Reference Resistor, default `1000.0 Ω` editable to exact DMM reading), live ~8 Hz capture progress + L/R dBFS headroom/clip indicators, and 1 kHz verification. |
| **Impedance & Phase Sweeps** | **Precision Stepped Sine** (5 Hz – 20 kHz, 12/24/48 pts/oct) and **Fast Log Sweep / Farina ESS** (~3.5 s). Interactive dual-axis Bode plot (`|Z|` Ω + `Phase` °), Log/Linear $|Z|$ toggle, Phase toggle, zoom, and live `Freq / |Z| / Phase / R / X` crosshair readout. |
| **Trace Overlays** | Superimpose multiple saved traces with color-coded visibility toggles, rename, delete, and snapshot export. |
| **Driver Database & Comparison** | Offline autocomplete search over **2,432** bundled speaker drivers (`driver-base`, CC BY 4.0) with optional GitHub sync, arbitrary custom/unlisted driver support, and live **Measured vs. Datasheet `%` delta** table. |
| **Thiele-Small (T/S) Workflow** | Guided sequential 3-step T/S workflow cards (Free-Air → Method & Geometry → Loaded Sweep) with progressive unlock, nonlinear Levenberg-Marquardt Leach+RLC fitting, **Added-Mass** & **Known Sealed Test-Box** solvers ($V_{as}, M_{ms}, C_{ms}, R_{ms}, B\cdot l, \eta_0$, SPL 1W/2.83V, EBP), live Red/Amber/Green mass & shift validation tooltips, dual-curve overlay, and browser `localStorage` session restore. |
| **Enclosure Diagnostics** | Automatic vented-box twin-peak & port-tuning saddle detection ($f_L, f_b, f_H$) and sealed-box peak ($f_c$) readout. |
| **Live LCR Component Meter** | Real-time `100 Hz / 1 kHz / 10 kHz` auto-classifying meter for Resistors, Inductors (+DCR & $Q$), and Capacitors (+ESR & $D$). |
| **Sine Tone Generator** | Continuous sine generator (`10 Hz – 20 kHz`) with quick presets for rub & buzz, rattles, and enclosure air-leak checks. |
| **Exports & Persistence** | `.zma` (VituixCAD, WinISD, Hornresp, XSim, REW compatible), `.csv`, `.png` plots, `.txt`/`.csv`/`.json`/clipboard T/S reports, plus automatic calibration, sweep, and T/S session persistence across restarts and page refreshes. |

---

## Quick Start

### 1. Build from Source
Requires Rust (`cargo` / `rustc`) and on Linux `libasound2-dev` + `pkg-config`.

```bash
cargo build --release
```

Prebuilt release binaries for Linux, Windows (`.exe`), and macOS (`aarch64` & `x86_64`) are also configured via [`.github/workflows/release.yml`](.github/workflows/release.yml).

### 2. Run the Web UI

```bash
# Local desktop mode (binds 127.0.0.1:8765 and opens your browser)
./target/release/wt3-reborn

# Headless / LAN mode (control from another PC, laptop, or tablet)
./target/release/wt3-reborn --host 0.0.0.0 --port 8765 --no-browser
```

### 3. CLI Hardware Probe & Diagnostics

```bash
# List stereo audio interfaces (highlights WT3 / PCM2900)
./target/release/wt3-reborn probe --list

# Non-interactive 1 kHz headroom & clipping check
./target/release/wt3-reborn probe --check-levels

# Interactive terminal Open -> Short -> Load calibration & verification
./target/release/wt3-reborn probe --r-cal 1000.0
```

---

## Typical Measurement Workflow

1. **Warm up & check headroom:** Plug in the WT3 (~90 s for analog bias stabilization) and check the live L/R dBFS meters in **Calibration & Setup** (aim for `-12` to `-3 dBFS` with zero `CLIP`).
2. **Calibrate once:** Capture **Open** (clips separated) → **Short** (clips clamped together) → **Load** (clipped across your `1,000 Ω` reference resistor), then click **Compute & Save Calibration** and **Verify at 1 kHz**.
3. **Run Impedance Sweep:** Connect your speaker driver in free air and run **Precision Stepped Sine** (or **Fast Log Sweep**).
4. **Full T/S Parameters:** Optionally attach a known mass (e.g., modeling clay) or mount in a known sealed test box, run a second sweep, and compute $V_{as}, M_{ms}, C_{ms}, B\cdot l$, and sensitivity in the **Thiele-Small (T/S)** tab.

---

## Documentation

* **[User Manual](docs/user-manual.md)** — Complete end-user guide: hardware connections, CLI & headless LAN mode, calibration & headroom, sweeps, guided 3-step T/S workflow (driver autocomplete, mass/box guidelines, exports), LCR meter, tone generator, and troubleshooting.
* **[Architecture](docs/architecture.md)** — Component data-flow diagram, crate module map, audio worker thread & ALSA `DeviceHandles` ownership, REST/WebSocket API (including `/api/drivers/*` and `calibration_progress`), and simulator test harness.
* **[Design Choices](docs/design-choices.md)** — Rationale for single-binary Rust, generalized 3-standard SOL projective cross-ratio calibration, 3-parameter least-squares lock-in DSP, Farina ESS windowing, Levenberg-Marquardt T/S fitting, bundled driver DB, ~8 Hz capture progress, sequential T/S workflow & validation, and observed WT3 hardware quirks.

---

## Testing

All DSP, SOL calibration, T/S fitting, LCR classification, `.zma`/`.csv` exports, and HTTP routes are verified against a multi-topology virtual WT3 hardware simulator:

```bash
cargo test
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Bundled speaker driver specification index ([`data/drivers_slim.json`](data/drivers_slim.json)) uses data from [driver-base](https://github.com/JonathanDCohen/driver-base), licensed under CC BY 4.0 (see [NOTICE](NOTICE)).
