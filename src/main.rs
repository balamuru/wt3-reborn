use anyhow::Result;
use clap::{Parser, Subcommand};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;
use wt3_reborn::audio::{AudioBackend, CpalAudioEngine};
use wt3_reborn::calibration::{compute_impedance_sol, validate_and_build_calibration};
use wt3_reborn::dsp::{
    analyze_spot_tone, analyze_stepped_sine, build_spot_tone, build_stepped_sine, generate_log_freqs,
};
use wt3_reborn::lcr::interpret_lcr;
use wt3_reborn::models::{CalibrationCapture, CalibrationStepKind};
use wt3_reborn::server::{build_router, AppState};
use wt3_reborn::storage::Storage;

#[derive(Parser, Debug)]
#[command(name = "wt3-reborn", version, about = "Cross-platform Dayton Audio WT3 Speaker & LCR Analyzer")]
struct Cli {
    /// Host address to bind (use 0.0.0.0 for headless LAN access)
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port for the local Web UI server
    #[arg(long, default_value_t = 8765)]
    port: u16,

    /// Do not automatically open a browser window (headless mode)
    #[arg(long)]
    no_browser: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Hardware diagnostics and terminal SOL calibration probe
    Probe {
        /// List detected audio interfaces (highlights Dayton WT3 / PCM2900)
        #[arg(long)]
        list: bool,

        /// Run a quick non-interactive 1 kHz level & clipping check
        #[arg(long)]
        check_levels: bool,

        /// Reference resistor value in ohms for interactive probe calibration
        #[arg(long, default_value_t = 1000.0)]
        r_cal: f64,

        /// Drive amplitude (0.05 - 0.95)
        #[arg(long, default_value_t = 0.5)]
        drive: f64,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let audio = Arc::new(CpalAudioEngine::new());
    let storage = Storage::default_platform()?;

    if let Some(Commands::Probe {
        list,
        check_levels,
        r_cal,
        drive,
    }) = cli.command
    {
        return run_probe(audio, storage, list, check_levels, r_cal, drive);
    }

    let state = AppState::new(audio, storage);
    let app = build_router(state);

    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;

    let display_url = if cli.host == "0.0.0.0" {
        println!("wt3-reborn listening on all interfaces (headless/LAN mode):");
        println!("  Local: http://127.0.0.1:{}", cli.port);
        if let Some(ip) = detect_lan_ip() {
            println!("  LAN:   http://{}:{}", ip, cli.port);
        }
        format!("http://127.0.0.1:{}", cli.port)
    } else {
        let url = format!("http://{}:{}", cli.host, cli.port);
        println!("wt3-reborn Web UI running at {url}");
        url
    };

    if !cli.no_browser && cli.host != "0.0.0.0" {
        let _ = open::that(&display_url);
    }

    axum::serve(listener, app).await?;
    Ok(())
}

fn detect_lan_ip() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    Some(sock.local_addr().ok()?.ip().to_string())
}

fn run_probe(
    audio: Arc<dyn AudioBackend>,
    storage: Storage,
    list_only: bool,
    check_levels: bool,
    r_cal: f64,
    drive: f64,
) -> Result<()> {
    let devices = audio.list_devices()?;
    println!("Detected Stereo Audio Devices:");
    for d in &devices {
        let tag = if d.recommended_wt3 { " [WT3 / PCM2900]" } else { "" };
        let dir = match (d.is_input, d.is_output) {
            (true, true) => "IN+OUT",
            (true, false) => "IN    ",
            (false, true) => "   OUT",
            (false, false) => "      ",
        };
        println!("  [{dir}] {}{tag} (rates: {:?})", d.name, d.supported_rates);
    }

    if list_only {
        return Ok(());
    }

    let drive = drive.clamp(0.05, 0.95);

    if check_levels {
        println!("\nRunning 1 kHz non-interactive hardware probe (drive={drive:.2})...");
        let plan = build_spot_tone(1000.0, 48000, drive, 0.25);
        let rec = audio.play_and_record(&plan.tx, 48000, drive, None, None)?;
        let phasor = analyze_spot_tone(&rec.left, &rec.right, &plan);
        println!(
            "  Left : peak {:>6.1} dBFS | RMS {:>6.1} dBFS | |VL| = {:.5}",
            rec.levels.left_peak_dbfs,
            rec.levels.left_rms_dbfs,
            phasor.vl().norm()
        );
        println!(
            "  Right: peak {:>6.1} dBFS | RMS {:>6.1} dBFS | |VR| = {:.5}",
            rec.levels.right_peak_dbfs,
            rec.levels.right_rms_dbfs,
            phasor.vr().norm()
        );
        println!("  SNR  : {:.1} dB", phasor.snr_db);
        println!(
            "  Flags: clipped={}, low_signal={}",
            rec.levels.clipped, rec.levels.low_signal
        );
        return Ok(());
    }

    println!("\n=== Interactive WT3 Hardware Calibration Probe ===");
    let freqs = generate_log_freqs(5.0, 20000.0, 12);

    let capture_step = |step: CalibrationStepKind, prompt: &str| -> Result<CalibrationCapture> {
        print!("\n{prompt} Press ENTER when ready...");
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;

        let plan = build_stepped_sine(&freqs, 48000, drive);
        let rec = audio.play_and_record(&plan.tx, 48000, drive, None, None)?;
        let phasors = analyze_stepped_sine(&rec.left, &rec.right, &plan);
        println!(
            "  Captured {:?}: L peak {:.1} dBFS, R peak {:.1} dBFS, clipped={}",
            step, rec.levels.left_peak_dbfs, rec.levels.right_peak_dbfs, rec.levels.clipped
        );
        Ok(CalibrationCapture {
            step,
            freqs: freqs.clone(),
            phasors,
            levels: rec.levels,
            sample_rate: 48000,
            device_key: "probe-auto".to_string(),
        })
    };

    let open = capture_step(
        CalibrationStepKind::Open,
        "1/3 OPEN CIRCUIT: Separate the alligator clips so they do not touch.",
    )?;
    let short = capture_step(
        CalibrationStepKind::Short,
        "2/3 SHORT CIRCUIT: Clamp the alligator clips firmly together.",
    )?;
    let load = capture_step(
        CalibrationStepKind::Load,
        &format!("3/3 REFERENCE LOAD: Clip across the {r_cal:.2} Ω calibration resistor."),
    )?;

    let cal = validate_and_build_calibration(&open, &short, &load, r_cal)?;
    storage.save_calibration(&cal)?;
    println!(
        "\nCalibration saved to {:?}! Effective internal R_sense ≈ {:.1} Ω",
        storage.dir(),
        cal.estimated_r_sense_ohm
    );

    println!("\nVerifying calibration at 1 kHz (keep resistor connected)...");
    let plan = build_spot_tone(1000.0, 48000, drive, 0.15);
    let rec = audio.play_and_record(&plan.tx, 48000, drive, None, None)?;
    let ph = analyze_spot_tone(&rec.left, &rec.right, &plan);
    let z = compute_impedance_sol(&[ph], &[1000.0], &cal)[0];
    let lcr = interpret_lcr(z, 1000.0, ph.snr_db, rec.levels);
    println!(
        "  Measured: |Z| = {:.3} Ω, Phase = {:.2}°, Type = {:?}, SNR = {:.1} dB",
        lcr.z_mag_ohm, lcr.phase_deg, lcr.component_type, lcr.snr_db
    );
    Ok(())
}
