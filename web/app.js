(() => {
  const $ = (id) => document.getElementById(id);
  const state = {
    devices: [],
    sweeps: [],
    traces: [], // { sweep, visible, color }
    bodePlot: null,
    tsPlot: null,
    liveMode: "off",
    ws: null,
    ts: {
      freeId: null,
      secondId: null,
      lastResult: null,
      activeRun: null, // "free" | "second" | null
      datasheet: null,
      driverHits: [],
      driverActiveIdx: -1,
    },
  };

  function announce(msg) {
    $("status-announcer").textContent = msg;
  }

  async function api(url, opts = {}) {
    const res = await fetch(url, {
      headers: { "Content-Type": "application/json" },
      ...opts,
    });
    const text = await res.text();
    let json = null;
    try { json = JSON.parse(text); } catch {}
    if (!res.ok) {
      throw new Error((json && json.error) || text || `HTTP ${res.status}`);
    }
    return json;
  }

  const TAB_STORAGE_KEY = "wt3_reborn_active_tab_v1";
  const TS_STORAGE_KEY = "wt3_reborn_ts_session_v1";
  let restoringTsSession = false;

  // Accessible tab controller (Arrow keys + Home/End, selection follows focus)
  function initTabs() {
    const tablist = $("main-tablist");
    const tabs = Array.from(tablist.querySelectorAll('[role="tab"]'));
    const panels = tabs.map((t) => $(t.dataset.panel));

    function selectTab(target, persist = true) {
      tabs.forEach((tab, idx) => {
        const active = tab === target;
        tab.setAttribute("aria-selected", active ? "true" : "false");
        tab.tabIndex = active ? 0 : -1;
        panels[idx].hidden = !active;
      });
      if (persist) {
        try { localStorage.setItem(TAB_STORAGE_KEY, target.id); } catch {}
      }
      if (target.id === "tab-sweep") redrawBode();
      if (target.id === "tab-ts") {
        syncTsWorkflowUi();
        if (state.ts.lastResult) redrawTsPlot();
      }
    }

    tabs.forEach((tab, idx) => {
      tab.addEventListener("click", () => selectTab(tab));
      tab.addEventListener("keydown", (e) => {
        let next = null;
        if (e.key === "ArrowRight") next = tabs[(idx + 1) % tabs.length];
        else if (e.key === "ArrowLeft") next = tabs[(idx - 1 + tabs.length) % tabs.length];
        else if (e.key === "Home") next = tabs[0];
        else if (e.key === "End") next = tabs[tabs.length - 1];
        if (next) {
          e.preventDefault();
          next.focus();
          selectTab(next);
          next.scrollIntoView({ block: "nearest", inline: "nearest" });
        }
      });
    });

    return {
      restoreActiveTab() {
        try {
          const savedId = localStorage.getItem(TAB_STORAGE_KEY);
          const tab = savedId && $(savedId);
          if (tab && tabs.includes(tab)) selectTab(tab, false);
        } catch {}
      },
    };
  }

  function updateMeters(levels) {
    if (!levels) return;
    const pct = (db) => Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
    const apply = (fillId, txtId, db, suffix) => {
      const el = $(fillId);
      el.style.width = pct(db).toFixed(1) + "%";
      el.classList.toggle("clip", db >= -0.2);
      el.classList.toggle("hot", db >= -6 && db < -0.2);
      $(txtId).textContent = db <= -110 ? `-∞${suffix}` : `${db.toFixed(1)}${suffix}`;
    };
    apply("hdr-meter-l", "hdr-db-l", levels.left_peak_dbfs, "");
    apply("hdr-meter-r", "hdr-db-r", levels.right_peak_dbfs, "");
    apply("cal-meter-l", "cal-db-l", levels.left_peak_dbfs, " dBFS");
    apply("cal-meter-r", "cal-db-r", levels.right_peak_dbfs, " dBFS");
    $("hdr-clip").hidden = !levels.clipped;
  }

  function fmtLcrValue(reading) {
    const t = reading.component_type;
    if (t === "open") return ["OPEN", "No component connected"];
    if (t === "short") return ["SHORT", `${reading.z_mag_ohm.toFixed(4)} Ω`];
    if (t === "resistor") return [`${reading.r_series_ohm.toFixed(2)} Ω`, "Resistor"];
    if (t === "inductor" && reading.l_henries != null) {
      const mh = reading.l_henries * 1e3;
      const val = mh >= 1.0 ? `${mh.toFixed(3)} mH` : `${(mh * 1e3).toFixed(1)} µH`;
      return [val, `Inductor (DCR/ESR ${reading.r_series_ohm.toFixed(2)} Ω)`];
    }
    if (t === "capacitor" && reading.c_farads != null) {
      const uf = reading.c_farads * 1e6;
      const val = uf >= 1.0 ? `${uf.toFixed(3)} µF` : `${(uf * 1e3).toFixed(1)} nF`;
      return [val, `Capacitor (ESR ${reading.r_series_ohm.toFixed(2)} Ω)`];
    }
    return [`${reading.z_mag_ohm.toFixed(2)} Ω`, t];
  }

  function fmtHz(f) {
    if (f == null || !isFinite(f)) return "—";
    if (f >= 1000) return `${(f / 1000).toFixed(2)} kHz`;
    if (f >= 100) return `${f.toFixed(0)} Hz`;
    return `${f.toFixed(1)} Hz`;
  }

  function connectWs() {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(`${proto}//${location.host}/ws/live`);
    state.ws = ws;
    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === "levels") {
          updateMeters(msg.levels);
        } else if (msg.type === "lcr") {
          updateMeters(msg.reading.levels);
          const [main, sub] = fmtLcrValue(msg.reading);
          $("lcr-type-label").textContent = msg.reading.component_type.toUpperCase();
          $("lcr-main-val").textContent = main;
          $("lcr-sub-val").textContent = `${sub} • SNR ${msg.reading.snr_db.toFixed(0)} dB`;
          $("lcr-zmag").textContent = `${msg.reading.z_mag_ohm.toFixed(2)} Ω`;
          $("lcr-phase").textContent = `${msg.reading.phase_deg.toFixed(2)} °`;
          $("lcr-rs").textContent = `${msg.reading.r_series_ohm.toFixed(3)} Ω`;
          $("lcr-qd").textContent = msg.reading.q_factor != null
            ? `Q=${msg.reading.q_factor.toFixed(2)} / D=${msg.reading.d_factor.toFixed(4)}`
            : "—";
        } else if (msg.type === "sweep_progress") {
          const pct = Math.round(msg.progress * 100);
          const txt = msg.freq_hz ? `${pct}% (${fmtHz(msg.freq_hz)})` : `${pct}%`;
          if (state.ts.activeRun === "free") {
            $("ts-prog-1").value = pct;
            $("ts-prog-1-txt").textContent = txt;
          } else if (state.ts.activeRun === "second") {
            $("ts-prog-3").value = pct;
            $("ts-prog-3-txt").textContent = txt;
          } else {
            $("sweep-progress").value = pct;
            $("sweep-progress-txt").textContent = txt;
          }
        } else if (msg.type === "calibration_progress") {
          updateMeters(msg.levels);
          const pct = Math.round(msg.progress * 100);
          const stepLabel = msg.step.charAt(0).toUpperCase() + msg.step.slice(1);
          const freqTxt = msg.freq_hz ? fmtHz(msg.freq_hz) : "…";
          $("cal-progress-wrap").hidden = false;
          $("cal-progress").value = pct;
          $("cal-progress-txt").textContent = `${stepLabel} • ${freqTxt} (${pct}%)`;
          const statusEl = $(`status-${msg.step}`);
          if (statusEl) {
            statusEl.textContent = `Sweeping ${freqTxt}… ${pct}%`;
          }
        }
      } catch {}
    };
    ws.onclose = () => {
      setTimeout(connectWs, 1500);
    };
  }

  function selectedDevices() {
    return {
      input_device: $("sel-input-dev").value || null,
      output_device: $("sel-output-dev").value || null,
      sample_rate: Number($("sel-sample-rate").value) || 48000,
      drive_level: Number($("rng-drive").value) || 0.5,
    };
  }

  async function refreshDevices() {
    const devs = await api("/api/devices");
    state.devices = devs;
    const inSel = $("sel-input-dev");
    const outSel = $("sel-output-dev");
    inSel.innerHTML = "";
    outSel.innerHTML = "";

    let wt3Found = null;
    devs.forEach((d) => {
      const label = d.recommended_wt3 ? `${d.name} [WT3]` : d.name;
      if (d.is_input) {
        const opt = new Option(label, d.name);
        inSel.add(opt);
      }
      if (d.is_output) {
        const opt = new Option(label, d.name);
        outSel.add(opt);
      }
      if (d.recommended_wt3 && !wt3Found) wt3Found = d;
    });

    if (wt3Found) {
      if (wt3Found.is_input) inSel.value = wt3Found.name;
      if (wt3Found.is_output) outSel.value = wt3Found.name;
      $("hw-badge").textContent = "WT3 / PCM2900 Ready";
      $("hw-badge").className = "badge ok";
    } else if (devs.length) {
      $("hw-badge").textContent = "USB Audio (Manual Select)";
      $("hw-badge").className = "badge warn";
    } else {
      $("hw-badge").textContent = "No Stereo Audio Device";
      $("hw-badge").className = "badge bad";
    }
  }

  async function refreshStatus() {
    const st = await api("/api/status");
    const badge = $("cal-badge");
    if (st.calibrated) {
      badge.textContent = `Calibrated (${st.calibration_r_cal.toFixed(1)} Ω)`;
      badge.className = "badge ok";
      $("cal-summary").innerHTML = `<strong>Active Calibration:</strong> R_cal = ${st.calibration_r_cal.toFixed(2)} Ω • Est. internal R_sense ≈ ${st.calibration_r_sense.toFixed(1)} Ω • Saved ${new Date(st.calibration_date).toLocaleString()}`;
    } else {
      badge.textContent = "Uncalibrated";
      badge.className = "badge warn";
    }
  }

  async function refreshSweeps() {
    const sweeps = await api("/api/sweeps");
    state.sweeps = sweeps;
    const prevVis = new Map(state.traces.map((t) => [t.sweep.id, t]));
    state.traces = sweeps.map((sw, idx) => {
      const old = prevVis.get(sw.id);
      return {
        sweep: sw,
        visible: old ? old.visible : idx === 0,
        color: old ? old.color : WT3Charts.PALETTE[idx % WT3Charts.PALETTE.length],
      };
    });
    renderTraceList();
    populateTsSelects();
    redrawBode();
  }

  function renderTraceList() {
    const ul = $("trace-list");
    ul.innerHTML = "";
    state.traces.forEach((tr) => {
      const li = document.createElement("li");
      li.className = "trace-item";

      const left = document.createElement("label");
      left.className = "check-label";
      const chk = document.createElement("input");
      chk.type = "checkbox";
      chk.checked = tr.visible;
      chk.addEventListener("change", () => {
        tr.visible = chk.checked;
        redrawBode();
      });
      const swatch = document.createElement("span");
      swatch.className = "trace-swatch";
      swatch.style.background = tr.color;
      left.append(chk, swatch);

      const title = document.createElement("span");
      title.textContent = tr.sweep.name;
      title.style.overflow = "hidden";
      title.style.textOverflow = "ellipsis";
      title.style.whiteSpace = "nowrap";

      const acts = document.createElement("div");
      acts.className = "trace-actions";

      const mkBtn = (txt, titleText, fn) => {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "icon-btn";
        b.textContent = txt;
        b.setAttribute("aria-label", titleText);
        b.addEventListener("click", fn);
        return b;
      };

      acts.append(
        mkBtn(".zma", `Export ${tr.sweep.name} as ZMA`, () => {
          window.location.href = `/api/sweeps/${tr.sweep.id}/export?format=zma`;
        }),
        mkBtn(".csv", `Export ${tr.sweep.name} as CSV`, () => {
          window.location.href = `/api/sweeps/${tr.sweep.id}/export?format=csv`;
        }),
        mkBtn("×", `Delete ${tr.sweep.name}`, async () => {
          await api(`/api/sweeps/${tr.sweep.id}`, { method: "DELETE" });
          await refreshSweeps();
        })
      );

      li.append(left, title, acts);
      ul.append(li);
    });
  }

  function populateTsSelects() {
    const freeSel = $("sel-ts-free");
    const secSel = $("sel-ts-second");
    freeSel.innerHTML = `<option value="">Select existing sweep…</option>`;
    secSel.innerHTML = `<option value="">None (Free-Air Only)</option>`;
    state.sweeps.forEach((sw) => {
      freeSel.add(new Option(sw.name, sw.id));
      secSel.add(new Option(sw.name, sw.id));
    });
    if (state.ts.freeId && state.sweeps.some((s) => s.id === state.ts.freeId)) {
      freeSel.value = state.ts.freeId;
    } else {
      state.ts.freeId = null;
      freeSel.value = "";
    }
    if (state.ts.secondId && state.sweeps.some((s) => s.id === state.ts.secondId)) {
      secSel.value = state.ts.secondId;
    } else {
      state.ts.secondId = null;
      secSel.value = "";
    }
    syncTsWorkflowUi();
  }

  function redrawBode() {
    const host = $("bode-chart");
    if ($("panel-sweep").hidden) return;
    state.bodePlot = WT3Charts.renderBode(host, state.traces, {
      logY: $("chk-log-y").checked,
      showPhase: $("chk-show-phase").checked,
      onCursor: (pt) => {
        if (!pt) {
          $("sweep-readout").textContent = "Hover chart for Freq, |Z|, Phase, R, X readout";
          return;
        }
        $("sweep-readout").textContent =
          `${pt.name} | ${pt.freq.toFixed(2)} Hz | |Z|=${pt.z_mag.toFixed(2)} Ω | θ=${pt.phase.toFixed(1)}° | R=${pt.z_real.toFixed(2)} Ω | X=${pt.z_imag.toFixed(2)} Ω`;
      },
    });

    const firstVis = state.traces.find((t) => t.visible);
    const pill = $("enclosure-pill");
    if (firstVis && firstVis.sweep.enclosure_analysis) {
      const ea = firstVis.sweep.enclosure_analysis;
      if (ea.kind === "vented_dual_peak" && ea.f_b_hz) {
        pill.hidden = false;
        pill.textContent = `Vented Box: fL=${ea.f_peak_1_hz.toFixed(1)} Hz • fb=${ea.f_b_hz.toFixed(1)} Hz • fH=${ea.f_peak_2_hz.toFixed(1)} Hz`;
      } else if (ea.kind === "single_peak" && ea.f_peak_1_hz) {
        pill.hidden = false;
        pill.textContent = `Resonance Peak: ${ea.f_peak_1_hz.toFixed(1)} Hz (${ea.z_peak_1_ohm.toFixed(1)} Ω)`;
      } else {
        pill.hidden = true;
      }
    } else {
      pill.hidden = true;
    }
  }

  function redrawTsPlot() {
    const freeSw = state.sweeps.find((s) => s.id === state.ts.freeId);
    const secSw = state.sweeps.find((s) => s.id === state.ts.secondId) || null;
    if (freeSw && state.ts.lastResult) {
      state.tsPlot = WT3Charts.renderTsFit($("ts-chart"), freeSw, state.ts.lastResult, secSw);
    }
  }

  function step2Validation() {
    const method = $("sel-ts-method").value;
    const diam = Number($("inp-ts-diam").value);
    const mass = Number($("inp-ts-mass").value);
    const box = Number($("inp-ts-box").value);
    const diamOk = isFinite(diam) && diam >= 10;
    const paramOk = method === "sealed_box"
      ? (isFinite(box) && box > 0)
      : (isFinite(mass) && mass > 0);
    return { method, diam, mass, box, diamOk, paramOk, valid: diamOk && paramOk };
  }

  function evaluateLoadStatus(s2, freeFs) {
    const dsMms = state.ts.datasheet?.mms_g;
    const mmsEst = dsMms && dsMms > 0
      ? dsMms
      : (s2.diamOk ? 15.0 * Math.pow(s2.diam / 132.0, 2.5) : null);

    // Pre-sweep mass guideline text
    if (s2.method === "added_mass") {
      if (mmsEst) {
        const lo = Math.max(1.0, 0.55 * mmsEst);
        const ideal = Math.max(1.5, mmsEst);
        const hi = Math.max(lo + 1.0, 1.85 * mmsEst);
        const basis = dsMms
          ? `datasheet Mms ≈ ${dsMms.toFixed(1)} g`
          : `Dd = ${s2.diam.toFixed(0)} mm (est. Mms ≈ ${mmsEst.toFixed(1)} g)`;
        $("ts-mass-guide").textContent =
          `Recommended mass (${basis}): ${lo.toFixed(1)}–${hi.toFixed(1)} g (ideal ~${ideal.toFixed(1)} g for 20–35% Fs drop).`;
      } else {
        $("ts-mass-guide").textContent = "Enter piston diameter (Dd) or select a driver for a recommended mass range.";
      }
    } else {
      const dsVas = state.ts.datasheet?.vas_liters;
      $("ts-mass-guide").textContent = dsVas
        ? `Datasheet Vas ≈ ${dsVas.toFixed(1)} L — ideal sealed test box is ~${(0.5 * dsVas).toFixed(1)}–${(1.5 * dsVas).toFixed(1)} L.`
        : "Choose an airtight box small enough to raise Fc by at least 25% above Fs.";
    }

    const secFs = state.ts.lastResult?.second_fit?.fs_hz;
    if (s2.method === "added_mass") {
      if (!s2.paramOk) return null;
      if (secFs && freeFs && state.ts.secondId) {
        const dropPct = ((freeFs - secFs) / freeFs) * 100;
        if (dropPct < 12) {
          return {
            level: "bad",
            label: `Too low (${dropPct.toFixed(0)}% drop)`,
            tip: `Measured Fs only dropped ${dropPct.toFixed(1)}% (ideal 20–40%). Too little mass causes large Vas/Mms errors — add more mass and re-run Step 3.`,
          };
        }
        if (dropPct < 18) {
          return {
            level: "warn",
            label: `Light (${dropPct.toFixed(0)}% drop)`,
            tip: `Measured Fs dropped ${dropPct.toFixed(1)}%. Adding a little more mass to reach 20–35% improves accuracy.`,
          };
        }
        if (dropPct > 48 || secFs < 10) {
          return {
            level: "bad",
            label: `Too heavy (${dropPct.toFixed(0)}% drop)`,
            tip: `Measured Fs dropped ${dropPct.toFixed(1)}% (to ${secFs.toFixed(1)} Hz). Excessive mass can sag the suspension off-center or reduce low-frequency SNR — reduce mass and re-run Step 3.`,
          };
        }
        if (dropPct > 42) {
          return {
            level: "warn",
            label: `Heavy (${dropPct.toFixed(0)}% drop)`,
            tip: `Measured Fs dropped ${dropPct.toFixed(1)}%. Verify suspension isn't sagging and Qes didn't drift.`,
          };
        }
        return {
          level: "ok",
          label: `Ideal (${dropPct.toFixed(0)}% drop)`,
          tip: `Measured Fs dropped ${dropPct.toFixed(1)}% (${freeFs.toFixed(1)} → ${secFs.toFixed(1)} Hz) — right in the optimal 20–40% range.`,
        };
      }
      if (mmsEst) {
        if (s2.mass < Math.max(1.0, 0.30 * mmsEst)) {
          return {
            level: "bad",
            label: "Too low",
            tip: `${s2.mass} g is < 30% of estimated Mms (~${mmsEst.toFixed(1)} g). Fs will likely shift < 12%, magnifying Vas/Mms measurement error.`,
          };
        }
        if (s2.mass < 0.55 * mmsEst) {
          return {
            level: "warn",
            label: "Slightly low",
            tip: `Below recommended ${ (0.55 * mmsEst).toFixed(1) }–${ (1.85 * mmsEst).toFixed(1) } g range; expect < 20% Fs shift.`,
          };
        }
        if (s2.mass > 3.2 * mmsEst) {
          return {
            level: "bad",
            label: "Too high",
            tip: `${s2.mass} g is > 3× estimated Mms (~${mmsEst.toFixed(1)} g). Heavy mass can sag the spider, distort Qes, or push Fs below 10 Hz.`,
          };
        }
        if (s2.mass > 1.85 * mmsEst) {
          return {
            level: "warn",
            label: "Slightly high",
            tip: `Above typical ~${mmsEst.toFixed(1)} g target; ensure the mass sits flat near the dust cap without sagging the cone.`,
          };
        }
        return {
          level: "ok",
          label: "Good",
          tip: `${s2.mass} g sits in the recommended ~${(0.55 * mmsEst).toFixed(1)}–${(1.85 * mmsEst).toFixed(1)} g range for a clean 20–35% Fs shift.`,
        };
      }
      return null;
    } else {
      if (!s2.paramOk || !secFs || !freeFs || !state.ts.secondId) return null;
      const risePct = ((secFs - freeFs) / freeFs) * 100;
      if (risePct < 12) {
        return {
          level: "bad",
          label: `Box too large (+${risePct.toFixed(0)}%)`,
          tip: `Fc only rose ${risePct.toFixed(1)}% above Fs. Use a smaller airtight test box for at least +25% resonance shift.`,
        };
      }
      if (risePct < 20) {
        return {
          level: "warn",
          label: `Low shift (+${risePct.toFixed(0)}%)`,
          tip: `Fc rose ${risePct.toFixed(1)}%; a slightly smaller sealed box improves Vas precision.`,
        };
      }
      if (risePct > 120) {
        return {
          level: "warn",
          label: `Very small (+${risePct.toFixed(0)}%)`,
          tip: `Fc rose ${risePct.toFixed(1)}%. Verify net volume accurately subtracts driver displacement and box is completely airtight.`,
        };
      }
      return {
        level: "ok",
        label: `Ideal (+${risePct.toFixed(0)}%)`,
        tip: `Fc rose ${risePct.toFixed(1)}% (${freeFs.toFixed(1)} → ${secFs.toFixed(1)} Hz) — clean sealed-box compliance shift.`,
      };
    }
  }

  function applyLoadPill(inputEl, pillEl, txtEl, tipEl, status) {
    inputEl.classList.remove("input-bad", "input-warn", "input-ok");
    if (!status) {
      pillEl.hidden = true;
      inputEl.removeAttribute("title");
      return;
    }
    pillEl.hidden = false;
    pillEl.className = `val-pill tip-wrap ${status.level}`;
    txtEl.textContent = status.label;
    tipEl.textContent = status.tip;
    inputEl.classList.add(`input-${status.level}`);
    inputEl.title = status.tip;
  }

  function syncTsWorkflowUi() {
    const running = state.ts.activeRun;
    const freeDone = Boolean(state.ts.freeId);
    const s2 = step2Validation();
    const secDone = Boolean(state.ts.secondId);

    // Computed Sd readout
    if (s2.diamOk) {
      const rCm = (s2.diam * 0.1) * 0.5;
      const sd = Math.PI * rCm * rCm;
      $("ts-sd-hint").textContent = `${sd.toFixed(1)} cm²`;
    } else {
      $("ts-sd-hint").textContent = "— cm²";
    }

    // Method toggle visibility & hints
    const isBox = s2.method === "sealed_box";
    $("wrap-mass").hidden = isBox;
    $("wrap-box").hidden = !isBox;
    $("inp-ts-mass").disabled = isBox;
    $("inp-ts-box").disabled = !isBox;

    const freeFs = state.ts.lastResult?.free_air?.fs_hz;
    const dsMms = state.ts.datasheet?.mms_g;
    const mmsEst = dsMms && dsMms > 0
      ? dsMms
      : (s2.diamOk ? 15.0 * Math.pow(s2.diam / 132.0, 2.5) : null);
    $("inp-ts-mass").placeholder = mmsEst
      ? `Required (e.g. ${Math.max(2, Math.round(mmsEst))} g)`
      : "Required (e.g. 20.0 g)";

    const loadStatus = evaluateLoadStatus(s2, freeFs);
    $("inp-ts-diam").classList.toggle("input-needed", freeDone && !s2.diamOk);
    if (isBox) {
      $("inp-ts-mass").classList.remove("input-needed");
      $("inp-ts-box").classList.toggle("input-needed", freeDone && !s2.paramOk);
      applyLoadPill($("inp-ts-mass"), $("mass-val-pill"), $("mass-val-txt"), $("mass-val-tip"), null);
      applyLoadPill($("inp-ts-box"), $("box-val-pill"), $("box-val-txt"), $("box-val-tip"), loadStatus);
      $("ts-method-hint").textContent = freeFs
        ? `Target sealed-box Fc above ${(freeFs * 1.25).toFixed(1)} Hz (25%+ shift from Fs=${freeFs.toFixed(1)} Hz).`
        : "Use an airtight enclosure whose net internal volume is accurately known.";
      $("btn-ts-run-second").textContent = "Run Sealed-Box Sweep";
      $("ts-step3-hint").textContent = s2.paramOk
        ? `Mount the driver airtight in your ${s2.box} L sealed test box, then run the second sweep.`
        : "Mount the driver airtight in your sealed test box, then run the second sweep.";
    } else {
      $("inp-ts-box").classList.remove("input-needed");
      $("inp-ts-mass").classList.toggle("input-needed", freeDone && !s2.paramOk);
      applyLoadPill($("inp-ts-box"), $("box-val-pill"), $("box-val-txt"), $("box-val-tip"), null);
      applyLoadPill($("inp-ts-mass"), $("mass-val-pill"), $("mass-val-txt"), $("mass-val-tip"), loadStatus);
      $("ts-method-hint").textContent = freeFs
        ? `Add enough non-magnetic mass to drop Fs (${freeFs.toFixed(1)} Hz) below ~${(freeFs * 0.78).toFixed(1)} Hz (20–30% drop).`
        : "Use enough non-magnetic mass (typically 10–40 g) to drop Fs by 20–30%.";
      $("btn-ts-run-second").textContent = "Run Added-Mass Sweep";
      $("ts-step3-hint").textContent = s2.paramOk
        ? `Attach ${s2.mass} g of mass evenly around the dust cap/cone (keep driver in free air), then run the second sweep.`
        : "Attach your added mass evenly around the dust cap/cone (keep driver in free air), then run the second sweep.";
    }

    // Progressive unlock
    $("fs-ts-step-2").disabled = !freeDone || Boolean(running);
    $("fs-ts-step-3").disabled = !freeDone || !s2.valid || Boolean(running);
    $("btn-ts-run-free").disabled = Boolean(running);
    $("sel-ts-free").disabled = Boolean(running);
    $("btn-ts-reset").disabled = Boolean(running);
    $("btn-calc-ts").disabled = !freeDone || Boolean(running);

    // Card classes & status badges
    const c1 = $("ts-step-1");
    const c2 = $("ts-step-2");
    const c3 = $("ts-step-3");
    c1.classList.toggle("running", running === "free");
    c1.classList.toggle("done", freeDone && running !== "free");
    c1.classList.toggle("active", !freeDone && !running);

    c2.classList.toggle("done", freeDone && s2.valid);
    c2.classList.toggle("active", freeDone && !s2.valid && !running);

    c3.classList.toggle("running", running === "second");
    c3.classList.toggle("done", secDone && s2.valid && running !== "second");
    c3.classList.toggle("active", freeDone && s2.valid && !secDone && !running);

    if (running === "free") {
      $("ts-status-1").textContent = "Sweeping…";
      $("ts-status-1").className = "badge warn";
    } else if (freeDone) {
      $("ts-status-1").textContent = freeFs ? `Fs = ${freeFs.toFixed(1)} Hz` : "Captured";
      $("ts-status-1").className = "badge ok";
    } else {
      $("ts-status-1").textContent = "Ready";
      $("ts-status-1").className = "badge";
    }

    if (!freeDone) {
      $("ts-status-2").textContent = "Complete Step 1 first";
      $("ts-status-2").className = "badge";
    } else if (s2.valid) {
      $("ts-status-2").textContent = "Configured";
      $("ts-status-2").className = "badge ok";
    } else {
      const missingMsg = !s2.diamOk && !s2.paramOk
        ? (isBox ? "Enter Dia & Box Vol" : "Enter Dia & Mass")
        : (!s2.diamOk ? "Enter Piston Dia (mm)" : (isBox ? "Enter Box Volume (L)" : "Enter Added Mass (g)"));
      $("ts-status-2").textContent = missingMsg;
      $("ts-status-2").className = "badge warn";
    }

    if (running === "second") {
      $("ts-status-3").textContent = "Sweeping…";
      $("ts-status-3").className = "badge warn";
    } else if (!freeDone || !s2.valid) {
      $("ts-status-3").textContent = !freeDone ? "Complete Step 1 first" : "Complete Step 2 first";
      $("ts-status-3").className = "badge";
    } else if (secDone) {
      const secFs = state.ts.lastResult?.second_fit?.fs_hz;
      $("ts-status-3").textContent = secFs ? `Fs2 = ${secFs.toFixed(1)} Hz` : "Captured";
      $("ts-status-3").className = "badge ok";
    } else {
      $("ts-status-3").textContent = "Ready";
      $("ts-status-3").className = "badge";
    }

    if (!restoringTsSession) {
      saveTsSession();
    }
  }

  function saveTsSession() {
    try {
      const payload = {
        driverName: $("inp-ts-driver").value,
        sweepMode: $("sel-ts-sweep-mode").value,
        datasheet: state.ts.datasheet,
        freeId: state.ts.freeId,
        secondId: state.ts.secondId,
        dmmRe: $("inp-ts-dmm-re").value,
        method: $("sel-ts-method").value,
        mass: $("inp-ts-mass").value,
        box: $("inp-ts-box").value,
        diam: $("inp-ts-diam").value,
        temp: $("inp-ts-temp").value,
      };
      localStorage.setItem(TS_STORAGE_KEY, JSON.stringify(payload));
    } catch {}
  }

  async function restoreTsSession() {
    let saved = null;
    try {
      const raw = localStorage.getItem(TS_STORAGE_KEY);
      if (raw) saved = JSON.parse(raw);
    } catch {}
    if (!saved) return;

    restoringTsSession = true;
    try {
      if (typeof saved.driverName === "string") $("inp-ts-driver").value = saved.driverName;
      if (saved.sweepMode) $("sel-ts-sweep-mode").value = saved.sweepMode;
      if (typeof saved.dmmRe === "string") $("inp-ts-dmm-re").value = saved.dmmRe;
      if (saved.method) $("sel-ts-method").value = saved.method;
      if (typeof saved.mass === "string") $("inp-ts-mass").value = saved.mass;
      if (typeof saved.box === "string") $("inp-ts-box").value = saved.box;
      if (typeof saved.diam === "string") $("inp-ts-diam").value = saved.diam;
      if (typeof saved.temp === "string" && saved.temp) $("inp-ts-temp").value = saved.temp;

      if (saved.datasheet && saved.datasheet.model) {
        state.ts.datasheet = saved.datasheet;
        const ds = saved.datasheet;
        const sdTxt = ds.sd_cm2 != null ? `Sd=${ds.sd_cm2.toFixed(1)} cm²` : "no Sd in spec";
        const mmsTxt = ds.mms_g != null ? `, Mms=${ds.mms_g.toFixed(1)} g` : "";
        $("ts-driver-meta").textContent = `Matched datasheet (${sdTxt}${mmsTxt})`;
        $("ts-driver-meta").classList.add("matched");
        $("btn-clear-driver").hidden = false;
      }

      if (saved.freeId && state.sweeps.some((s) => s.id === saved.freeId)) {
        state.ts.freeId = saved.freeId;
        $("sel-ts-free").value = saved.freeId;
      }
      if (saved.secondId && state.sweeps.some((s) => s.id === saved.secondId)) {
        state.ts.secondId = saved.secondId;
        $("sel-ts-second").value = saved.secondId;
      }
    } finally {
      restoringTsSession = false;
    }

    syncTsWorkflowUi();
    if (state.ts.freeId) {
      await runTsAnalysis(true);
    }
  }

  async function setLiveMode(mode, freqHz, driveLevel) {
    const dev = selectedDevices();
    await api("/api/live/mode", {
      method: "POST",
      body: JSON.stringify({
        mode,
        freq_hz: freqHz,
        drive_level: driveLevel,
        sample_rate: dev.sample_rate,
        input_device: dev.input_device,
        output_device: dev.output_device,
      }),
    });
    state.liveMode = mode;
    $("btn-toggle-monitor").setAttribute("aria-pressed", mode === "monitor" ? "true" : "false");
    $("btn-toggle-monitor").textContent = mode === "monitor" ? "Stop Level Monitor" : "Start Live Level Monitor (1 kHz)";
    $("btn-toggle-lcr").setAttribute("aria-pressed", mode === "lcr" ? "true" : "false");
    $("btn-toggle-lcr").textContent = mode === "lcr" ? "Stop Live LCR Meter" : "Start Live LCR Meter";
    $("btn-toggle-tone").setAttribute("aria-pressed", mode === "tone" ? "true" : "false");
    $("btn-toggle-tone").textContent = mode === "tone" ? "Stop Sine Tone" : "Start Sine Tone";
  }

  async function captureCalStep(step, statusId, cardId, btn) {
    const orig = btn.textContent;
    const calBtns = [
      $("btn-cap-open"),
      $("btn-cap-short"),
      $("btn-cap-load"),
      $("btn-finalize-cal"),
      $("btn-verify-cal"),
    ];
    calBtns.forEach((b) => { b.disabled = true; });
    btn.textContent = "Sweeping…";
    $(cardId).classList.remove("done");
    $(cardId).classList.add("running");
    $(statusId).textContent = "Starting calibration sweep…";
    $("cal-progress-wrap").hidden = false;
    $("cal-progress").value = 2;
    $("cal-progress-txt").textContent = "Starting…";
    try {
      const dev = selectedDevices();
      const res = await api("/api/calibration/step", {
        method: "POST",
        body: JSON.stringify({ step, ...dev }),
      });
      updateMeters(res.levels);
      $(statusId).textContent = `Captured (${res.points} pts, SNR ${res.mean_snr_db.toFixed(0)} dB, L ${res.levels.left_peak_dbfs.toFixed(1)} / R ${res.levels.right_peak_dbfs.toFixed(1)} dBFS)`;
      $(cardId).classList.add("done");
      announce(`Captured ${step} calibration step`);
    } catch (err) {
      $(statusId).textContent = `Error: ${err.message}`;
      $(cardId).classList.remove("done");
      alert(err.message);
    } finally {
      $(cardId).classList.remove("running");
      $("cal-progress-wrap").hidden = true;
      calBtns.forEach((b) => { b.disabled = false; });
      btn.textContent = orig;
    }
  }

  function fmtSpecDelta(measured, spec, unit, digits = 2) {
    if (spec == null || !isFinite(spec) || spec === 0) return "—";
    const pct = ((measured - spec) / spec) * 100;
    const sign = pct >= 0 ? "+" : "";
    return `${spec.toFixed(digits)} ${unit} (${sign}${pct.toFixed(1)}%)`;
  }

  function buildTsRows(res) {
    const f = res.free_air;
    const ds = state.ts.datasheet;
    const rows = [
      { section: "Free-Air Parameters" },
      ["Re", `${f.re_ohm.toFixed(3)} Ω`, fmtSpecDelta(f.re_ohm, ds?.re_ohm, "Ω", 2), "DC voice-coil resistance"],
      ["Fs", `${f.fs_hz.toFixed(2)} Hz`, fmtSpecDelta(f.fs_hz, ds?.fs_hz, "Hz", 1), "Free-air resonant frequency"],
      ["Zmax", `${f.z_max_ohm.toFixed(2)} Ω`, "—", "Peak impedance at Fs"],
      ["Qms", `${f.qms.toFixed(3)}`, fmtSpecDelta(f.qms, ds?.qms, "", 2), "Mechanical Q factor"],
      ["Qes", `${f.qes.toFixed(3)}`, fmtSpecDelta(f.qes, ds?.qes, "", 2), "Electrical Q factor"],
      ["Qts", `${f.qts.toFixed(3)}`, fmtSpecDelta(f.qts, ds?.qts, "", 2), "Total Q factor"],
      ["Le (1 kHz)", `${f.le_1khz_mh.toFixed(3)} mH`, fmtSpecDelta(f.le_1khz_mh, ds?.le_mh, "mH", 2), "Voice coil inductance @ 1 kHz"],
      ["Le (10 kHz)", `${f.le_10khz_mh.toFixed(3)} mH`, "—", `Leach β = ${f.leach_beta.toFixed(3)}`],
      ["f1 / f2", `${f.f1_hz.toFixed(1)} / ${f.f2_hz.toFixed(1)} Hz`, "—", "Classical geometric-mean half-power bounds"],
    ];

    if (res.full) {
      const full = res.full;
      const ebpHint = full.ebp_hz < 50 ? "Sealed / acoustic suspension favored"
        : full.ebp_hz > 90 ? "Vented / bass-reflex favored"
        : "Suitable for sealed or vented";
      rows.push(
        { section: `Full Electro-Mechanical (${full.method})` },
        ["Sd", `${full.sd_cm2.toFixed(1)} cm²`, ds?.sd_cm2 != null ? `${ds.sd_cm2.toFixed(1)} cm²` : "—", "Effective piston area"],
        ["Vas", `${full.vas_liters.toFixed(2)} L`, fmtSpecDelta(full.vas_liters, ds?.vas_liters, "L", 2), "Equivalent compliance volume"],
        ["Mms", `${full.mms_g.toFixed(2)} g`, fmtSpecDelta(full.mms_g, ds?.mms_g, "g", 2), "Moving mass incl. air load"],
        ["Cms", `${full.cms_mm_per_n.toFixed(3)} mm/N`, fmtSpecDelta(full.cms_mm_per_n, ds?.cms_mm_per_n, "mm/N", 3), "Suspension compliance"],
        ["Rms", `${full.rms_kg_per_s.toFixed(3)} kg/s`, "—", "Mechanical resistance"],
        ["Bl", `${full.bl_tm.toFixed(3)} T·m`, fmtSpecDelta(full.bl_tm, ds?.bl_tm, "T·m", 2), "Motor force factor"],
        ["η0", `${full.eta0_percent.toFixed(3)} %`, "—", "Reference efficiency"],
        ["SPL (1W / 1m)", `${full.spl_1w_1m_db.toFixed(1)} dB`, ds?.sensitivity_db_1w_1m != null ? `${ds.sensitivity_db_1w_1m.toFixed(1)} dB` : "—", "Half-space sensitivity (1 W)"],
        ["SPL (2.83V / 1m)", `${full.spl_2v83_1m_db.toFixed(1)} dB`, ds?.sensitivity_db_2_83v_1m != null ? `${ds.sensitivity_db_2_83v_1m.toFixed(1)} dB` : "—", "Half-space sensitivity (2.83 Vrms)"],
        ["EBP (Fs/Qes)", `${full.ebp_hz.toFixed(1)} Hz`, "—", ebpHint]
      );
    }
    return rows;
  }

  function renderTsTable(res) {
    const rows = buildTsRows(res);
    const tbody = $("ts-tbody");
    tbody.innerHTML = "";
    rows.forEach((item) => {
      const tr = document.createElement("tr");
      if (item.section) {
        tr.className = "ts-section-row";
        const th = document.createElement("th");
        th.colSpan = 4;
        th.scope = "colgroup";
        th.textContent = item.section;
        tr.append(th);
      } else {
        const [param, meas, spec, note] = item;
        const th = document.createElement("th");
        th.scope = "row";
        th.textContent = param;
        const td1 = document.createElement("td");
        td1.textContent = meas;
        const td2 = document.createElement("td");
        td2.textContent = spec;
        const td3 = document.createElement("td");
        td3.textContent = note;
        tr.append(th, td1, td2, td3);
      }
      tbody.append(tr);
    });
  }

  function buildTsTextReport(res) {
    const driverName = $("inp-ts-driver").value.trim() || "Unnamed Driver";
    const lines = [
      `WT3 Reborn — Thiele-Small Parameters Report`,
      `Driver: ${driverName}`,
      `Date:   ${new Date().toISOString()}`,
      `Fit:    R² = ${res.r_squared.toFixed(4)}, RMSE = ${res.rmse_ohm.toFixed(3)} Ω`,
    ];
    if (res.second_fit) {
      const pct = ((res.second_fit.fs_hz - res.free_air.fs_hz) / res.free_air.fs_hz) * 100;
      lines.push(`Shift:  Fs ${res.free_air.fs_hz.toFixed(2)} -> ${res.second_fit.fs_hz.toFixed(2)} Hz (${pct.toFixed(1)}%)`);
    }
    lines.push("");
    for (const item of buildTsRows(res)) {
      if (item.section) {
        lines.push(`=== ${item.section} ===`);
      } else {
        const [p, m, d, n] = item;
        const dsPart = d && d !== "—" ? `  [Spec: ${d}]` : "";
        lines.push(`${p.padEnd(16)} ${m.padEnd(16)}${dsPart}  (${n})`);
      }
    }
    if (res.warnings.length) {
      lines.push("", "Warnings:");
      res.warnings.forEach((w) => lines.push(`- ${w}`));
    }
    return lines.join("\n");
  }

  let driverSearchTimer = null;

  async function refreshDriverDbStatus() {
    try {
      const st = await api("/api/drivers/status");
      $("btn-sync-drivers").textContent = `Sync DB (${st.count})`;
    } catch {}
  }

  function closeDriverDropdown() {
    $("ts-driver-list").hidden = true;
    $("inp-ts-driver").setAttribute("aria-expanded", "false");
    state.ts.driverActiveIdx = -1;
  }

  function selectDriverSpec(hit) {
    state.ts.datasheet = hit;
    $("inp-ts-driver").value = `${hit.manufacturer} ${hit.model}`;
    if (hit.piston_diameter_mm != null && hit.piston_diameter_mm >= 10) {
      $("inp-ts-diam").value = hit.piston_diameter_mm.toFixed(1);
    }
    const sdTxt = hit.sd_cm2 != null ? `Sd=${hit.sd_cm2.toFixed(1)} cm²` : "no Sd in spec";
    const mmsTxt = hit.mms_g != null ? `, Mms=${hit.mms_g.toFixed(1)} g` : "";
    $("ts-driver-meta").textContent = `Matched datasheet (${sdTxt}${mmsTxt})`;
    $("ts-driver-meta").classList.add("matched");
    $("btn-clear-driver").hidden = false;
    closeDriverDropdown();
    syncTsWorkflowUi();
    if (state.ts.freeId) runTsAnalysis(true);
  }

  function clearDriverMatch(keepInput = true) {
    state.ts.datasheet = null;
    if (!keepInput) $("inp-ts-driver").value = "";
    $("ts-driver-meta").textContent = "Custom driver (enter geometry manually in Step 2)";
    $("ts-driver-meta").classList.remove("matched");
    $("btn-clear-driver").hidden = true;
    syncTsWorkflowUi();
    if (state.ts.freeId && state.ts.lastResult) renderTsTable(state.ts.lastResult);
  }

  function renderDriverDropdown(hits) {
    const ul = $("ts-driver-list");
    ul.innerHTML = "";
    state.ts.driverHits = hits;
    state.ts.driverActiveIdx = -1;
    if (!hits.length) {
      closeDriverDropdown();
      return;
    }
    hits.forEach((h, idx) => {
      const li = document.createElement("li");
      li.className = "combo-item";
      li.role = "option";
      li.id = `ts-drv-opt-${idx}`;
      li.setAttribute("aria-selected", "false");
      const nameSpan = document.createElement("span");
      const imp = h.impedance_nominal_ohm ? ` (${h.impedance_nominal_ohm}Ω)` : "";
      nameSpan.textContent = `${h.manufacturer} ${h.model}${imp}`;
      const metaSpan = document.createElement("span");
      metaSpan.className = "combo-item-meta";
      const parts = [];
      if (h.sd_cm2 != null) parts.push(`Sd ${h.sd_cm2.toFixed(0)}cm²`);
      if (h.fs_hz != null) parts.push(`Fs ${h.fs_hz.toFixed(0)}Hz`);
      metaSpan.textContent = parts.join(" • ") || (h.driver_kind || "");
      li.append(nameSpan, metaSpan);
      li.addEventListener("mousedown", (e) => {
        e.preventDefault();
        selectDriverSpec(h);
      });
      ul.append(li);
    });
    ul.hidden = false;
    $("inp-ts-driver").setAttribute("aria-expanded", "true");
  }

  async function runTsAnalysis(quiet = false) {
    const freeId = state.ts.freeId;
    if (!freeId) return;
    const s2 = step2Validation();
    const useSecond = Boolean(state.ts.secondId && s2.valid);

    const payload = {
      free_air_sweep_id: freeId,
      dmm_re_ohm: $("inp-ts-dmm-re").value ? Number($("inp-ts-dmm-re").value) : null,
      piston_diameter_mm: s2.diamOk ? s2.diam : null,
      sd_cm2: null,
      air_temp_c: Number($("inp-ts-temp").value) || 22,
      second_sweep_id: useSecond ? state.ts.secondId : null,
      method: useSecond ? s2.method : null,
      added_mass_g: useSecond && s2.method === "added_mass" ? s2.mass : null,
      box_volume_l: useSecond && s2.method === "sealed_box" ? s2.box : null,
    };

    try {
      const res = await api("/api/ts/analyze", { method: "POST", body: JSON.stringify(payload) });
      state.ts.lastResult = res;
      $("ts-r2-badge").textContent = `Fit R² = ${res.r_squared.toFixed(4)} (RMSE ${res.rmse_ohm.toFixed(2)} Ω)`;
      $("ts-r2-badge").className = res.r_squared >= 0.98 ? "badge ok" : "badge warn";

      if (res.second_fit) {
        const fs1 = res.free_air.fs_hz;
        const fs2 = res.second_fit.fs_hz;
        const pct = ((fs2 - fs1) / fs1) * 100;
        $("ts-shift-badge").hidden = false;
        $("ts-shift-badge").textContent = `Fs: ${fs1.toFixed(1)} → ${fs2.toFixed(1)} Hz (${pct >= 0 ? "+" : ""}${pct.toFixed(1)}%)`;
      } else {
        $("ts-shift-badge").hidden = true;
      }

      const warnBox = $("ts-warnings");
      if (res.warnings.length) {
        warnBox.hidden = false;
        warnBox.innerHTML = res.warnings.map((w) => `<div>• ${w}</div>`).join("");
      } else {
        warnBox.hidden = true;
      }

      renderTsTable(res);
      redrawTsPlot();
      $("btn-export-ts").disabled = false;
      $("btn-export-ts-csv").disabled = false;
      $("btn-export-ts-txt").disabled = false;
      $("btn-copy-ts").disabled = false;
      syncTsWorkflowUi();
      announce("Thiele-Small parameters calculated");
    } catch (err) {
      if (!quiet) alert(err.message);
      else {
        const warnBox = $("ts-warnings");
        warnBox.hidden = false;
        warnBox.textContent = err.message;
      }
    }
  }

  async function runInlineTsSweep(which) {
    const isFree = which === "free";
    const progWrap = $(isFree ? "ts-prog-1-wrap" : "ts-prog-3-wrap");
    const progEl = $(isFree ? "ts-prog-1" : "ts-prog-3");
    const progTxt = $(isFree ? "ts-prog-1-txt" : "ts-prog-3-txt");

    state.ts.activeRun = which;
    progWrap.hidden = false;
    progEl.value = 3;
    progTxt.textContent = "Starting…";
    syncTsWorkflowUi();

    try {
      const dev = selectedDevices();
      const driver = $("inp-ts-driver").value.trim() || "Driver";
      const suffix = isFree
        ? "Free Air"
        : ($("sel-ts-method").value === "sealed_box" ? "Sealed Box" : "Added Mass");

      const body = {
        name: `${driver} — ${suffix}`,
        mode: $("sel-ts-sweep-mode").value,
        f_start: 5,
        f_stop: 20000,
        points_per_octave: 24,
        ...dev,
      };
      const sweep = await api("/api/sweep", { method: "POST", body: JSON.stringify(body) });
      updateMeters(sweep.levels);

      if (isFree) {
        state.ts.freeId = sweep.id;
        state.ts.secondId = null;
        state.ts.lastResult = null;
      } else {
        state.ts.secondId = sweep.id;
      }
      state.ts.activeRun = null;
      await refreshSweeps();
      await runTsAnalysis(false);
    } catch (err) {
      state.ts.activeRun = null;
      syncTsWorkflowUi();
      alert(err.message);
    } finally {
      state.ts.activeRun = null;
      progWrap.hidden = true;
      syncTsWorkflowUi();
    }
  }

  function resetTsSession() {
    state.ts.freeId = null;
    state.ts.secondId = null;
    state.ts.lastResult = null;
    state.ts.activeRun = null;
    clearDriverMatch(false);
    $("sel-ts-free").value = "";
    $("sel-ts-second").value = "";
    $("inp-ts-dmm-re").value = "";
    $("inp-ts-mass").value = "";
    $("inp-ts-box").value = "";
    $("inp-ts-diam").value = "";
    $("ts-r2-badge").textContent = "Not calculated";
    $("ts-r2-badge").className = "badge";
    $("ts-shift-badge").hidden = true;
    $("ts-warnings").hidden = true;
    $("ts-chart").innerHTML = "";
    $("ts-tbody").innerHTML = `<tr><th scope="row">Status</th><td>—</td><td>—</td><td>Complete Step 1 (Run Free-Air Sweep) to begin</td></tr>`;
    $("btn-export-ts").disabled = true;
    $("btn-export-ts-csv").disabled = true;
    $("btn-export-ts-txt").disabled = true;
    $("btn-copy-ts").disabled = true;
    try { localStorage.removeItem(TS_STORAGE_KEY); } catch {}
    syncTsWorkflowUi();
    announce("Thiele-Small session reset");
  }

  function wireEvents() {
    $("rng-drive").addEventListener("input", (e) => {
      $("lbl-drive").textContent = `${Math.round(Number(e.target.value) * 100)}%`;
    });
    $("rng-tone-drive").addEventListener("input", (e) => {
      $("lbl-tone-drive").textContent = `${Math.round(Number(e.target.value) * 100)}%`;
    });

    $("btn-refresh-devs").addEventListener("click", refreshDevices);
    $("btn-toggle-monitor").addEventListener("click", async () => {
      try {
        if (state.liveMode === "monitor") await setLiveMode("off", 1000, 0.5);
        else await setLiveMode("monitor", 1000, selectedDevices().drive_level);
      } catch (e) { alert(e.message); }
    });

    $("btn-cap-open").addEventListener("click", (e) => captureCalStep("open", "status-open", "step-open", e.target));
    $("btn-cap-short").addEventListener("click", (e) => captureCalStep("short", "status-short", "step-short", e.target));
    $("btn-cap-load").addEventListener("click", (e) => captureCalStep("load", "status-load", "step-load", e.target));

    $("btn-finalize-cal").addEventListener("click", async () => {
      try {
        const rCal = Number($("inp-rcal").value) || 1000.0;
        await api("/api/calibration/finalize", {
          method: "POST",
          body: JSON.stringify({ r_cal_ohm: rCal }),
        });
        await refreshStatus();
        announce("Calibration computed and saved");
      } catch (e) { alert(e.message); }
    });

    $("btn-verify-cal").addEventListener("click", async () => {
      try {
        const dev = selectedDevices();
        const r = await api("/api/calibration/verify", {
          method: "POST",
          body: JSON.stringify({ freq_hz: 1000, ...dev }),
        });
        updateMeters(r.levels);
        const [main, sub] = fmtLcrValue(r);
        $("cal-summary").textContent = `1 kHz Verify → ${main} (${sub}) | |Z|=${r.z_mag_ohm.toFixed(2)} Ω, Phase=${r.phase_deg.toFixed(2)}°, SNR=${r.snr_db.toFixed(1)} dB`;
      } catch (e) { alert(e.message); }
    });

    $("btn-run-sweep").addEventListener("click", async (e) => {
      const btn = e.target;
      btn.disabled = true;
      $("sweep-progress-wrap").hidden = false;
      $("sweep-progress").value = 5;
      $("sweep-progress-txt").textContent = "Starting…";
      try {
        const dev = selectedDevices();
        const body = {
          name: $("inp-sweep-name").value.trim() || null,
          mode: $("sel-sweep-mode").value,
          f_start: Number($("inp-fstart").value) || 5,
          f_stop: Number($("inp-fstop").value) || 20000,
          points_per_octave: Number($("sel-ppo").value) || 24,
          ...dev,
        };
        const sweep = await api("/api/sweep", { method: "POST", body: JSON.stringify(body) });
        updateMeters(sweep.levels);
        $("inp-sweep-name").value = "";
        await refreshSweeps();
        announce(`Completed sweep ${sweep.name}`);
      } catch (err) {
        alert(err.message);
      } finally {
        btn.disabled = false;
        $("sweep-progress-wrap").hidden = true;
      }
    });

    $("chk-log-y").addEventListener("change", redrawBode);
    $("chk-show-phase").addEventListener("change", redrawBode);
    $("btn-reset-zoom").addEventListener("click", redrawBode);
    $("btn-export-png").addEventListener("click", () => {
      const canvas = $("bode-chart").querySelector("canvas");
      if (!canvas) return;
      const out = document.createElement("canvas");
      out.width = canvas.width;
      out.height = canvas.height;
      const ctx = out.getContext("2d");
      ctx.fillStyle = "#0d1117";
      ctx.fillRect(0, 0, out.width, out.height);
      ctx.drawImage(canvas, 0, 0);
      const a = document.createElement("a");
      a.download = "wt3-impedance.png";
      a.href = out.toDataURL("image/png");
      a.click();
    });

    $("inp-ts-driver").addEventListener("input", (e) => {
      if (state.ts.datasheet) clearDriverMatch(true);
      saveTsSession();
      const q = e.target.value.trim();
      clearTimeout(driverSearchTimer);
      if (q.length < 2) {
        closeDriverDropdown();
        return;
      }
      driverSearchTimer = setTimeout(async () => {
        try {
          const hits = await api(`/api/drivers/search?q=${encodeURIComponent(q)}&limit=12`);
          renderDriverDropdown(hits);
        } catch {}
      }, 120);
    });

    $("inp-ts-driver").addEventListener("keydown", (e) => {
      const ul = $("ts-driver-list");
      const hits = state.ts.driverHits;
      if (ul.hidden || !hits.length) return;
      if (e.key === "ArrowDown") {
        e.preventDefault();
        state.ts.driverActiveIdx = (state.ts.driverActiveIdx + 1) % hits.length;
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        state.ts.driverActiveIdx = (state.ts.driverActiveIdx - 1 + hits.length) % hits.length;
      } else if (e.key === "Enter" && state.ts.driverActiveIdx >= 0) {
        e.preventDefault();
        selectDriverSpec(hits[state.ts.driverActiveIdx]);
        return;
      } else if (e.key === "Escape") {
        closeDriverDropdown();
        return;
      } else {
        return;
      }
      Array.from(ul.children).forEach((el, i) => {
        el.setAttribute("aria-selected", i === state.ts.driverActiveIdx ? "true" : "false");
        if (i === state.ts.driverActiveIdx) el.scrollIntoView({ block: "nearest" });
      });
    });

    $("inp-ts-driver").addEventListener("blur", () => {
      setTimeout(closeDriverDropdown, 150);
    });

    $("btn-clear-driver").addEventListener("click", () => clearDriverMatch(true));

    $("btn-sync-drivers").addEventListener("click", async (e) => {
      const btn = e.target;
      btn.disabled = true;
      btn.textContent = "Syncing…";
      try {
        const res = await api("/api/drivers/sync", { method: "POST" });
        btn.textContent = `Sync DB (${res.count})`;
        announce(`Synced ${res.count} speaker drivers`);
      } catch (err) {
        alert(err.message);
        await refreshDriverDbStatus();
      } finally {
        btn.disabled = false;
      }
    });

    $("sel-ts-sweep-mode").addEventListener("change", saveTsSession);
    $("btn-ts-reset").addEventListener("click", resetTsSession);
    $("btn-ts-run-free").addEventListener("click", () => runInlineTsSweep("free"));
    $("btn-ts-run-second").addEventListener("click", () => runInlineTsSweep("second"));

    $("sel-ts-free").addEventListener("change", async (e) => {
      state.ts.freeId = e.target.value || null;
      if (!state.ts.freeId) {
        resetTsSession();
      } else {
        syncTsWorkflowUi();
        await runTsAnalysis(true);
      }
    });

    $("sel-ts-second").addEventListener("change", async (e) => {
      state.ts.secondId = e.target.value || null;
      syncTsWorkflowUi();
      if (state.ts.freeId) await runTsAnalysis(true);
    });

    $("sel-ts-method").addEventListener("change", () => {
      syncTsWorkflowUi();
      if (state.ts.freeId && state.ts.secondId) runTsAnalysis(true);
    });

    ["inp-ts-mass", "inp-ts-box", "inp-ts-diam", "inp-ts-temp", "inp-ts-dmm-re"].forEach((id) => {
      $(id).addEventListener("input", () => {
        syncTsWorkflowUi();
      });
      $(id).addEventListener("change", () => {
        syncTsWorkflowUi();
        if (state.ts.freeId) runTsAnalysis(true);
      });
    });

    $("btn-calc-ts").addEventListener("click", async (e) => {
      const btn = e.target;
      const orig = btn.textContent;
      btn.disabled = true;
      btn.textContent = "Calculating…";
      try {
        await runTsAnalysis(false);
        btn.textContent = "Updated ✓";
        setTimeout(() => {
          btn.textContent = orig;
          syncTsWorkflowUi();
        }, 1200);
      } catch {
        btn.textContent = orig;
        syncTsWorkflowUi();
      }
    });

    const tsSlug = () => ($("inp-ts-driver").value.trim() || "wt3-driver")
      .toLowerCase().replace(/[^a-z0-9_-]+/g, "-").replace(/^-|-$/g, "");

    $("btn-export-ts-txt").addEventListener("click", () => {
      if (!state.ts.lastResult) return;
      const txt = buildTsTextReport(state.ts.lastResult);
      const blob = new Blob([txt], { type: "text/plain;charset=utf-8" });
      const a = document.createElement("a");
      a.download = `${tsSlug()}-ts-report.txt`;
      a.href = URL.createObjectURL(blob);
      a.click();
    });

    $("btn-export-ts").addEventListener("click", () => {
      if (!state.ts.lastResult) return;
      const payload = {
        driver: $("inp-ts-driver").value.trim() || null,
        datasheet: state.ts.datasheet,
        analysis: state.ts.lastResult,
      };
      const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
      const a = document.createElement("a");
      a.download = `${tsSlug()}-ts-parameters.json`;
      a.href = URL.createObjectURL(blob);
      a.click();
    });

    $("btn-export-ts-csv").addEventListener("click", () => {
      if (!state.ts.lastResult) return;
      const rows = buildTsRows(state.ts.lastResult).filter((r) => !r.section);
      const csv = ["parameter,measured,datasheet,notes", ...rows.map(([p, m, d, n]) => `"${p}","${m}","${d}","${n}"`)].join("\n");
      const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
      const a = document.createElement("a");
      a.download = `${tsSlug()}-ts-parameters.csv`;
      a.href = URL.createObjectURL(blob);
      a.click();
    });

    $("btn-copy-ts").addEventListener("click", async (e) => {
      if (!state.ts.lastResult) return;
      const btn = e.target;
      try {
        await navigator.clipboard.writeText(buildTsTextReport(state.ts.lastResult));
        const orig = btn.textContent;
        btn.textContent = "Copied!";
        setTimeout(() => { btn.textContent = orig; }, 1400);
      } catch {
        alert("Clipboard copy unavailable in this browser context — use Export TXT instead.");
      }
    });

    $("btn-toggle-lcr").addEventListener("click", async () => {
      try {
        if (state.liveMode === "lcr") {
          await setLiveMode("off", 1000, 0.5);
        } else {
          const f = Number($("sel-lcr-freq").value) || 1000;
          await setLiveMode("lcr", f, selectedDevices().drive_level);
        }
      } catch (e) { alert(e.message); }
    });
    $("sel-lcr-freq").addEventListener("change", async () => {
      if (state.liveMode === "lcr") {
        await setLiveMode("lcr", Number($("sel-lcr-freq").value) || 1000, selectedDevices().drive_level);
      }
    });

    document.querySelectorAll("[data-preset-freq]").forEach((btn) => {
      btn.addEventListener("click", async () => {
        $("inp-tone-freq").value = btn.dataset.presetFreq;
        if (state.liveMode === "tone") {
          await setLiveMode("tone", Number(btn.dataset.presetFreq), Number($("rng-tone-drive").value));
        }
      });
    });

    $("btn-toggle-tone").addEventListener("click", async () => {
      try {
        if (state.liveMode === "tone") {
          await setLiveMode("off", 60, 0.3);
        } else {
          await setLiveMode("tone", Number($("inp-tone-freq").value) || 60, Number($("rng-tone-drive").value) || 0.3);
        }
      } catch (e) { alert(e.message); }
    });

    window.addEventListener("resize", () => {
      redrawBode();
      if (!$("panel-ts").hidden && state.ts.lastResult) redrawTsPlot();
    });
  }

  async function init() {
    const tabCtrl = initTabs();
    wireEvents();
    connectWs();
    await refreshDevices();
    await refreshStatus();
    await refreshSweeps();
    await refreshDriverDbStatus();
    await restoreTsSession();
    tabCtrl.restoreActiveTab();
  }

  init().catch((err) => console.error(err));
})();
