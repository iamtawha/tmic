//! Unified Multi-Transport & Smart Auto-Switch Engine (Thread 1).
//!
//! Priority order (lowest numeric value wins):
//! 1. USB (`127.0.0.1:48110` TCP via `adb reverse tcp:48110 tcp:48110`)
//! 2. Wi-Fi LAN (`0.0.0.0:48110` UDP + mDNS `_airmic._udp.local.`)
//! 3. Bluetooth Classic RFCOMM (`AF_BTH` / `BTHPROTO_RFCOMM`)

use std::io::Read;
use std::net::{TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use audiopus::coder::Decoder as OpusDecoder;
use audiopus::packet::Packet as OpusPacket;
use audiopus::{Channels, MutSignals, SampleRate};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use ringbuf::traits::Producer;
use ringbuf::HeapProd;

use crate::audio_out::{AudioStats, TransportKind};
use crate::bt_rfcomm;
use crate::protocol::{
    parse_datagram_packet, Packet, StreamDeframer, DEFAULT_NET_PORT, FRAME_SAMPLES_20MS,
    MDNS_SERVICE_TYPE,
};

const TRANSPORT_TIMEOUT: Duration = Duration::from_millis(1500);

/// Runs all transport listeners + the Smart Auto-Switch Opus decoder loop.
pub fn run_multi_transport(
    mut prod: HeapProd<f32>,
    stats: Arc<AudioStats>,
    bt_target_addr: Arc<AtomicU64>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let (tx, rx) = mpsc::sync_channel::<(TransportKind, String, Packet)>(128);

    // 1. Bluetooth Classic RFCOMM Client (connects to selected paired Android phone)
    let bt_tx = tx.clone();
    let bt_shutdown = Arc::clone(&shutdown);
    thread::spawn(move || {
        if let Err(e) = bt_rfcomm::run_rfcomm_client(bt_target_addr, bt_tx, bt_shutdown) {
            eprintln!("[bt] Client error: {e}");
        }
    });

    // 2. Wi-Fi LAN UDP + mDNS
    let udp_tx = tx.clone();
    let udp_shutdown = Arc::clone(&shutdown);
    thread::spawn(move || {
        run_udp_listener(udp_tx, udp_shutdown);
    });

    // 3. USB TCP (ADB reverse / USB Tethering)
    let usb_tx = tx;
    let usb_shutdown = Arc::clone(&shutdown);
    thread::spawn(move || {
        run_usb_tcp_listener(usb_tx, usb_shutdown);
    });

    let _mdns = start_mdns_advertisement();

    let mut decoder = OpusDecoder::new(SampleRate::Hz48000, Channels::Mono)
        .map_err(|e| format!("Failed to create Opus decoder: {e:?}"))?;
    let mut pcm_scratch = vec![0.0_f32; FRAME_SAMPLES_20MS];

    let mut active = TransportKind::None;
    let mut last_active_at = Instant::now();
    let mut last_seq: Option<u16> = None;

    while !shutdown.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok((kind, peer, pkt)) => {
                let expired = active == TransportKind::None
                    || last_active_at.elapsed() > TRANSPORT_TIMEOUT;
                let higher_or_equal = (kind as u8) <= (active as u8);

                if !expired && !higher_or_equal {
                    continue;
                }

                if active != kind {
                    println!("[transport] Switched active transport -> {} ({peer})", kind.label());
                    active = kind;
                    last_seq = None;
                    stats.active_transport.store(kind as u8, Ordering::Relaxed);
                    stats.set_peer_name(&peer);
                    stats.connected.store(true, Ordering::Relaxed);
                }
                last_active_at = Instant::now();
                stats.packets_rx.fetch_add(1, Ordering::Relaxed);

                // Opus PLC on small UDP sequence gaps (1..=3 frames)
                if kind == TransportKind::WifiUdp {
                    if let Some(prev) = last_seq {
                        let gap = pkt.seq.wrapping_sub(prev);
                        if (2..=4).contains(&gap) {
                            for _ in 1..gap {
                                if let Ok(out) = MutSignals::try_from(&mut *pcm_scratch) {
                                    if let Ok(n) = decoder.decode_float(None, out, false) {
                                        let _ = prod.push_slice(&pcm_scratch[..n]);
                                    }
                                }
                            }
                        }
                    }
                }
                last_seq = Some(pkt.seq);

                if pkt.payload.is_empty() {
                    continue;
                }

                if let Ok(opus_pkt) = OpusPacket::try_from(pkt.payload.as_slice()) {
                    if let Ok(out) = MutSignals::try_from(&mut *pcm_scratch) {
                        if let Ok(n) = decoder.decode_float(Some(opus_pkt), out, false) {
                            let _ = prod.push_slice(&pcm_scratch[..n]);
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if active != TransportKind::None && last_active_at.elapsed() > TRANSPORT_TIMEOUT {
                    println!("[transport] {} timed out, listening...", active.label());
                    active = TransportKind::None;
                    last_seq = None;
                    stats.active_transport.store(TransportKind::None as u8, Ordering::Relaxed);
                    stats.set_peer_name("");
                    stats.connected.store(false, Ordering::Relaxed);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    Ok(())
}

fn run_udp_listener(tx: SyncSender<(TransportKind, String, Packet)>, shutdown: Arc<AtomicBool>) {
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", DEFAULT_NET_PORT)) else {
        eprintln!("[udp] Failed to bind UDP :{DEFAULT_NET_PORT}");
        return;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
    println!("[udp] Wi-Fi UDP listening on 0.0.0.0:{DEFAULT_NET_PORT}");

    let mut buf = [0_u8; 2048];
    while !shutdown.load(Ordering::Relaxed) {
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if let Some(pkt) = parse_datagram_packet(&buf[..n]) {
                let _ = tx.try_send((TransportKind::WifiUdp, src.ip().to_string(), pkt));
            }
        }
    }
}

fn run_usb_tcp_listener(tx: SyncSender<(TransportKind, String, Packet)>, shutdown: Arc<AtomicBool>) {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", DEFAULT_NET_PORT)) else {
        eprintln!("[usb] Failed to bind TCP 127.0.0.1:{DEFAULT_NET_PORT}");
        return;
    };
    let _ = listener.set_nonblocking(true);
    println!("[usb] USB TCP listening on 127.0.0.1:{DEFAULT_NET_PORT} (use adb reverse)");

    let mut deframer = StreamDeframer::new();
    let mut buf = [0_u8; 4096];

    while !shutdown.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                println!("[usb] USB/TCP client connected.");
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                deframer.reset();
                while !shutdown.load(Ordering::Relaxed) {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            deframer.push_bytes(&buf[..n]);
                            while let Some(pkt) = deframer.next_packet() {
                                let _ = tx.try_send((TransportKind::UsbTcp, "USB Cable".to_string(), pkt));
                            }
                        }
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(_) => break,
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(200));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

fn start_mdns_advertisement() -> Option<ServiceDaemon> {
    let ip = local_ip_address::local_ip().ok()?;
    let daemon = ServiceDaemon::new().ok()?;
    let host_name = "airmic-pc.local.";
    let service = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        "AirMic",
        host_name,
        ip,
        DEFAULT_NET_PORT,
        None,
    )
    .ok()?;
    if daemon.register(service).is_ok() {
        println!("[mdns] Advertising {MDNS_SERVICE_TYPE} at {ip}:{DEFAULT_NET_PORT}");
    }
    Some(daemon)
}
