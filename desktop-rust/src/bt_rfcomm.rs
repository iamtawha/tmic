//! Windows Bluetooth Classic RFCOMM/SPP server + Opus decoder (Thread 1).

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use audiopus::coder::Decoder as OpusDecoder;
use audiopus::packet::Packet as OpusPacket;
use audiopus::{Channels, MutSignals, SampleRate};
use ringbuf::traits::Producer;
use ringbuf::HeapProd;
use windows::core::{GUID, PWSTR};
use windows::Win32::Devices::Bluetooth::{
    AF_BTH, BTHPROTO_RFCOMM, NS_BTH, SOCKADDR_BTH,
};
use windows::Win32::Networking::WinSock::{
    accept, bind, closesocket, getsockname, listen, recv, setsockopt, socket, WSACleanup,
    WSAGetLastError, WSASetServiceW, WSAStartup, CSADDR_INFO, INVALID_SOCKET,
    RNRSERVICE_DELETE, RNRSERVICE_REGISTER, SEND_RECV_FLAGS, SOCKET, SOCKET_ADDRESS,
    SOCKET_ERROR, SOL_SOCKET, SO_RCVTIMEO, WINSOCK_SOCKET_TYPE, WSADATA, WSAQUERYSETW,
};

use crate::audio_out::AudioStats;
use crate::protocol::{FRAME_SAMPLES_20MS, RFCOMM_SERVICE_UUID_STR, StreamDeframer};

const BT_PORT_ANY: u32 = 0xFFFF_FFFF;

/// RAII guard for `WSAStartup` / `WSACleanup`.
struct WinsockGuard;

impl WinsockGuard {
    fn init() -> Result<Self, String> {
        let mut data = WSADATA::default();
        let rc = unsafe { WSAStartup(0x0202, &mut data) };
        if rc != 0 {
            return Err(format!("WSAStartup failed with code {rc}"));
        }
        Ok(Self)
    }
}

impl Drop for WinsockGuard {
    fn drop(&mut self) {
        unsafe {
            WSACleanup();
        }
    }
}

/// RAII guard for a Winsock `SOCKET`.
struct SocketGuard(SOCKET);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if self.0 != INVALID_SOCKET {
            unsafe {
                closesocket(self.0);
            }
        }
    }
}

fn service_guid() -> GUID {
    // 7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D
    let _ = RFCOMM_SERVICE_UUID_STR;
    GUID::from_values(
        0x7A9C_3E10,
        0x4B2D,
        0x4F8A,
        [0x9C, 0x1E, 0x2D, 0x3F, 0x4A, 0x5B, 0x6C, 0x7D],
    )
}

/// Runs the Bluetooth RFCOMM server loop until `shutdown` is set.
pub fn run_rfcomm_server(
    mut prod: HeapProd<f32>,
    mut monitor_prod: Option<HeapProd<f32>>,
    stats: Arc<AudioStats>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let _wsa = WinsockGuard::init()?;

    let mut decoder = OpusDecoder::new(SampleRate::Hz48000, Channels::Mono)
        .map_err(|e| format!("Failed to create Opus decoder: {e:?}"))?;

    let mut backoff_ms = 250_u64;
    let mut deframer = StreamDeframer::new();
    let mut pcm_scratch = vec![0.0_f32; FRAME_SAMPLES_20MS];
    let mut recv_buf = [0_u8; 4096];

    while !shutdown.load(Ordering::Relaxed) {
        match accept_and_stream(
            &mut prod,
            monitor_prod.as_mut(),
            &stats,
            &shutdown,
            &mut decoder,
            &mut deframer,
            &mut pcm_scratch,
            &mut recv_buf,
        ) {
            Ok(()) => {
                backoff_ms = 250;
            }
            Err(err) => {
                eprintln!("[bt] {err}");
                if !shutdown.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(2000);
                }
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn accept_and_stream(
    prod: &mut HeapProd<f32>,
    mut monitor_prod: Option<&mut HeapProd<f32>>,
    stats: &Arc<AudioStats>,
    shutdown: &Arc<AtomicBool>,
    decoder: &mut OpusDecoder,
    deframer: &mut StreamDeframer,
    pcm_scratch: &mut [f32],
    recv_buf: &mut [u8],
) -> Result<(), String> {
    let raw_listen = unsafe {
        socket(AF_BTH as i32, WINSOCK_SOCKET_TYPE(1), BTHPROTO_RFCOMM as i32)
    }
    .map_err(|e| format!("socket(AF_BTH) failed: {e}"))?;
    let listen_sock = SocketGuard(raw_listen);

    // 1-second accept/recv timeout so shutdown flag is checked regularly
    let timeout_ms: i32 = 1000;
    let timeout_bytes = timeout_ms.to_ne_bytes();
    unsafe {
        setsockopt(
            listen_sock.0,
            SOL_SOCKET,
            SO_RCVTIMEO,
            Some(&timeout_bytes),
        );
    }

    let bind_addr = SOCKADDR_BTH {
        addressFamily: AF_BTH,
        btAddr: 0,
        serviceClassId: GUID::zeroed(),
        port: BT_PORT_ANY,
    };

    let rc = unsafe {
        bind(
            listen_sock.0,
            (&raw const bind_addr).cast(),
            size_of::<SOCKADDR_BTH>() as i32,
        )
    };
    if rc == SOCKET_ERROR {
        let err = unsafe { WSAGetLastError().0 };
        return Err(format!("bind(AF_BTH) failed: WSA error {err}"));
    }

    let mut local_addr = SOCKADDR_BTH::default();
    let mut addr_len = size_of::<SOCKADDR_BTH>() as i32;
    let rc = unsafe {
        getsockname(
            listen_sock.0,
            (&raw mut local_addr).cast(),
            &mut addr_len,
        )
    };
    if rc == SOCKET_ERROR {
        let err = unsafe { WSAGetLastError().0 };
        return Err(format!("getsockname failed: WSA error {err}"));
    }

    if unsafe { listen(listen_sock.0, 1) } == SOCKET_ERROR {
        let err = unsafe { WSAGetLastError().0 };
        return Err(format!("listen failed: WSA error {err}"));
    }

    let _sdp = register_sdp_service(&mut local_addr)?;
    let port = local_addr.port;
    println!(
        "[bt] RFCOMM listening on channel {port} (UUID: {RFCOMM_SERVICE_UUID_STR})"
    );

    // Wait for Android client connection
    let client_sock = loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        match unsafe { accept(listen_sock.0, None, None) } {
            Ok(client) => break SocketGuard(client),
            Err(_) => {
                let err = unsafe { WSAGetLastError().0 };
                // WSAETIMEDOUT = 10060
                if err != 10060 {
                    return Err(format!("accept failed: WSA error {err}"));
                }
            }
        }
    };

    unsafe {
        setsockopt(
            client_sock.0,
            SOL_SOCKET,
            SO_RCVTIMEO,
            Some(&timeout_bytes),
        );
    }

    println!("[bt] Android client connected.");
    deframer.reset();

    while !shutdown.load(Ordering::Relaxed) {
        let n = unsafe { recv(client_sock.0, recv_buf, SEND_RECV_FLAGS(0)) };
        if n == 0 {
            println!("[bt] Client disconnected.");
            return Ok(());
        }
        if n < 0 {
            let err = unsafe { WSAGetLastError().0 };
            if err == 10060 {
                continue;
            }
            return Err(format!("recv failed: WSA error {err}"));
        }

        deframer.push_bytes(&recv_buf[..n as usize]);
        while let Some(pkt) = deframer.next_packet() {
            stats.packets_rx.fetch_add(1, Ordering::Relaxed);
            if pkt.payload.is_empty() {
                continue;
            }

            let opus_pkt = match OpusPacket::try_from(pkt.payload.as_slice()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("[opus] invalid packet seq {}: {e:?}", pkt.seq);
                    continue;
                }
            };
            let out_signals = MutSignals::try_from(&mut *pcm_scratch)
                .map_err(|e| format!("Invalid PCM scratch buffer: {e:?}"))?;
            match decoder.decode_float(Some(opus_pkt), out_signals, false) {
                Ok(decoded_samples) => {
                    let samples = &pcm_scratch[..decoded_samples];
                    let _ = prod.push_slice(samples);
                    if let Some(mon) = monitor_prod.as_mut() {
                        let _ = mon.push_slice(samples);
                    }
                }
                Err(e) => {
                    eprintln!("[opus] decode error on seq {}: {e:?}", pkt.seq);
                }
            }
        }
    }

    Ok(())
}

struct SdpGuard {
    guid: GUID,
    addr: SOCKADDR_BTH,
    name_utf16: Vec<u16>,
    comment_utf16: Vec<u16>,
}

impl Drop for SdpGuard {
    fn drop(&mut self) {
        let _ = set_sdp_service(
            &mut self.guid,
            &mut self.addr,
            &mut self.name_utf16,
            &mut self.comment_utf16,
            RNRSERVICE_DELETE,
        );
    }
}

fn register_sdp_service(addr: &mut SOCKADDR_BTH) -> Result<SdpGuard, String> {
    let mut guard = SdpGuard {
        guid: service_guid(),
        addr: *addr,
        name_utf16: "AirMic Audio Stream\0".encode_utf16().collect(),
        comment_utf16: "AirMic Opus RFCOMM Stream\0".encode_utf16().collect(),
    };
    set_sdp_service(
        &mut guard.guid,
        &mut guard.addr,
        &mut guard.name_utf16,
        &mut guard.comment_utf16,
        RNRSERVICE_REGISTER,
    )?;
    Ok(guard)
}

fn set_sdp_service(
    guid: &mut GUID,
    addr: &mut SOCKADDR_BTH,
    name_utf16: &mut [u16],
    comment_utf16: &mut [u16],
    op: windows::Win32::Networking::WinSock::WSAESETSERVICEOP,
) -> Result<(), String> {
    let mut csaddr = CSADDR_INFO {
        LocalAddr: SOCKET_ADDRESS {
            lpSockaddr: (addr as *mut SOCKADDR_BTH).cast(),
            iSockaddrLength: size_of::<SOCKADDR_BTH>() as i32,
        },
        RemoteAddr: SOCKET_ADDRESS::default(),
        iSocketType: 1, // SOCK_STREAM
        iProtocol: BTHPROTO_RFCOMM as i32,
    };

    let qs = WSAQUERYSETW {
        dwSize: size_of::<WSAQUERYSETW>() as u32,
        lpszServiceInstanceName: PWSTR(name_utf16.as_mut_ptr()),
        lpServiceClassId: guid,
        dwNameSpace: NS_BTH,
        lpszComment: PWSTR(comment_utf16.as_mut_ptr()),
        dwNumberOfCsAddrs: 1,
        lpcsaBuffer: &mut csaddr,
        lpBlob: std::ptr::null_mut(),
        ..Default::default()
    };

    let rc = unsafe { WSASetServiceW(&qs, op, 0) };
    if rc == SOCKET_ERROR {
        let err = unsafe { WSAGetLastError().0 };
        return Err(format!("WSASetServiceW failed: WSA error {err}"));
    }
    Ok(())
}
