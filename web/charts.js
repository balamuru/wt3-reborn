window.WT3Charts = (() => {
  const PALETTE = [
    "#38bdf8",
    "#34d399",
    "#fbbf24",
    "#f472b6",
    "#a78bfa",
    "#fb923c",
    "#2dd4bf",
    "#e879f9"
  ];

  function fmtFreq(v) {
    if (v == null || !isFinite(v)) return "";
    if (v >= 1000) return (v / 1000).toFixed(v >= 10000 ? 0 : 1) + " k";
    return Math.round(v) + "";
  }

  function interpSeries(srcX, srcY, gridX) {
    const out = new Array(gridX.length).fill(null);
    if (!srcX.length) return out;
    let j = 0;
    for (let i = 0; i < gridX.length; i++) {
      const x = gridX[i];
      if (x < srcX[0] || x > srcX[srcX.length - 1]) continue;
      while (j < srcX.length - 2 && srcX[j + 1] < x) j++;
      const x0 = srcX[j], x1 = srcX[j + 1] ?? x0;
      const y0 = srcY[j], y1 = srcY[j + 1] ?? y0;
      if (x1 <= x0) {
        out[i] = y0;
      } else {
        const t = (Math.log(x) - Math.log(x0)) / (Math.log(x1) - Math.log(x0));
        out[i] = y0 + t * (y1 - y0);
      }
    }
    return out;
  }

  function renderBode(hostEl, traces, opts) {
    hostEl.innerHTML = "";
    const visible = traces.filter((t) => t.visible);
    if (!visible.length) {
      hostEl.innerHTML = `<div style="padding:2rem;color:#9aa7b8;text-align:center;">Run a sweep or toggle a trace to view the impedance plot.</div>`;
      return null;
    }

    const base = visible[0].sweep;
    const xGrid = base.freqs.slice();
    const series = [{}];
    const data = [xGrid];

    visible.forEach((entry, idx) => {
      const sw = entry.sweep;
      const color = entry.color || PALETTE[idx % PALETTE.length];
      const magVals = sw.freqs.length === xGrid.length && sw.freqs[0] === xGrid[0]
        ? sw.z_mag
        : interpSeries(sw.freqs, sw.z_mag, xGrid);

      series.push({
        label: `${sw.name} |Z|`,
        scale: "z",
        stroke: color,
        width: 2,
      });
      data.push(magVals);

      if (opts.showPhase) {
        const phVals = sw.freqs.length === xGrid.length && sw.freqs[0] === xGrid[0]
          ? sw.phase_deg
          : interpSeries(sw.freqs, sw.phase_deg, xGrid);
        series.push({
          label: `${sw.name} θ`,
          scale: "phase",
          stroke: color,
          width: 1.3,
          dash: [5, 4],
        });
        data.push(phVals);
      }
    });

    const width = Math.max(hostEl.clientWidth || 720, 320);
    const height = Math.max(hostEl.clientHeight || 460, 360);

    const u = new uPlot(
      {
        width,
        height,
        scales: {
          x: { time: false, distr: 3 },
          z: { distr: opts.logY ? 3 : 1 },
          phase: { auto: false, range: [-95, 95] },
        },
        axes: [
          {
            stroke: "#9aa7b8",
            grid: { stroke: "#232c3a" },
            ticks: { stroke: "#2b3545" },
            values: (_u, vals) => vals.map(fmtFreq),
          },
          {
            scale: "z",
            stroke: "#38bdf8",
            grid: { stroke: "#232c3a" },
            ticks: { stroke: "#2b3545" },
            values: (_u, vals) => vals.map((v) => (v == null ? "" : v >= 100 ? v.toFixed(0) + "Ω" : v.toFixed(1) + "Ω")),
          },
          {
            scale: "phase",
            side: 1,
            show: opts.showPhase,
            stroke: "#9aa7b8",
            grid: { show: false },
            ticks: { stroke: "#2b3545" },
            splits: [-90, -45, 0, 45, 90],
            values: (_u, vals) => vals.map((v) => v + "°"),
          },
        ],
        series,
        hooks: {
          setCursor: [
            (plot) => {
              if (!opts.onCursor) return;
              const idx = plot.cursor.idx;
              if (idx == null || idx < 0 || idx >= base.freqs.length) {
                opts.onCursor(null);
                return;
              }
              opts.onCursor({
                freq: base.freqs[idx],
                z_mag: base.z_mag[idx],
                phase: base.phase_deg[idx],
                z_real: base.z_real[idx],
                z_imag: base.z_imag[idx],
                name: base.name,
              });
            },
          ],
        },
      },
      data,
      hostEl
    );
    return u;
  }

  function renderTsFit(hostEl, freeSweep, tsRes, secondSweep = null) {
    hostEl.innerHTML = "";
    if (!freeSweep || !tsRes) return null;
    const width = Math.max(hostEl.clientWidth || 640, 300);
    const height = 260;

    const freqs = tsRes.model_freqs;
    const series = [
      {},
      { label: "Free-Air |Z|", scale: "z", stroke: "#38bdf8", width: 2 },
      { label: "Leach+RLC Fit", scale: "z", stroke: "#fbbf24", width: 2, dash: [6, 4] },
    ];
    const data = [
      freqs,
      freeSweep.z_mag.slice(0, freqs.length),
      tsRes.model_z_mag,
    ];

    if (secondSweep) {
      const secMag = secondSweep.freqs.length === freqs.length && secondSweep.freqs[0] === freqs[0]
        ? secondSweep.z_mag
        : interpSeries(secondSweep.freqs, secondSweep.z_mag, freqs);
      series.push({
        label: "2nd Sweep |Z|",
        scale: "z",
        stroke: "#34d399",
        width: 2,
      });
      data.push(secMag);
    }

    return new uPlot(
      {
        width,
        height,
        scales: {
          x: { time: false, distr: 3 },
          z: { distr: 3 },
        },
        axes: [
          {
            stroke: "#9aa7b8",
            grid: { stroke: "#232c3a" },
            values: (_u, vals) => vals.map(fmtFreq),
          },
          {
            scale: "z",
            stroke: "#38bdf8",
            grid: { stroke: "#232c3a" },
            values: (_u, vals) => vals.map((v) => (v == null ? "" : v.toFixed(1) + "Ω")),
          },
        ],
        series,
      },
      data,
      hostEl
    );
  }

  return { PALETTE, renderBode, renderTsFit };
})();
