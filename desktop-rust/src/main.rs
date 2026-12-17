mod audio_out;
mod bt_rfcomm;
mod protocol;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use clap::Parser;
use ringbuf::traits::Split;
use ringbuf::HeapRb;

use crate::audio_out::{list_output_devices, AudioSink, AudioStats, CpalVirtualMicSink};
use crate::protocol::SAMPLE_RATE;

#[derive(Parser, Debug)]
#[command(name = "airmic-desktop", about = "AirMic Phase 1 CLI (BT RFCOMM -> VB-Cable)")]
struct Cli {
    /// Route processed audio to default headphones as well for live monitoring.
    #[arg(long)]
    monitor: bool,

    /// Override target output device substring (defaults to VB-Cable 'CABLE Input').
    #[arg(long)]
    device: Option<String>,

    /// List available Windows audio output devices and exit.
    #[arg(long)]
    list_devices: bool,
}

fn main() {
    let cli = Cli::parse();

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

    // ~100ms lock-free ring buffer capacity at 48 kHz mono
    let rb_capacity = (SAMPLE_RATE as usize) / 10;
    let (prod, cons) = HeapRb::<f32>::new(rb_capacity).split();
    let (mon_prod, mon_cons) = if cli.monitor {
        let (p, c) = HeapRb::<f32>::new(rb_capacity).split();
        (Some(p), Some(c))
    } else {
        (None, None)
    };

    let stats = Arc::new(AudioStats::default());
    let shutdown = Arc::new(AtomicBool::new(false));

    let sink = match CpalVirtualMicSink::start(
        cli.device.as_deref(),
        cons,
        mon_cons,
        Arc::clone(&stats),
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[audio] Failed to initialize output: {e}");
            std::process::exit(1);
        }
    };

    println!(
        "[audio] Output active: '{}' (monitor={})",
        sink.device_name(),
        cli.monitor
    );

    let bt_stats = Arc::clone(&stats);
    let bt_shutdown = Arc::clone(&shutdown);
    let bt_handle = thread::spawn(move || {
        if let Err(e) = bt_rfcomm::run_rfcomm_server(prod, mon_prod, bt_stats, bt_shutdown) {
            eprintln!("[bt] Fatal error: {e}");
        }
    });

    // Periodic telemetry log until user interrupts (Ctrl+C terminates process cleanly)
    loop {
        thread::sleep(Duration::from_secs(2));
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        let pkts = stats.packets_rx.load(Ordering::Relaxed);
        let peak = stats.load_peak();
        let underruns = stats.underruns.load(Ordering::Relaxed);
        if pkts > 0 {
            println!("[stats] rx_packets={pkts} peak={peak:.3} underruns={underruns}");
        }
    }

    let _ = bt_handle.join();
}
