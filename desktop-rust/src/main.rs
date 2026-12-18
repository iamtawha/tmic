#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_out;
mod bt_rfcomm;
mod dsp;
mod protocol;
mod transport;
mod tray_daemon;
mod ui;
mod updater;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use ringbuf::traits::Split;
use ringbuf::HeapRb;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

use crate::audio_out::{list_output_devices, AudioSink, AudioStats, CpalVirtualMicSink};
use crate::dsp::{DspConfig, EqPreset};
use crate::protocol::SAMPLE_RATE;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPreset {
    Neutral,
    Meeting,
    Podcast,
    Discord,
}

impl From<CliPreset> for EqPreset {
    fn from(value: CliPreset) -> Self {
        match value {
            CliPreset::Neutral => EqPreset::Neutral,
            CliPreset::Meeting => EqPreset::MeetingClarity,
            CliPreset::Podcast => EqPreset::PodcastWarmth,
            CliPreset::Discord => EqPreset::DiscordClean,
        }
    }
}

#[derive(Parser, Debug)]
#[command(name = "airmic-desktop", about = "AirMic Windows Client (BT RFCOMM + Real-Time DSP)")]
struct Cli {
    /// Route DSP-processed audio to default headphones for live monitoring.
    #[arg(long)]
    monitor: bool,

    /// Override target output device substring (defaults to VB-Cable 'CABLE Input').
    #[arg(long)]
    device: Option<String>,

    /// List available Windows audio output devices and exit.
    #[arg(long)]
    list_devices: bool,

    /// Voice EQ preset.
    #[arg(long, value_enum, default_value_t = CliPreset::Discord)]
    preset: CliPreset,

    /// Noise gate threshold in dBFS (-80 to -10).
    #[arg(long, default_value_t = -48.0)]
    gate_db: f32,

    /// Disable AI noise cancellation (nnnoiseless).
    #[arg(long)]
    no_denoise: bool,

    /// Disable noise gate.
    #[arg(long)]
    no_gate: bool,

    /// Disable AGC / compressor.
    #[arg(long)]
    no_agc: bool,

    /// Bypass all DSP stages (raw Opus PCM output).
    #[arg(long)]
    bypass_dsp: bool,

    /// Start minimized in Windows System Tray.
    #[arg(long)]
    minimized: bool,

    /// Run in headless CLI mode without UI/Tray.
    #[arg(long)]
    headless: bool,

    /// Internal flag: launch only the UI window connected to the tray daemon.
    #[arg(long, hide = true)]
    ui_only: bool,
}

fn main() {
    let cli = Cli::parse();

    if cli.ui_only {
        if let Err(e) = ui::run_ui_client() {
            eprintln!("[ui] {e}");
            std::process::exit(1);
        }
        return;
    }

    // Single-instance guard so two daemons cannot run simultaneously
    let mutex_name: Vec<u16> = "Local\\AirMicDaemonMutex\0".encode_utf16().collect();
    let _single_instance = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        eprintln!("[airmic] Another instance is already running.");
        return;
    }

    if cli.list_devices {
        match list_output_devices() {
            Ok(devs) => {
                for d in devs {
                    println!("{d}");
                }
            }
            Err(e) => {
                eprintln!("Error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // ~150ms lock-free ring buffer capacity at 48 kHz mono
    let rb_capacity = (SAMPLE_RATE as usize * 150) / 1000;
    let (prod, cons) = HeapRb::<f32>::new(rb_capacity).split();

    let dsp_cfg = Arc::new(DspConfig::default());
    dsp_cfg.monitor_enabled.store(cli.monitor, Ordering::Relaxed);
    dsp_cfg.bypass.store(cli.bypass_dsp, Ordering::Relaxed);
    dsp_cfg.gate_enabled.store(!cli.no_gate, Ordering::Relaxed);
    dsp_cfg.set_gate_threshold_db(cli.gate_db);
    dsp_cfg.denoise_enabled.store(!cli.no_denoise, Ordering::Relaxed);
    dsp_cfg.agc_enabled.store(!cli.no_agc, Ordering::Relaxed);
    dsp_cfg.set_eq_preset(cli.preset.into());

    let stats = Arc::new(AudioStats::default());
    let bt_target_addr = Arc::new(AtomicU64::new(0));
    let shutdown = Arc::new(AtomicBool::new(false));

    let sink = match CpalVirtualMicSink::start(
        cli.device.as_deref(),
        cons,
        Arc::clone(&dsp_cfg),
        Arc::clone(&stats),
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[audio] Failed to initialize output: {e}");
            std::process::exit(1);
        }
    };

    println!(
        "[audio] Output active: '{}' (monitor={}, dsp_bypass={}, preset={:?}, denoise={})",
        sink.device_name(),
        cli.monitor,
        cli.bypass_dsp,
        cli.preset,
        !cli.no_denoise
    );

    let bt_stats = Arc::clone(&stats);
    let bt_addr = Arc::clone(&bt_target_addr);
    let bt_shutdown = Arc::clone(&shutdown);
    let bt_handle = thread::spawn(move || {
        if let Err(e) = transport::run_multi_transport(prod, bt_stats, bt_addr, bt_shutdown) {
            eprintln!("[transport] Fatal error: {e}");
        }
    });

    // Auto-select first paired phone if only 1 exists or in headless mode
    if cli.headless {
        if let Some(first) = bt_rfcomm::list_paired_bt_devices().first() {
            println!("[bt] Auto-targeting paired device: {} ({})", first.name, first.mac);
            bt_target_addr.store(first.addr, Ordering::Relaxed);
        }
    }

    if cli.headless {
        loop {
            thread::sleep(Duration::from_secs(2));
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            let pkts = stats.packets_rx.load(Ordering::Relaxed);
            let peak = stats.load_peak();
            let jitter_ms = stats.jitter_ms.load(Ordering::Relaxed);
            let underruns = stats.underruns.load(Ordering::Relaxed);
            if pkts > 0 {
                println!(
                    "[stats] rx_packets={pkts} peak={peak:.3} jitter_buf={jitter_ms}ms underruns={underruns}"
                );
            }
        }
    } else if let Err(e) = tray_daemon::run_tray_daemon(
        sink.device_name().to_string(),
        cli.minimized,
        dsp_cfg,
        stats,
        bt_target_addr,
        Arc::clone(&shutdown),
    ) {
        eprintln!("[tray] Fatal error: {e}");
    }

    shutdown.store(true, Ordering::Relaxed);
    let _ = bt_handle.join();
}
