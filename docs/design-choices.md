# Design Choices & Engineering Rationale

This document captures the major architectural, mathematical, and hardware-driven decisions behind `wt3-reborn`.

---

## 1. Single Portable Rust Binary vs. Python / Qt / Electron

- **Choice:** Pure Rust (`cpal`, `rustfft`, `axum`, `tokio`, `ureq`) with all HTML/CSS/JS/uPlot assets and the offline driver index compiled into the binary via `include_str!`.
- **Result:** A single **~9.7 MB** standalone executable (`target/release/wt3-reborn`, including the 793 KB bundled 2,432-driver index) with zero runtime dependencies (no Python interpreter, no Node.js runtime, no PortAudio DLLs on Windows/macOS, no Qt/Wayland toolkit mismatches).
- **Trade-off:** Cross-compilation targets are built per OS (automated in [`.github/workflows/release.yml`](../.github/workflows/release.yml)), and the nonlinear Levenberg-Marquardt solver was implemented directly in `src/ts_params.rs` rather than pulling in heavy C/Fortran numeric bindings.

---

## 2. Generalized 3-Standard SOL Projective Cross-Ratio Calibration

Different revisions and soundcard impedance bridges wire the reference resistor, op-amp buffers, and Left/Right ADC channels differently. Hardcoding a formula like $Z = R_{\text{sense}} (V_{\text{DUT}} / V_R)$ breaks if channels are swapped, op-amps invert phase, or inter-channel ADC delay exists.

For any linear time-invariant 2-channel measurement network, the complex phasor pair $(V_L(f), V_R(f))$ maps to unknown load impedance $Z(f)$ by a Möbius transformation. Measuring three standards across frequency — **Short ($S, Z=0$)**, **Open ($O, Z=\infty$)**, and **Load ($L, Z=R_{\text{cal}}$)** — yields the exact projective cross-ratio:

$$Z(f) = R_{\text{cal}} \cdot \frac{\Delta(\text{DUT}, S)\,\Delta(O, L)}{\Delta(O, \text{DUT})\,\Delta(L, S)}, \qquad \Delta(A, B) = V_{L,A}(f) V_{R,B}(f) - V_{R,A}(f) V_{L,B}(f)$$

**Why this was chosen:**
1. **Topology & Channel-Order Invariant:** Identical accuracy whether the bridge is single-ended or differential, or Left/Right channels are swapped.
2. **Singularity-Free:** Never divides by $V_L$ or $V_R$ alone (remains well-conditioned near Open and Short).
3. **Full Parasitic Cancellation:** Cancels unknown internal $R_{\text{sense}}$, test-lead resistance/inductance, stray parallel capacitance, L/R gain mismatch, and inter-channel ADC phase/sample skew.
4. **Drive-Level & Latency Invariant:** Any scalar stimulus amplitude or common USB buffer delay factor $\alpha_X$ cancels cleanly between numerator and denominator.

### Parallel-Transport Gauge Alignment & Polar Interpolation
When calibrating on a coarse grid (e.g. 12 pts/oct) and measuring on a finer sweep or spot LCR frequency, naive chord interpolation of complex phasors sags on the unit circle whenever there is a 1-sample inter-channel skew ($e^{-j 2\pi f / f_s}$).
- `normalize_and_align_phasors` normalizes each bin to unit norm in $\mathbb{C}^2$ and removes bin-to-bin gauge jumps via parallel transport ($\mathbf{u}_k \leftarrow \mathbf{u}_k \, e^{-j \arg(\mathbf{u}_{k-1}^H \mathbf{u}_k)}$).
- `interp_phasor` interpolates magnitude and unwrapped phase **linearly in frequency $f$** (not $\log f$), making constant time-delay phase exact between calibration points.

---

## 3. Coherent DSP & Synchronization Choices

- **3-Parameter Linear Least-Squares Lock-In (`coherent_lockin`):**
  - Instead of a naive rectangular DFT projection $\sum x[i] e^{-j\omega i}$ (which suffers conjugate-frequency leakage whenever a segment duration $N$ is not an exact half-integer multiple of the tone period — a problem magnified when $R_{\text{cal}} / R_{\text{sense}}$ is large), `coherent_lockin` solves the $3 \times 3$ normal equations for $x[i] \approx c_0 + a \cos(\omega i) - b \sin(\omega i)$ once per frequency and applies $G^{-1}$ to both Left and Right.
  - This yields machine-precision immunity to DC offset and non-integer cycle lengths without windowing loss.
- **Dual Sweep Modes:**
  - **Precision Stepped Sine** (default): Adaptive settling + integration cycles, 4 progressive chunks for live WebSocket progress updates, complete harmonic immunity.
  - **Fast Log Sweep (Farina ESS)**: ~3.5 s exponential chirp with analytic $e^{-t/L}$ inverse-filter deconvolution. Circularly shifts the linear impulse response peak to $t = 0$ before the spectrum FFT so phase does not spin across bins and cause $\text{sinc}$ rolloff at high frequencies, while windowing out negative-lag harmonic distortion peaks.
- **Pilot-Chirp FFT Synchronization:** Every measurement frames a 60 ms 400 Hz → 4 kHz pilot chirp before the payload and cross-correlates both ADC channels, picking whichever channel has stronger energy (so sync works reliably in Open, Short, Load, and reactive DUT states regardless of USB buffer latency).

---

## 4. Nonlinear T/S Fitting & Enclosure Analysis

- **Full Complex Impedance Model:** `fit_free_air_ts` fits the full complex impedance (real + imaginary) using a damped Levenberg-Marquardt solver over Leach voice-coil semi-inductance plus parallel motional RLC:

  $$Z(f) = R_e + K(j\omega)^\beta + \left(\frac{1}{R_{\text{es}}} + j\omega C_{\text{mes}} + \frac{1}{j\omega L_{\text{ces}}}\right)^{-1}$$

- **Conditioning & Robustness:** Parameterizes the motional branch directly in orthogonal log-space $(\ln R_{\text{es}}, \ln f_s, \ln Q_{ms})$ rather than $(C_{\text{mes}}, L_{\text{ces}})$, uses soft Huber weighting against single-bin glitches, emphasizes the resonance band ($0.3 f_s \dots 3.5 f_s$), and supports fixing $R_e$ to a DMM measurement.
- **Added-Mass & Sealed Test-Box Guardrails:** Computes $V_{as}, M_{ms}, C_{ms}, R_{ms}, B\cdot l, \eta_0$, SPL (1W & 2.83V), and EBP, while warning if added-mass frequency shift is $< 15\%$ or if $Q_{es}$ shifts abnormally (mass decoupling/sliding).

---

## 5. Observed Dayton WT3 Hardware Characteristics

Hardware testing against the physical Dayton WT3 (`08bb:2900` *Burr-Brown from TI USB Audio CODEC*, `S16_LE` stereo @ 48/44.1/32 kHz) revealed three practical behaviors accounted for in the software:
1. **Left-Channel Excitation:** Probing individual DAC channels showed DAC Left drives the internal bridge (`-15.0 dBFS` on both ADC inputs when open), while DAC Right alone yields `-61 dBFS` crosstalk. Driving **both DAC channels identically** guarantees excitation across any WT3 revision.
2. **OS Mixer Default Gain:** On Linux ALSA/PipeWire, the PCM2900 defaults to `PCM Playback Volume = 105/128` (`-23.00 dB`, PipeWire `vol: 0.40`) while capture gain is fixed at `1.00`. Live L/R dBFS peak meters and clip flags (`>= -0.17 dBFS`) let users verify healthy headroom (`-18 dBFS` observed at 50% drive, `63.6 dB` SNR) without clipping high-$Z$ resonance peaks.
3. **Thermal/Bias Stabilization:** Retaining the original WT3 ~90-second warm-up recommendation in the UI ensures USB bus-powered op-amp/codec bias settles before capturing calibration standards.

---

## 6. Offline Zero-Build Web UI & Headless LAN Support

- **Why a Local Web UI:** Avoids cross-platform desktop GUI bloat (`PySide6`/Electron) while delivering interactive log-frequency dual-axis Bode plots (`uPlot` 1.6.32 vendored offline, ~52 KB total), crosshair readouts, multi-trace overlays, and PNG snapshot export.
- **Headless / Remote Workshop Workflow:** Using relative `/api/...` paths and `location.host` WebSockets makes `--host 0.0.0.0 --no-browser` work from any desk computer or tablet on the LAN while a bench PC or Raspberry Pi stays wired to the speaker. Localhost (`127.0.0.1`) remains the safe default.

---

## 7. Bundled Offline-First Driver Database & Custom Fallback

- **Choice:** Bundle a slimmed 793 KB index (`data/drivers_slim.json`) containing **2,432** loudspeaker drivers from [`JonathanDCohen/driver-base`](https://github.com/JonathanDCohen/driver-base) (CC BY 4.0) directly inside the binary via `include_str!`, paired with an optional `Sync DB` HTTP refresh (`ureq`) to disk.
- **Why Bundled First:** Measurement benches are often offline or air-gapped. Embedding the driver database guarantees instant autocomplete search (`>= 2` chars) on first launch without external network calls or external SQLite/service dependencies, while keeping arbitrary unlisted/custom driver names and manual piston-diameter entry first-class citizens.

---

## 8. Real-Time ~8 Hz Progress & Headroom Streaming During Captures

- **Problem:** Stepped-sine calibration (`Open`, `Short`, `Load`) and T/S sweeps previously blocked until completion without visual feedback, tempting users to click repeatedly or assume the hardware stalled.
- **Choice:** Added `AudioBackend::play_and_record_with_progress` with a `ProgressCallback` invoked roughly every **120 ms** (`~8 Hz`) inside the single continuous `cpal` playback/capture loop, computing recent 4096-sample `ChannelLevels` and emitting `WsBroadcast::CalibrationProgress` over `/ws/live`.
- **Why Inside One Stream:** Avoids stopping/restarting ALSA or WASAPI streams between frequency points (which adds hundreds of milliseconds of latency per point and risks `EBUSY` races), while keeping progress bars and live L/R headroom meters responsive during every capture.

---

## 9. Sequential T/S Step Cards, Mass/Box Validation & Session Persistence

- **Guided 3-Step Workflow:** Rather than presenting all T/S inputs and sweep actions at once, the UI enforces progressive unlock (`Step 1 Free-Air Sweep` -> `Step 2 Method & Geometry` -> `Step 3 Loaded Sweep & Full Results`) with mutually exclusive Added-Mass vs. Sealed-Box controls and a dedicated `Reset Session` action.
- **Empirical Mass Estimator & Validation Pills:** Before Step 3 runs, the UI estimates moving mass from the matched datasheet `Mms` or empirically from piston diameter via $15 \cdot (D_d / 132)^{2.5}$ (targeting a `20–35%` $F_s$ drop), grading user inputs with live Red/Amber/Green pills (`#mass-val-pill`, `#box-val-pill`) and hover tooltips (`< 0.30 × Mms` or `< 1 g` red, `0.55–1.85 × Mms` green, `> 3.2 × Mms` red). After Step 3, validation switches to actual measured frequency shifts (`18–42%` $F_s$ drop for Added Mass; `20–120%` $F_c$ rise for Sealed Box).
- **Browser Session Persistence:** Storing active tab (`wt3_reborn_active_tab_v1`) and T/S workflow state (`wt3_reborn_ts_session_v1`) in browser `localStorage` ensures a page refresh preserves Step 1–3 sweep bindings, driver match, and geometry inputs alongside server-side JSON sweep storage.
