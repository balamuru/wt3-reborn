# System Architecture

`wt3-reborn` is structured as a single self-contained Rust crate (`wt3_reborn` library + `wt3-reborn` binary) with all frontend assets embedded at compile time via `include_str!`.

## High-Level Data Flow

```mermaid
flowchart TB
    subgraph HW["Hardware Layer (UAC1 — No Kernel Driver Needed)"]
        WT3["Dayton Audio WT3\nTI PCM2900 (08bb:2900)\n16-bit Stereo @ 48/44.1/32 kHz"]
        PA["cpal Native Audio Host\nALSA/PipeWire | WASAPI | CoreAudio"]
        WT3 <--> PA
    end

    subgraph AUDIO["Audio Worker Thread (src/audio.rs)"]
        ENG["CpalAudioEngine\n(mpsc Command Queue + Shared DeviceHandles)"]
        LIVE["Live Stream & Capture Progress\n(~8 Hz LiveFrame + ProgressCallback)"]
        PA <--> ENG
        PA --> LIVE
    end

    subgraph CORE["DSP, Drivers & Analysis Core"]
        DSP["src/dsp.rs\nPilot Sync FFT, 3-Param LS Lock-In,\nStepped Sine, Farina ESS"]
        CAL["src/calibration.rs\nSOL Projective Cross-Ratio\n& Parallel-Transport Gauge"]
        TS["src/ts_params.rs\nLevenberg-Marquardt Leach+RLC Fit,\nAdded-Mass / Sealed-Box & Vented Analysis"]
        LCR["src/lcr.rs & src/export.rs\nR/L/C Classifier, .zma & .csv"]
        DRV["src/drivers.rs + data/drivers_slim.json\n2,432-Driver Index & Online Sync"]
        STORE["src/storage.rs\nPlatform Config Persistence"]
        ENG --> DSP
        DSP --> CAL
        CAL --> TS
        CAL --> LCR
        CAL --> STORE
        TS --> STORE
        DRV --> STORE
    end

    subgraph WEB["Server & Embedded Offline UI"]
        SRV["src/server.rs (Axum)\nREST API + WebSocket /ws/live\n+ Embedded Static Assets"]
        CLI["src/main.rs (clap)\nServer Launcher & probe CLI"]
        UI["web/ (Zero-Build HTML/CSS/JS + uPlot)\n5 Tabs + Autocomplete + localStorage Session"]
        CLI --> SRV
        CORE <--> SRV
        LIVE --> SRV
        SRV <--> UI
    end
```

---

## Module Breakdown

| File | Responsibility |
| :--- | :--- |
| [`src/models.rs`](../src/models.rs) | Shared `serde` data models (`AudioDeviceInfo`, `ChannelLevels`, `PhasorPair`, `SweepConfig`, `CalibrationProfile`, `ImpedanceSweep`, `EnclosureAnalysis`, `FreeAirTsParams`, `FullTsParams`, `TsAnalysisRequest`, `TsAnalysisResult`, `LcrReading`, `LiveModeConfig`, `WsBroadcast` incl. `CalibrationProgress` & `SweepProgress`). |
| [`src/audio.rs`](../src/audio.rs) | `AudioBackend` trait (`play_and_record` + `play_and_record_with_progress`) and `CpalAudioEngine` implementation. Runs all `cpal::Stream` lifetimes on a dedicated OS worker thread, handles `F32`/`I16`/`U16` sample formats, filters noisy Linux ALSA virtual aliases, drives both DAC channels identically, emits `LiveFrame` updates at ~8 Hz, and computes ~120 ms `ProgressCallback` headroom windows during blocking captures. |
| [`src/dsp.rs`](../src/dsp.rs) | Signal synthesis and coherent demodulation: `build_pilot_chirp` / `align_with_pilot` (FFT cross-correlation), `coherent_lockin` (3-parameter linear least-squares `[1, cos(ωt), -sin(ωt)]`), `build_stepped_sine` / `analyze_stepped_sine`, `build_log_chirp` / `analyze_log_chirp` (Farina ESS with analytic inverse filter and peak-centered FFT). |
| [`src/calibration.rs`](../src/calibration.rs) | 3-standard Short–Open–Load (SOL) calibration: `normalize_and_align_phasors`, `validate_and_build_calibration` (clipping, low-signal, and projective separation checks + effective $R_{\text{sense}}$ estimate), and `compute_impedance_sol` with frequency-linear polar interpolation. |
| [`src/ts_params.rs`](../src/ts_params.rs) | Damped Levenberg-Marquardt nonlinear least-squares complex impedance fitter (`fit_free_air_ts`), full Added-Mass and Known Sealed Test-Box solver (`solve_ts_analysis`), and automatic enclosure resonance/vented-saddle detector (`analyze_enclosure`). |
| [`src/lcr.rs`](../src/lcr.rs) | Converts complex impedance at spot frequencies into series $R_s, X_s, L_s, C_s, Q, D$ and auto-classifies `Resistor`, `Inductor`, `Capacitor`, `Open`, or `Short`. |
| [`src/drivers.rs`](../src/drivers.rs) & [`data/drivers_slim.json`](../data/drivers_slim.json) | Embedded 2,432-driver database (`JonathanDCohen/driver-base`, CC BY 4.0, 793 KB) loaded via `include_str!` with fuzzy substring ranking (`search`) and optional GitHub JSON sync via `ureq`. |
| [`src/export.rs`](../src/export.rs) | Generates standard 3-column `.zma` files (`Freq(Hz) Mag(Ohms) Phase(Deg)`) for VituixCAD/WinISD/Hornresp/REW and full `.csv` tables. |
| [`src/storage.rs`](../src/storage.rs) | Persists `calibration.json`, `sweeps.json`, and optional synced `drivers.json` under the OS-native user config directory via `directories::ProjectDirs`. |
| [`src/server.rs`](../src/server.rs) | Axum router holding `AppState` (`engine`, `storage`, `calibration`, `sweeps`, `drivers`, `ws_tx`), serving embedded frontend assets (`include_str!`), JSON REST endpoints, file downloads, and `/ws/live` WebSocket broadcasts. |
| [`src/main.rs`](../src/main.rs) | `clap` CLI providing default Web UI server launch (including `--host 0.0.0.0 --no-browser` headless LAN mode) and the `probe` subcommand (`--list`, `--check-levels`, `--r-cal`, `--drive`). |
| [`web/`](../web/) | Zero-build offline frontend (`index.html`, `styles.css`, `charts.js`, `app.js`, and vendored `vendor/uPlot.iife.min.js` + `vendor/uPlot.min.css`), featuring sequential 3-step T/S workflow cards, driver autocomplete, dual-curve T/S overlay (`renderTsFit`), `.txt`/`.csv`/`.json`/Copy T/S exports, and `localStorage` persistence (`wt3_reborn_active_tab_v1`, `wt3_reborn_ts_session_v1`). |

---

## Concurrency & Audio Ownership Model

1. **Dedicated Audio Worker Thread:** On several platforms `cpal::Stream` is `!Send`. `CpalAudioEngine` spawns a single dedicated OS thread (`wt3-audio-worker`) that owns all `cpal` streams and receives serialized commands (`ListDevices`, `PlayAndRecord`, `SetLiveMode`) over an `mpsc` channel, replying over synchronous `mpsc::Sender` oneshots so both `tokio::task::spawn_blocking` handlers and synchronous CLI commands (`probe`) work without runtime conflicts.
2. **Multi-Client Serialization:** Because `wt3-reborn` supports headless LAN usage (`--host 0.0.0.0`), multiple browser tabs can connect simultaneously. Hardware access is serialized naturally by the worker command queue, and live monitoring/LCR streams automatically pause during an active sweep or calibration step and resume afterward.
3. **ALSA `DeviceHandles` Sharing on Linux:** In `cpal 0.15`'s ALSA backend, each `cpal::Device` lazily opens both playback and capture `alsa::PCM` handles inside `Arc<Mutex<DeviceHandles>>`. Scanning devices lazily (storing only `(score, name)` strings and dropping `Device` immediately per iteration) and calling `in_dev.clone()` when input and output share the same device name prevents `EBUSY` conflicts on `CARD=CODEC`.

---

## HTTP & WebSocket API

| Endpoint | Method | Purpose |
| :--- | :--- | :--- |
| `/` | `GET` | Embedded Web UI HTML (`styles.css`, `app.js`, `charts.js`, `vendor/uPlot.*` also served from memory). |
| `/api/devices` | `GET` | List stereo-capable audio devices with `[WT3 / PCM2900]` auto-recommendation flag. |
| `/api/status` | `GET` | Active calibration summary, pending steps, saved sweep count, and live stream mode. |
| `/api/calibration` | `GET` | Retrieve full saved `CalibrationProfile` and pending capture steps. |
| `/api/calibration/step` | `POST` | Capture `open`, `short`, or `load` calibration step (rejects clipped or low-signal captures). |
| `/api/calibration/finalize` | `POST` | Validate all 3 steps against user-entered `r_cal_ohm` and persist `CalibrationProfile`. |
| `/api/calibration/verify` | `POST` | Run a 1 kHz spot measurement using the active calibration profile. |
| `/api/sweep` | `POST` | Execute `stepped_sine` or `log_chirp` sweep, compute SOL impedance + enclosure analysis, and save. |
| `/api/sweeps` | `GET` | List saved sweeps. |
| `/api/sweeps/{id}` | `PATCH` / `DELETE` | Rename or delete a saved sweep. |
| `/api/sweeps/{id}/export` | `GET` | Download sweep as `?format=zma` or `?format=csv`. |
| `/api/ts/analyze` | `POST` | Fit free-air T/S parameters and optional Added-Mass or Sealed-Box full T/S parameters. |
| `/api/drivers/search` | `GET` | Search the speaker driver database by `?q=` query string (matched across brand/model/size). |
| `/api/drivers/status` | `GET` | Report active driver database count and source (`bundled` vs. local synced `drivers.json`). |
| `/api/drivers/sync` | `POST` | Fetch latest driver database JSON from GitHub (`driver-base`), transform, and persist locally. |
| `/api/live/mode` | `POST` | Set live hardware stream to `off`, `monitor`, `lcr`, or `tone`. |
| `/ws/live` | `GET (WS)` | Broadcasts `levels`, `lcr`, `sweep_progress`, `calibration_progress`, and `error` messages in real time. |

---

## Testing Architecture

[`tests/integration_tests.rs`](../tests/integration_tests.rs) implements `VirtualWt3Backend` behind the `AudioBackend` trait. It simulates both single-ended voltage-divider and differential/swapped WT3 bridge topologies in the frequency domain with realistic parasitics:
- Lead impedance ($0.18\ \Omega + 2\ \mu\text{H}$), stray shunt capacitance ($50\ \text{pF}$), inter-channel gain mismatch ($+4.5\%$), 1-sample ADC skew, $1700$-sample USB latency, and optional 2nd-harmonic distortion.
- Verifies SOL calibration accuracy (`< 0.25%` magnitude, `< 0.25°` phase), ESS harmonic rejection, bad-calibration rejection, synthetic 6.5" midwoofer T/S recovery (Added-Mass & Sealed-Box), vented dual-peak detection, LCR classification, `.zma`/`.csv` formatting, and end-to-end Axum HTTP routes via `tower::ServiceExt::oneshot`.
