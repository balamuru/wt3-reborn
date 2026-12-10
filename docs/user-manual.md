# WT3 Reborn — User Manual

**WT3 Reborn** is a single-binary, cross-platform replacement driver and analyzer for the legacy USB **Dayton Audio WT3 Woofer Tester** (`08bb:2900`, Burr-Brown / Texas Instruments `PCM2900` USB Audio CODEC). It works natively on Linux, Windows, and macOS with zero runtime dependencies, providing a local or LAN-accessible Web UI for impedance sweeps, Thiele-Small (T/S) parameter measurement, live LCR metering, and a test tone generator.

---

## Table of Contents

1. [Hardware Setup & Connections](#1-hardware-setup--connections)
2. [Installation, CLI Options & Headless Mode](#2-installation-cli-options--headless-mode)
3. [Calibration & Level Verification](#3-calibration--level-verification)
4. [Impedance Sweeps & Enclosure Diagnostics](#4-impedance-sweeps--enclosure-diagnostics)
5. [Thiele-Small (T/S) Parameter Measurement](#5-thiele-small-ts-parameter-measurement)
6. [Live LCR Meter & Tone Generator](#6-live-lcr-meter--tone-generator)
7. [Data Persistence, Exports & Troubleshooting](#7-data-persistence-exports--troubleshooting)

---

## 1. Hardware Setup & Connections

### Supported Hardware
- **USB Device:** Dayton Audio WT3 (`08bb:2900`, Burr-Brown / TI `PCM2900` USB Audio CODEC, USB Audio Class 1, `S16_LE` 16-bit PCM).
- **Sample Rates:** `48000`, `44100`, and `32000` Hz (default `48000 Hz`).
- **Included Hardware Reference:** Precision **1,000 Ω (1 kΩ)** calibration resistor (exact resistance can be measured with a DMM and entered in the Calibration UI).

### Physical Hookup
1. Plug the Dayton WT3 into a USB port on your computer (avoid unpowered USB hubs if you notice sample dropouts).
2. Connect the alligator-clip test leads to the WT3 output jacks:
   - **Open circuit:** Clips separated and not touching anything or any conductive surface.
   - **Short circuit:** Red and black clips clamped firmly together (or clipped onto a clean copper wire/shorting bar).
   - **Reference Load:** Clips across the included 1 kΩ precision resistor.
   - **Speaker / DUT (Device Under Test):** Clips attached directly to the speaker terminals (or bare passive component leads).

> **Audio Level Note:** The WT3 DAC Left channel drives the measurement bridge (WT3 Reborn drives both DAC channels identically). On Linux, ALSA typically exposes a default `PCM Playback Volume` of `105/128` (`-23.00 dB`, PipeWire `vol: 0.40`) with fixed capture gain. Do **not** mute or route desktop notification sounds to the WT3 CODEC device in your OS sound settings.

---

## 2. Installation, CLI Options & Headless Mode

Because the entire Rust backend and web frontend are compiled into a single `~9.7 MB` executable, there is no Python, Node.js, or external driver package to install.

### Quick Start (Local Desktop)
Run the binary from a terminal or file manager:
```bash
./wt3-reborn
```
By default, WT3 Reborn binds to `http://127.0.0.1:8765` and opens your default browser automatically.

### CLI Commands & Flags
| Command / Flag | Default | Description |
| :--- | :--- | :--- |
| `--host <ADDR>` | `127.0.0.1` | Listen address (`0.0.0.0` to allow LAN access). |
| `--port <PORT>` | `8765` | HTTP/WebSocket server port. |
| `--no-browser` | `false` | Do not auto-launch a browser window on startup. |
| `probe --list` | — | List detected audio input/output devices and highlight the WT3. |
| `probe --check-levels` | — | Run a quick open-circuit loopback check and print channel headroom/SNR diagnostics. |
| `probe --r-cal <OHMS>` | `1000.0` | Reference resistor value used during CLI `probe` runs. |
| `probe --drive <0.05..0.95>` | `0.5` | Output drive level for CLI `probe` runs. |

### Headless / Remote LAN Operation
You can attach the WT3 physically to a bench computer (e.g., a small Linux box or Raspberry Pi next to your speaker rig) and control everything from your main desktop or laptop browser:
```bash
./wt3-reborn --host 0.0.0.0 --port 8765 --no-browser
```
Then open `http://<bench-machine-ip>:8765` from another computer on your local network.

---

## 3. Calibration & Level Verification

Accurate impedance and Thiele-Small measurements require **3-step Short-Open-Load (SOL)** calibration across `5 Hz – 20 kHz` (12 points per octave) to compensate for lead resistance, shunt impedance, and CODEC channel gain/phase skew.

### Step-by-Step Calibration (`Calibration & Setup` Tab)
1. **Select Device (if needed):** Confirm the Dayton WT3 (`PCM2900` / `08bb:2900`) is selected in the Audio Device bar.
2. **Warm-Up (Recommended):** For best thermal drift stability, let the WT3 stay plugged in for ~90 seconds before calibrating, or run a brief tone/sweep first.
3. **Enter Known Load Value:** Type your reference resistor's exact DMM resistance in the **Reference Load (Ω)** box (defaults to `1000.0`).
4. **Run the Three Captures in Order:**
   - **Step 1 — Open Circuit:** Leave the clips completely disconnected, then click **Capture Open**. Watch the live ~8 Hz progress bar and Left/Right headroom meters (`CH1 Reference` / `CH2 Sense`) until complete.
   - **Step 2 — Short Circuit:** Clip the red and black leads tightly together, then click **Capture Short**.
   - **Step 3 — Known Load:** Clip across your 1 kΩ reference resistor, then click **Capture Load**.
5. **Compute & Save Calibration:** Once all three captures are collected, calibration solves automatically (or via **Save Calibration**) and persists to disk.
6. **Verify Accuracy:** Keep the 1 kΩ resistor connected and click **Verify at 1 kHz** to confirm the measured magnitude matches your resistor value with near-zero phase angle.

### Understanding Headroom Meters
- **Clipped (`>= 0.98`, `-0.17 dBFS`):** Red indicator — reduce drive level immediately to avoid harmonic distortion.
- **Target Headroom (`-12 dBFS` to `-3 dBFS`):** Ideal signal-to-noise ratio without clipping.
- **Low Signal (`< -45 dBFS`):** Amber/warning — verify your OS audio mixer has not attenuated the WT3 playback/capture channel or check lead continuity.

### Do I Need to Recalibrate After Restarting?
**No.** Calibration profiles are automatically saved to disk (see [Section 7](#7-data-persistence-exports--troubleshooting)) and reloaded every time WT3 Reborn starts. You only need to recalibrate if you change test leads, significantly change OS mixer volume, or swap USB audio interfaces.

---

## 4. Impedance Sweeps & Enclosure Diagnostics

Open the **Impedance Sweep** tab to measure speakers, crossovers, inductors, capacitors, or completed enclosures.

### Sweep Modes & Settings
- **Mode:**
  - **Precision Stepped Sine (Default):** Multi-chunk DFT at each frequency (`4` chunks per step) for maximum noise rejection and lowest phase error.
  - **Fast Log Sweep:** Farina Exponential Sine Sweep (`~3.5 s`) for rapid sweeps and quick box tuning checks.
- **Frequency Range:** `f_start` (default `5 Hz`) to `f_stop` (default `20000 Hz`).
- **Resolution:** `12`, `24`, or `48` points per octave.

### Interactive Bode Plot Controls
- **Log / Linear `|Z|` Toggle:** Switch vertical impedance axis between logarithmic (best for seeing high-Q resonances and tweeter crossovers together) and linear scale.
- **Phase Toggle:** Show or hide electrical phase (`-90°` to `+90°`).
- **Crosshair Readout:** Hover anywhere over the plot to read exact **Frequency (`Hz`)**, **Magnitude `|Z|` (`Ω`)**, **Phase (`°`)**, **Resistance `R` (`Ω`)**, and **Reactance `X` (`Ω`)**.
- **Multi-Trace Overlays:** Run or load multiple sweeps to compare left vs. right drivers, sealed vs. ported revisions, or before/after damping changes on the same graph.

### Automatic Enclosure Diagnostics
WT3 Reborn automatically analyzes each sweep's impedance peaks and displays an enclosure badge:
- **`SinglePeak` (Free-Air or Sealed Box):** Displays single resonant frequency (`Fs` or `Fc`).
- **`VentedDualPeak` (Bass-Reflex / Ported Box):** Detects the lower peak (`fL`), port tuning minimum saddle (`fb`), and upper peak (`fH`).

### Exporting Sweep Traces
From the Impedance Sweep toolbar, you can export any sweep as:
- **`.zma`** (standard Dayton/Speaker-modeling impedance + phase text format)
- **`.csv`** (tabular Frequency, `|Z|`, Phase, `R`, `X`)
- **`.png`** (rendered chart snapshot)

---

## 5. Thiele-Small (T/S) Parameter Measurement

The **Thiele-Small (T/S)** tab uses a guided, sequential **3-Step Workflow** so you always know which measurement comes next and whether your test mass or box volume is properly sized.

### Mechanical Setup Best Practices
- **Driver Orientation:** Mount the woofer or midrange **vertically** in free air (e.g., clamped to a baffle cutout or rigid stand) with the magnet and cone well away (`>= 30 cm`) from walls, tabletops, or obstructions blocking the pole vent. Laying a driver cone-up or magnet-down on a bench alters air loading and `Fs`.
- **Steady Environment:** Avoid loud room noise or drafts during low-frequency sweeps (`5 – 100 Hz`), as cone motion makes the driver act like a microphone.

### Driver Database Lookup & Custom Drivers
1. At the top of the T/S tab, type at least **2 characters** into the **Driver Lookup** field (`#inp-ts-driver`, e.g., `rs180`, `kappa 12`, `peerless`).
2. Select a matching driver from the bundled **2,432-driver offline database** (sourced from `JonathanDCohen/driver-base`, CC BY 4.0) to automatically populate nominal **Effective Piston Dia (`Dd`, mm)** and datasheet reference specs for later comparison.
3. **Custom / Unlisted Drivers:** If your driver is not in the database, simply type any custom name into the input box (or click **Clear Match**) and enter the effective piston diameter manually (center-of-surround to center-of-surround diameter).
4. **Optional Online Refresh:** Click **Sync DB** to fetch the latest community driver database JSON from GitHub and cache it locally.

---

### Step 1: Free-Air Sweep & Baseline Parameters
1. Keep the driver bare in free air with no added mass and no enclosure.
2. *(Optional)* Measure DC voice-coil resistance (`Re`) with an accurate 4-wire or low-ohm DMM and enter it in the **DMM Re (Ω)** override box; otherwise WT3 Reborn extrapolates `Re` automatically from your sweep.
3. Click **Run Free-Air Sweep** (or select an existing saved free-air sweep from the dropdown). It sweeps `5 Hz – 20 kHz` at `24 pts/oct` using your selected sweep mode.
4. Once complete, Step 1 turns green and displays your baseline free-air parameters:
   - `Re` (DC resistance), `Fs` (free-air resonance), `Zmax` (peak impedance at `Fs`)
   - `Qms`, `Qes`, `Qts` (mechanical, electrical, and total Q)
   - `Le (1 kHz)`, `Le (10 kHz)`, `Leach β` (lossy inductance fit exponent)
   - `f1 / f2` (half-power bandwidth frequencies) plus fit quality (`R²` and `RMSE`).

Unlocking Step 1 automatically unlocks **Step 2**.

---

### Step 2: Method, Driver Geometry & Mass/Box Guidelines
1. Choose your **Compliance (`Vas`) Method** (mutually exclusive — irrelevant fields are automatically disabled):
   - **Added Mass (Clay / Coins):** Attach non-magnetic mass (e.g., modeling clay, Blu-Tack, non-magnetic washers/coins) evenly around the dust cap/cone near the voice coil neck.
   - **Known Sealed Test Box:** Mount the driver securely into an airtight rigid test box of known net internal volume (`Liters`).
2. Verify **Effective Piston Dia (mm)** — the live readout displays the resulting **Computed `Sd` (`cm²`)** (`Sd = π × (Dd / 20)²`).
3. Set **Air Temperature (°C)** (default `22 °C`) for accurate speed-of-sound / air-density `Vas` calculation.

#### Built-In Mass & Volume Guidelines (Hover Tooltips)
After Step 1 finishes, Step 2 computes an online target guide (`#ts-mass-guide`) using the matched datasheet `Mms` (when available) or the empirical piston-diameter estimate `15 × (Dd / 132)^2.5`. As you type **Added Mass (g)** or **Net Box Volume (L)**, a color-coded status pill updates live — **hover over the pill** to see the exact explanation:

- **Pre-Sweep Added Mass Guidance** (relative to estimated/datasheet `Mms`):
  - **Red (`Too low`):** `< 0.30 × Mms` or `< 1 g` — frequency shift will be too small, making `Mms`/`Vas` noisy.
  - **Amber (`Slightly low`):** `0.30 – 0.55 × Mms` — marginal shift; works best only in very quiet rooms.
  - **Green (`Good`):** `0.55 – 1.85 × Mms` — ideal range targeting a `20–35%` `Fs` drop.
  - **Amber (`Slightly high`):** `1.85 – 3.2 × Mms` — heavy mass; risk of spider sag or cone rocking.
  - **Red (`Too high`):** `> 3.2 × Mms` — excessive weight risks deforming suspension or pushing `Fs` below reliable sweep floor.
- **Post-Step-3 Added Mass Validation** (actual measured `Fs` drop):
  - **Red (`Too low`):** `< 12%` drop
  - **Amber (`Light`):** `12 – 18%` drop
  - **Green (`Ideal`):** `18 – 42%` drop
  - **Amber (`Heavy`):** `42 – 48%` drop
  - **Red (`Too heavy`):** `> 48%` drop or `Fs2 < 10 Hz`
- **Post-Step-3 Sealed Box Validation** (actual measured `Fc` rise):
  - **Red (`Box too large`):** `< 12%` rise
  - **Amber (`Low shift`):** `12 – 20%` rise
  - **Green (`Ideal`):** `20 – 120%` rise
  - **Amber (`Very small`):** `> 120%` rise

Once valid geometry and mass/volume are entered, **Step 3** unlocks.

---

### Step 3: Loaded Sweep, Full T/S Results & Exports
1. Ensure your added mass is attached (or driver is sealed into the known test box) and click **Run Loaded Sweep** (or pick an existing loaded sweep from the dropdown).
2. *(Optional)* If you edit Added Mass, Piston Dia, Box Volume, or Temperature later, click **Recalculate** to recompute without re-sweeping.
3. Inspect your results:
   - **Computed Mechanical & Motor Parameters:** `Sd`, `Vas`, `Mms`, `Cms`, `Rms`, `Bl`, `η0` (reference efficiency), `SPL (1W/1m)`, `SPL (2.83V/1m)`, `EBP (Fs/Qes)` plus an automatic enclosure recommendation (`< 50 Hz` -> Sealed, `50–90 Hz` -> Either, `> 90 Hz` -> Vented), and the measured `Fs` shift badge.
   - **Dual-Curve Overlay:** Displays both the Free-Air and Loaded impedance curves together with model fits.
   - **Measured vs. Datasheet Comparison:** When a database driver is selected, a `%` delta column highlights differences between your sample's measured values and factory published specs (normal break-in / production tolerance checking).
4. **Reset Session:** Click **Reset Session** (`#btn-ts-reset`) to clear Steps 1–3 and start testing a new driver.
5. **Export Results:** Use **Export TXT**, **Export CSV**, **Export JSON**, or **Copy Summary** to copy or save full T/S reports for enclosure simulators (WinISD, VituixCAD, Hornresp, etc.).

---

## 6. Live LCR Meter & Tone Generator

### Live LCR Meter Tab
Continuously measures discrete passive components (inductors, capacitors, resistors) at selectable test frequencies:
- **Test Frequencies:** `100 Hz`, `1,000 Hz`, or `10,000 Hz`.
- **Automatic Component Classification:** Classifies connected parts as `Open`, `Short`, `Resistor`, `Inductor` (with series `DCR`/`ESR` and quality factor `Q`), or `Capacitor` (with `ESR` and dissipation factor `D`).

### Tone Generator Tab
Outputs a continuous calibrated sine wave from `10 Hz – 20 kHz` through the WT3 output:
- **Quick Frequency Presets:** `20 Hz`, `40 Hz`, `60 Hz`, `100 Hz`, `1000 Hz`.
- **Drive Level Slider:** Adjustable from `5%` to `90%`.
- Useful for listening for cabinet air leaks, buzzes/rubs, port chuffing, or driver break-in.

---

## 7. Data Persistence, Exports & Troubleshooting

### What Is Saved Automatically?
- **Backend Disk Storage** (`calibration.json`, `sweeps.json`, and optional `drivers.json` after clicking **Sync DB**):
  - **Linux:** `~/.config/wt3-reborn/`
  - **Windows:** `%APPDATA%\wt3reborn\wt3-reborn\config\`
  - **macOS:** `~/Library/Application Support/org.wt3reborn.wt3-reborn/`
- **Browser Session Storage (`localStorage`):**
  - Active tab selection (`wt3_reborn_active_tab_v1`) and your current in-progress T/S Step 1–3 session (`wt3_reborn_ts_session_v1`) are persisted automatically in your browser so refreshing the page does **not** lose your sweep selections, driver match, or inputs.

### Common Troubleshooting
| Symptom | Likely Cause & Fix |
| :--- | :--- |
| WT3 not listed or open-loop fails on Linux | Confirm `08bb:2900` appears in `lsusb` and run `./wt3-reborn probe --list`. Ensure your user is in the `audio` group and PipeWire/PulseAudio has not locked or muted the `PCM2900` device exclusively. |
| Red `CLIP` warning during calibration/sweep | Drive level is too high (`>= 0.98` peak). Lower the sweep/tone drive level slider so peaks stay within `-12` to `-3 dBFS`. |
| Low SNR / `< -45 dBFS` warning | Check OS mixer volume for `PCM2900` playback/capture, ensure clips make clean metal-to-metal contact, or verify USB cable connection. |
| Recalculate or Step 3 stays disabled | Verify Step 1 has a valid Free-Air sweep and Step 2 has valid non-zero Piston Diameter plus Added Mass (`> 0 g`) or Net Box Volume (`> 0 L`). Hover over the status pill (`#mass-val-pill` / `#box-val-pill`) for specific range guidance. |
| Noisy `Vas` or erratic `Mms` | Measured `Fs` shift was too small (`< 12%`) or driver moved/rattled during the sweep. Add more clay (aim for `20–35%` `Fs` drop) and mount the driver rigidly vertically. |
