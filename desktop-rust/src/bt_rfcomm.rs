//! Windows Bluetooth Classic RFCOMM/SPP listener (feeds unified Transport Arbiter).

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use windows::core::{GUID, PWSTR};
use windows::Win32::Devices::Bluetooth::{AF_BTH, BTHPROTO_RFCOMM, NS_BTH, SOCKADDR_BTH};
use windows::Win32::Networking::WinSock::{
    accept, bind, closesocket, getsockname, listen, recv, setsockopt, socket, WSACleanup,
    WSAGetLastError, WSASetServiceW, WSAStartup, CSADDR_INFO, RNRSERVICE_DELETE,
    RNRSERVICE_REGISTER, SEND_RECV_FLAGS, SOCKET, SOCKET_ADDRESS, SOCKET_ERROR, SOL_SOCKET,
    SO_RCVTIMEO, WINSOCK_SOCKET_TYPE, WSADATA, WSAQUERYSETW,
};

use crate::audio_out::TransportKind;
use crate::protocol::{Packet, RFCOMM_SERVICE_UUID_STR, StreamDeframer};

const BT_PORT_ANY: u32 = 0xFFFF_FFFF;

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

struct SocketGuard(SOCKET);

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if self.0 != windows::Win32::Networking::WinSock::INVALID_SOCKET {
            unsafe {
                closesocket(self.0);
            }
        }
    }
}

fn service_guid() -> GUID {
    let _ = RFCOMM_SERVICE_UUID_STR;
    GUID::from_values(
        0x7A9C_3E10,
        0x4B2D,
        0x4F8A,
        [0x9C, 0x1E, 0x2D, 0x3F, 0x4A, 0x5B, 0x6C, 0x7D],
    )
}

/// Runs the Bluetooth RFCOMM listener loop, forwarding deframed packets to `tx`.
pub fn run_rfcomm_listener(
    tx: SyncSender<(TransportKind, Packet)>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let _wsa = WinsockGuard::init()?;
    let mut backoff_ms = 250_u64;
    let mut deframer = StreamDeframer::new();
    let mut recv_buf = [0_u8; 4096];

    while !shutdown.load(Ordering::Relaxed) {
        match accept_and_forward(&tx, &shutdown, &mut deframer, &mut recv_buf) {
            Ok(()) => backoff_ms = 250,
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

fn accept_and_forward(
    tx: &SyncSender<(TransportKind, Packet)>,
    shutdown: &Arc<AtomicBool>,
    deframer: &mut StreamDeframer,
    recv_buf: &mut [u8],
) -> Result<(), String> {
    let raw_listen = unsafe {
        socket(AF_BTH as i32, WINSOCK_SOCKET_TYPE(1), BTHPROTO_RFCOMM as i32)
    }
    .map_err(|e| format!("socket(AF_BTH) failed: {e}"))?;
    let listen_sock = SocketGuard(raw_listen);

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
    let rc = unsafe { getsockname(listen_sock.0, (&raw mut local_addr).cast(), &mut addr_len) };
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
    println!("[bt] RFCOMM listening on channel {port} (UUID: {RFCOMM_SERVICE_UUID_STR})");

    let client_sock = loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        match unsafe { accept(listen_sock.0, None, None) } {
            Ok(client) => break SocketGuard(client),
            Err(_) => {
                let err = unsafe { WSAGetLastError().0 };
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
            let _ = tx.try_send((TransportKind::BtRfcomm, pkt));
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
        iSocketType: 1,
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
