use crate::dsp::{align_with_pilot, compute_levels, frame_with_pilot};
use crate::models::{AudioDeviceInfo, ChannelLevels, LiveModeConfig, LiveModeKind};
use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, SampleRate, Stream, StreamConfig};
use std::collections::{HashMap, VecDeque};
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tracing::{debug, warn};

#[derive(Debug, Clone)]
pub struct PlayRecResult {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub levels: ChannelLevels,
    pub sample_rate: u32,
}

#[derive(Debug, Clone)]
pub struct LiveFrame {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub levels: ChannelLevels,
    pub config: LiveModeConfig,
}

pub type ProgressCallback = Arc<dyn Fn(f64, usize, ChannelLevels) + Send + Sync>;

pub trait AudioBackend: Send + Sync {
    fn list_devices(&self) -> Result<Vec<AudioDeviceInfo>>;
    fn play_and_record(
        &self,
        payload: &[f32],
        sample_rate: u32,
        drive_level: f64,
        input_device: Option<&str>,
        output_device: Option<&str>,
    ) -> Result<PlayRecResult>;
    fn play_and_record_with_progress(
        &self,
        payload: &[f32],
        sample_rate: u32,
        drive_level: f64,
        input_device: Option<&str>,
        output_device: Option<&str>,
        _on_progress: Option<ProgressCallback>,
    ) -> Result<PlayRecResult> {
        self.play_and_record(payload, sample_rate, drive_level, input_device, output_device)
    }
    fn set_live_mode(&self, config: LiveModeConfig) -> Result<()>;
    fn subscribe_live_frames(&self) -> broadcast::Receiver<LiveFrame>;
}

enum WorkerCmd {
    ListDevices(mpsc::Sender<Result<Vec<AudioDeviceInfo>>>),
    PlayAndRecord {
        payload: Vec<f32>,
        sample_rate: u32,
        drive_level: f64,
        input_device: Option<String>,
        output_device: Option<String>,
        on_progress: Option<ProgressCallback>,
        reply: mpsc::Sender<Result<PlayRecResult>>,
    },
    SetLiveMode {
        config: LiveModeConfig,
        reply: mpsc::Sender<Result<()>>,
    },
}

pub struct CpalAudioEngine {
    tx: mpsc::Sender<WorkerCmd>,
    live_tx: broadcast::Sender<LiveFrame>,
}

impl CpalAudioEngine {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let (live_tx, _) = broadcast::channel::<LiveFrame>(32);
        let live_tx_worker = live_tx.clone();

        thread::Builder::new()
            .name("wt3-audio-worker".to_string())
            .spawn(move || audio_worker_loop(rx, live_tx_worker))
            .expect("Failed to spawn audio worker thread");

        Self { tx, live_tx }
    }
}

impl Default for CpalAudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioBackend for CpalAudioEngine {
    fn list_devices(&self) -> Result<Vec<AudioDeviceInfo>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::ListDevices(reply_tx))
            .map_err(|_| anyhow!("Audio worker thread stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow!("Audio worker dropped reply"))?
    }

    fn play_and_record(
        &self,
        payload: &[f32],
        sample_rate: u32,
        drive_level: f64,
        input_device: Option<&str>,
        output_device: Option<&str>,
    ) -> Result<PlayRecResult> {
        self.play_and_record_with_progress(
            payload,
            sample_rate,
            drive_level,
            input_device,
            output_device,
            None,
        )
    }

    fn play_and_record_with_progress(
        &self,
        payload: &[f32],
        sample_rate: u32,
        drive_level: f64,
        input_device: Option<&str>,
        output_device: Option<&str>,
        on_progress: Option<ProgressCallback>,
    ) -> Result<PlayRecResult> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::PlayAndRecord {
                payload: payload.to_vec(),
                sample_rate,
                drive_level,
                input_device: input_device.map(str::to_string),
                output_device: output_device.map(str::to_string),
                on_progress,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Audio worker thread stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow!("Audio worker dropped reply"))?
    }

    fn set_live_mode(&self, config: LiveModeConfig) -> Result<()> {
        let (reply_tx, reply_rx) = mpsc::channel();
        self.tx
            .send(WorkerCmd::SetLiveMode {
                config,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("Audio worker thread stopped"))?;
        reply_rx
            .recv()
            .map_err(|_| anyhow!("Audio worker dropped reply"))?
    }

    fn subscribe_live_frames(&self) -> broadcast::Receiver<LiveFrame> {
        self.live_tx.subscribe()
    }
}

struct ActiveLiveStreams {
    _in_stream: Stream,
    _out_stream: Stream,
    config: LiveModeConfig,
    ring_l: Arc<Mutex<VecDeque<f32>>>,
    ring_r: Arc<Mutex<VecDeque<f32>>>,
    last_emit: Instant,
}

fn audio_worker_loop(rx: mpsc::Receiver<WorkerCmd>, live_tx: broadcast::Sender<LiveFrame>) {
    let mut active_live: Option<ActiveLiveStreams> = None;

    loop {
        let timeout = if active_live.is_some() {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(250)
        };

        match rx.recv_timeout(timeout) {
            Ok(cmd) => match cmd {
                WorkerCmd::ListDevices(reply) => {
                    let _ = reply.send(enumerate_cpal_devices());
                }
                WorkerCmd::PlayAndRecord {
                    payload,
                    sample_rate,
                    drive_level,
                    input_device,
                    output_device,
                    on_progress,
                    reply,
                } => {
                    // Temporarily pause live streams so hardware device is free
                    let saved_live = active_live.take().map(|s| s.config);
                    if saved_live.is_some() {
                        thread::sleep(Duration::from_millis(40));
                    }

                    let res = run_play_and_record(
                        &payload,
                        sample_rate,
                        drive_level,
                        input_device.as_deref(),
                        output_device.as_deref(),
                        on_progress.as_ref(),
                    );
                    let _ = reply.send(res);

                    // Resume live stream if it was active
                    if let Some(cfg) = saved_live {
                        match start_live_streams(&cfg) {
                            Ok(live) => active_live = Some(live),
                            Err(e) => warn!("Failed to resume live stream after measurement: {e}"),
                        }
                    }
                }
                WorkerCmd::SetLiveMode { config, reply } => {
                    active_live = None;
                    if config.mode == LiveModeKind::Off {
                        let _ = reply.send(Ok(()));
                    } else {
                        match start_live_streams(&config) {
                            Ok(live) => {
                                active_live = Some(live);
                                let _ = reply.send(Ok(()));
                            }
                            Err(e) => {
                                let _ = reply.send(Err(e));
                            }
                        }
                    }
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if let Some(live) = active_live.as_mut() {
            if live.last_emit.elapsed() >= Duration::from_millis(125) {
                live.last_emit = Instant::now();
                let (l, r) = drain_latest_window(&live.ring_l, &live.ring_r, live.config.sample_rate as usize / 6);
                if !l.is_empty() {
                    let levels = compute_levels(&l, &r);
                    let _ = live_tx.send(LiveFrame {
                        left: l,
                        right: r,
                        levels,
                        config: live.config.clone(),
                    });
                }
            }
        }
    }
}

fn drain_latest_window(
    ring_l: &Arc<Mutex<VecDeque<f32>>>,
    ring_r: &Arc<Mutex<VecDeque<f32>>>,
    target_samples: usize,
) -> (Vec<f32>, Vec<f32>) {
    let ql = ring_l.lock().unwrap();
    let qr = ring_r.lock().unwrap();
    let len = ql.len().min(qr.len());
    if len < 256 {
        return (Vec::new(), Vec::new());
    }
    let take = len.min(target_samples);
    let skip = len - take;
    let l: Vec<f32> = ql.iter().skip(skip).copied().collect();
    let r: Vec<f32> = qr.iter().skip(skip).copied().collect();
    (l, r)
}

fn is_wt3_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.contains("PCM2900")
        || up.contains("USB AUDIO CODEC")
        || up.contains("BURR-BROWN")
        || up.contains("CARD=CODEC")
}

fn is_noisy_alsa_alias(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let prefixes = [
        "surround",
        "iec958",
        "spdif",
        "dmix",
        "dsnoop",
        "null",
        "upmix",
        "vdownmix",
        "speex",
        "samplerate",
        "lavrate",
        "usbstream",
        "front:",
        "rear:",
        "center_lfe:",
        "side:",
        "hdmi:",
    ];
    prefixes.iter().any(|p| low.starts_with(p))
}

fn supported_rates_for_device(dev: &Device, is_input: bool) -> Vec<u32> {
    let candidates = [48000u32, 44100, 32000];
    let mut rates = Vec::new();
    if is_input {
        if let Ok(cfgs) = dev.supported_input_configs() {
            for c in cfgs {
                if c.channels() >= 2 {
                    for &r in &candidates {
                        if r >= c.min_sample_rate().0 && r <= c.max_sample_rate().0 && !rates.contains(&r) {
                            rates.push(r);
                        }
                    }
                }
            }
        }
    } else if let Ok(cfgs) = dev.supported_output_configs() {
        for c in cfgs {
            if c.channels() >= 2 {
                for &r in &candidates {
                    if r >= c.min_sample_rate().0 && r <= c.max_sample_rate().0 && !rates.contains(&r) {
                        rates.push(r);
                    }
                }
            }
        }
    }
    rates.sort_by(|a, b| b.cmp(a));
    rates
}

fn device_rank(name: &str) -> i32 {
    let low = name.to_ascii_lowercase();
    let mut score = 0;
    if is_wt3_name(name) {
        score += 1000;
    }
    if low.starts_with("plughw:") {
        score += 120;
    } else if low.starts_with("hw:") {
        score += 100;
    } else if low.starts_with("sysdefault:") {
        score += 80;
    } else if low == "pipewire" || low == "pulse" || low == "default" {
        score += 40;
    }
    if low.contains("card=codec") {
        score += 200;
    }
    score
}

pub fn enumerate_cpal_devices() -> Result<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let mut map: HashMap<String, AudioDeviceInfo> = HashMap::new();

    if let Ok(devs) = host.input_devices() {
        for d in devs {
            let Ok(name) = d.name() else { continue };
            if is_noisy_alsa_alias(&name) {
                continue;
            }
            let rates = supported_rates_for_device(&d, true);
            if rates.is_empty() {
                continue;
            }
            let entry = map.entry(name.clone()).or_insert_with(|| AudioDeviceInfo {
                id: name.clone(),
                name: name.clone(),
                is_input: false,
                is_output: false,
                recommended_wt3: is_wt3_name(&name),
                supported_rates: rates.clone(),
            });
            entry.is_input = true;
        }
    }

    if let Ok(devs) = host.output_devices() {
        for d in devs {
            let Ok(name) = d.name() else { continue };
            if is_noisy_alsa_alias(&name) {
                continue;
            }
            let rates = supported_rates_for_device(&d, false);
            if rates.is_empty() {
                continue;
            }
            let entry = map.entry(name.clone()).or_insert_with(|| AudioDeviceInfo {
                id: name.clone(),
                name: name.clone(),
                is_input: false,
                is_output: false,
                recommended_wt3: is_wt3_name(&name),
                supported_rates: rates.clone(),
            });
            entry.is_output = true;
            if entry.supported_rates.is_empty() {
                entry.supported_rates = rates;
            }
        }
    }

    let mut list: Vec<AudioDeviceInfo> = map.into_values().collect();
    list.sort_by(|a, b| {
        let ra = device_rank(&a.name) + if a.is_input && a.is_output { 50 } else { 0 };
        let rb = device_rank(&b.name) + if b.is_input && b.is_output { 50 } else { 0 };
        rb.cmp(&ra).then_with(|| a.name.cmp(&b.name))
    });
    Ok(list)
}

fn find_best_device_name(is_input: bool) -> Result<String> {
    let host = cpal::default_host();
    let iter = if is_input {
        host.input_devices()?
    } else {
        host.output_devices()?
    };

    // Store only (score, name) so every ALSA Device handle is dropped immediately per iteration
    let mut best: Option<(i32, String)> = None;
    for d in iter {
        let Ok(n) = d.name() else { continue };
        if is_noisy_alsa_alias(&n) {
            continue;
        }
        let score = device_rank(&n);
        if best.as_ref().map(|(s, _)| score <= *s).unwrap_or(false) {
            continue;
        }
        if supported_rates_for_device(&d, is_input).is_empty() {
            continue;
        }
        best = Some((score, n));
    }

    if let Some((_, name)) = best {
        return Ok(name);
    }

    let fallback = if is_input {
        host.default_input_device()
            .ok_or_else(|| anyhow!("No input audio device available"))?
    } else {
        host.default_output_device()
            .ok_or_else(|| anyhow!("No output audio device available"))?
    };
    fallback.name().map_err(Into::into)
}

fn open_device_by_name(target: &str, is_input: bool) -> Result<Device> {
    let host = cpal::default_host();
    let iter = if is_input {
        host.input_devices()?
    } else {
        host.output_devices()?
    };
    for d in iter {
        if let Ok(n) = d.name() {
            if n == target {
                return Ok(d);
            }
        }
    }
    Err(anyhow!("Requested audio device '{target}' not found"))
}

fn pick_stream_config(dev: &Device, is_input: bool, preferred_rate: u32) -> Result<(StreamConfig, SampleFormat)> {
    let mut candidates = Vec::new();
    if is_input {
        for c in dev.supported_input_configs()? {
            if c.channels() >= 2
                && preferred_rate >= c.min_sample_rate().0
                && preferred_rate <= c.max_sample_rate().0
            {
                candidates.push(c.with_sample_rate(SampleRate(preferred_rate)));
            }
        }
    } else {
        for c in dev.supported_output_configs()? {
            if c.channels() >= 2
                && preferred_rate >= c.min_sample_rate().0
                && preferred_rate <= c.max_sample_rate().0
            {
                candidates.push(c.with_sample_rate(SampleRate(preferred_rate)));
            }
        }
    }

    // Prefer F32, then I16, then U16, and exact 2 channels
    candidates.sort_by_key(|c| {
        let ch_pen = if c.channels() == 2 { 0 } else { 10 };
        let fmt_pen = match c.sample_format() {
            SampleFormat::F32 => 0,
            SampleFormat::I16 => 1,
            SampleFormat::U16 => 2,
            _ => 5,
        };
        ch_pen + fmt_pen
    });

    let best = candidates
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("Device does not support stereo at {preferred_rate} Hz"))?;

    let fmt = best.sample_format();
    let cfg = StreamConfig {
        channels: best.channels(),
        sample_rate: best.sample_rate(),
        buffer_size: cpal::BufferSize::Default,
    };
    Ok((cfg, fmt))
}

fn open_duplex_devices(
    input_name: Option<&str>,
    output_name: Option<&str>,
    sample_rate: u32,
) -> Result<(Device, StreamConfig, SampleFormat, Device, StreamConfig, SampleFormat)> {
    let in_target = match input_name {
        Some(n) => n.to_string(),
        None => find_best_device_name(true)?,
    };
    let out_target = match output_name {
        Some(n) => n.to_string(),
        None => {
            if is_wt3_name(&in_target) {
                let devs = enumerate_cpal_devices().unwrap_or_default();
                if devs.iter().any(|d| d.name == in_target && d.is_output) {
                    in_target.clone()
                } else {
                    find_best_device_name(false)?
                }
            } else {
                find_best_device_name(false)?
            }
        }
    };

    let in_dev = open_device_by_name(&in_target, true)?;
    let out_dev = if in_target == out_target {
        // Share the same cpal::Device so ALSA playback & capture share DeviceHandles without EBUSY
        in_dev.clone()
    } else {
        open_device_by_name(&out_target, false)?
    };

    debug!(
        "Selected audio devices: in='{}', out='{}'",
        in_target, out_target
    );
    let (in_cfg, in_fmt) = pick_stream_config(&in_dev, true, sample_rate)
        .with_context(|| format!("Input device '{}' config error", in_target))?;
    let (out_cfg, out_fmt) = pick_stream_config(&out_dev, false, sample_rate)
        .with_context(|| format!("Output device '{}' config error", out_target))?;
    Ok((in_dev, in_cfg, in_fmt, out_dev, out_cfg, out_fmt))
}

fn run_play_and_record(
    payload: &[f32],
    sample_rate: u32,
    drive_level: f64,
    input_name: Option<&str>,
    output_name: Option<&str>,
    on_progress: Option<&ProgressCallback>,
) -> Result<PlayRecResult> {
    let (in_dev, in_cfg, in_fmt, out_dev, out_cfg, out_fmt) =
        open_duplex_devices(input_name, output_name, sample_rate)?;

    let framed = frame_with_pilot(payload, sample_rate, drive_level);
    let tx_samples = Arc::new(framed.tx.clone());
    let expected_rx = tx_samples.len() + (sample_rate as usize / 2);

    let rec_l = Arc::new(Mutex::new(Vec::<f32>::with_capacity(expected_rx)));
    let rec_r = Arc::new(Mutex::new(Vec::<f32>::with_capacity(expected_rx)));
    let rec_l_cb = Arc::clone(&rec_l);
    let rec_r_cb = Arc::clone(&rec_r);
    let in_channels = in_cfg.channels as usize;

    let in_err = Arc::new(Mutex::new(None::<String>));
    let in_err_cb = Arc::clone(&in_err);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_in = Arc::clone(&stop_flag);

    let err_fn_in = move |err: cpal::StreamError| {
        *in_err_cb.lock().unwrap() = Some(err.to_string());
    };

    let in_stream = match in_fmt {
        SampleFormat::F32 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[f32], _| {
                if stop_in.load(Ordering::Relaxed) {
                    return;
                }
                let mut l = rec_l_cb.lock().unwrap();
                let mut r = rec_r_cb.lock().unwrap();
                for frame in data.chunks_exact(in_channels) {
                    l.push(frame[0]);
                    r.push(frame[1]);
                }
            },
            err_fn_in,
            None,
        )?,
        SampleFormat::I16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[i16], _| {
                if stop_in.load(Ordering::Relaxed) {
                    return;
                }
                let mut l = rec_l_cb.lock().unwrap();
                let mut r = rec_r_cb.lock().unwrap();
                let scale = 1.0 / 32768.0_f32;
                for frame in data.chunks_exact(in_channels) {
                    l.push(frame[0] as f32 * scale);
                    r.push(frame[1] as f32 * scale);
                }
            },
            err_fn_in,
            None,
        )?,
        SampleFormat::U16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[u16], _| {
                if stop_in.load(Ordering::Relaxed) {
                    return;
                }
                let mut l = rec_l_cb.lock().unwrap();
                let mut r = rec_r_cb.lock().unwrap();
                for frame in data.chunks_exact(in_channels) {
                    l.push((frame[0] as f32 - 32768.0) / 32768.0);
                    r.push((frame[1] as f32 - 32768.0) / 32768.0);
                }
            },
            err_fn_in,
            None,
        )?,
        other => return Err(anyhow!("Unsupported input sample format: {other:?}")),
    };

    let out_pos = Arc::new(Mutex::new(0usize));
    let out_pos_cb = Arc::clone(&out_pos);
    let tx_cb = Arc::clone(&tx_samples);
    let out_channels = out_cfg.channels as usize;
    let out_done = Arc::new(AtomicBool::new(false));
    let out_done_cb = Arc::clone(&out_done);
    let out_err = Arc::new(Mutex::new(None::<String>));
    let out_err_cb = Arc::clone(&out_err);

    let err_fn_out = move |err: cpal::StreamError| {
        *out_err_cb.lock().unwrap() = Some(err.to_string());
    };

    let out_stream = match out_fmt {
        SampleFormat::F32 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [f32], _| {
                let mut pos = out_pos_cb.lock().unwrap();
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = if *pos < tx_cb.len() {
                        let v = tx_cb[*pos];
                        *pos += 1;
                        v
                    } else {
                        out_done_cb.store(true, Ordering::Relaxed);
                        0.0
                    };
                    frame[0] = s;
                    frame[1] = s;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 0.0;
                    }
                }
            },
            err_fn_out,
            None,
        )?,
        SampleFormat::I16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [i16], _| {
                let mut pos = out_pos_cb.lock().unwrap();
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = if *pos < tx_cb.len() {
                        let v = tx_cb[*pos];
                        *pos += 1;
                        v
                    } else {
                        out_done_cb.store(true, Ordering::Relaxed);
                        0.0
                    };
                    let q = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    frame[0] = q;
                    frame[1] = q;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 0;
                    }
                }
            },
            err_fn_out,
            None,
        )?,
        SampleFormat::U16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [u16], _| {
                let mut pos = out_pos_cb.lock().unwrap();
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = if *pos < tx_cb.len() {
                        let v = tx_cb[*pos];
                        *pos += 1;
                        v
                    } else {
                        out_done_cb.store(true, Ordering::Relaxed);
                        0.0
                    };
                    let q = ((s.clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16;
                    frame[0] = q;
                    frame[1] = q;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 32768;
                    }
                }
            },
            err_fn_out,
            None,
        )?,
        other => return Err(anyhow!("Unsupported output sample format: {other:?}")),
    };

    in_stream.play()?;
    out_stream.play()?;

    let start_time = Instant::now();
    let mut last_progress_emit = Instant::now();
    let total_dur_ms = (tx_samples.len() as u64 * 1000) / sample_rate as u64;
    let min_wall_time = Duration::from_millis(total_dur_ms + 150);
    let deadline = start_time + Duration::from_millis(total_dur_ms + 3000);

    loop {
        if let Some(err) = in_err.lock().unwrap().take() {
            return Err(anyhow!("Audio input stream error: {err}"));
        }
        if let Some(err) = out_err.lock().unwrap().take() {
            return Err(anyhow!("Audio output stream error: {err}"));
        }
        let captured = {
            let l_guard = rec_l.lock().unwrap();
            let len = l_guard.len();
            if let Some(cb) = on_progress {
                if last_progress_emit.elapsed() >= Duration::from_millis(120) && len >= 256 {
                    last_progress_emit = Instant::now();
                    let r_guard = rec_r.lock().unwrap();
                    let n_avail = len.min(r_guard.len());
                    let win = n_avail.min(4096);
                    let recent_levels =
                        compute_levels(&l_guard[n_avail - win..n_avail], &r_guard[n_avail - win..n_avail]);
                    let pos = *out_pos.lock().unwrap();
                    let payload_idx = pos
                        .saturating_sub(framed.payload_offset_in_tx)
                        .min(framed.payload_len);
                    let progress = (pos as f64 / tx_samples.len().max(1) as f64).clamp(0.0, 0.99);
                    cb(progress, payload_idx, recent_levels);
                }
            }
            len
        };
        if out_done.load(Ordering::Relaxed)
            && captured >= tx_samples.len() + (sample_rate as usize / 6)
            && start_time.elapsed() >= min_wall_time
        {
            break;
        }
        if Instant::now() > deadline {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    stop_flag.store(true, Ordering::Relaxed);
    drop(out_stream);
    drop(in_stream);

    let raw_l = rec_l.lock().unwrap().clone();
    let raw_r = rec_r.lock().unwrap().clone();
    let raw_levels = compute_levels(&raw_l, &raw_r);

    let (aligned_l, aligned_r) = align_with_pilot(&raw_l, &raw_r, &framed, sample_rate)
        .ok_or_else(|| anyhow!(
            "Could not detect pilot synchronization tone in recorded audio (peak L: {:.1} dBFS, R: {:.1} dBFS). Check USB device & mixer levels.",
            raw_levels.left_peak_dbfs,
            raw_levels.right_peak_dbfs
        ))?;

    let payload_levels = compute_levels(&aligned_l, &aligned_r);
    Ok(PlayRecResult {
        left: aligned_l,
        right: aligned_r,
        levels: payload_levels,
        sample_rate,
    })
}

fn start_live_streams(config: &LiveModeConfig) -> Result<ActiveLiveStreams> {
    let (in_dev, in_cfg, in_fmt, out_dev, out_cfg, out_fmt) = open_duplex_devices(
        config.input_device.as_deref(),
        config.output_device.as_deref(),
        config.sample_rate,
    )?;

    let max_ring = (config.sample_rate as usize) / 2;
    let ring_l = Arc::new(Mutex::new(VecDeque::with_capacity(max_ring)));
    let ring_r = Arc::new(Mutex::new(VecDeque::with_capacity(max_ring)));
    let rl_cb = Arc::clone(&ring_l);
    let rr_cb = Arc::clone(&ring_r);
    let in_channels = in_cfg.channels as usize;

    let push_samples = move |l: f32, r: f32, ql: &mut VecDeque<f32>, qr: &mut VecDeque<f32>| {
        if ql.len() >= max_ring {
            ql.pop_front();
        }
        if qr.len() >= max_ring {
            qr.pop_front();
        }
        ql.push_back(l);
        qr.push_back(r);
    };

    let err_in = |e: cpal::StreamError| warn!("Live input stream warning: {e}");
    let in_stream = match in_fmt {
        SampleFormat::F32 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[f32], _| {
                let mut ql = rl_cb.lock().unwrap();
                let mut qr = rr_cb.lock().unwrap();
                for f in data.chunks_exact(in_channels) {
                    push_samples(f[0], f[1], &mut ql, &mut qr);
                }
            },
            err_in,
            None,
        )?,
        SampleFormat::I16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[i16], _| {
                let mut ql = rl_cb.lock().unwrap();
                let mut qr = rr_cb.lock().unwrap();
                let s = 1.0 / 32768.0_f32;
                for f in data.chunks_exact(in_channels) {
                    push_samples(f[0] as f32 * s, f[1] as f32 * s, &mut ql, &mut qr);
                }
            },
            err_in,
            None,
        )?,
        SampleFormat::U16 => in_dev.build_input_stream(
            &in_cfg,
            move |data: &[u16], _| {
                let mut ql = rl_cb.lock().unwrap();
                let mut qr = rr_cb.lock().unwrap();
                for f in data.chunks_exact(in_channels) {
                    push_samples(
                        (f[0] as f32 - 32768.0) / 32768.0,
                        (f[1] as f32 - 32768.0) / 32768.0,
                        &mut ql,
                        &mut qr,
                    );
                }
            },
            err_in,
            None,
        )?,
        other => return Err(anyhow!("Unsupported live input format: {other:?}")),
    };

    let mut phase = 0.0_f64;
    let phase_inc = 2.0 * PI * config.freq_hz / config.sample_rate as f64;
    let amp = config.drive_level.clamp(0.01, 0.95);
    let out_channels = out_cfg.channels as usize;
    let err_out = |e: cpal::StreamError| warn!("Live output stream warning: {e}");

    let out_stream = match out_fmt {
        SampleFormat::F32 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [f32], _| {
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = (amp * phase.sin()) as f32;
                    phase = (phase + phase_inc) % (2.0 * PI);
                    frame[0] = s;
                    frame[1] = s;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 0.0;
                    }
                }
            },
            err_out,
            None,
        )?,
        SampleFormat::I16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [i16], _| {
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = (amp * phase.sin()).clamp(-1.0, 1.0);
                    phase = (phase + phase_inc) % (2.0 * PI);
                    let q = (s * 32767.0) as i16;
                    frame[0] = q;
                    frame[1] = q;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 0;
                    }
                }
            },
            err_out,
            None,
        )?,
        SampleFormat::U16 => out_dev.build_output_stream(
            &out_cfg,
            move |data: &mut [u16], _| {
                for frame in data.chunks_exact_mut(out_channels) {
                    let s = (amp * phase.sin()).clamp(-1.0, 1.0);
                    phase = (phase + phase_inc) % (2.0 * PI);
                    let q = ((s * 32767.0) + 32768.0) as u16;
                    frame[0] = q;
                    frame[1] = q;
                    for extra in frame.iter_mut().skip(2) {
                        *extra = 32768;
                    }
                }
            },
            err_out,
            None,
        )?,
        other => return Err(anyhow!("Unsupported live output format: {other:?}")),
    };

    in_stream.play()?;
    out_stream.play()?;

    Ok(ActiveLiveStreams {
        _in_stream: in_stream,
        _out_stream: out_stream,
        config: config.clone(),
        ring_l,
        ring_r,
        last_emit: Instant::now(),
    })
}
