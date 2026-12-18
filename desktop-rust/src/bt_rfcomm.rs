//! Windows Bluetooth Classic RFCOMM/SPP client (WO Mic style).
//!
//! Android acts as the RFCOMM server (`listenUsingRfcommWithServiceRecord`),
//! and Windows connects to the selected paired phone using `SOCKADDR_BTH`
//! with `serviceClassId = RFCOMM_UUID` and `port = 0` (SDP auto-resolve).

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use windows::core::GUID;
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice, AF_BTH,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BTHPROTO_RFCOMM, SOCKADDR_BTH,
};
use windows::Win32::Networking::WinSock::{
    closesocket, connect, recv, setsockopt, socket, WSACleanup, WSAGetLastError, WSAStartup,
    INVALID_SOCKET, SEND_RECV_FLAGS, SOCKET, SOCKET_ERROR, SOL_SOCKET, SO_RCVTIMEO,
    WINSOCK_SOCKET_TYPE, WSADATA,
};

use crate::audio_out::TransportKind;
use crate::protocol::{Packet, RFCOMM_SERVICE_UUID_STR, StreamDeframer};

#[derive(Debug, Clone)]
pub struct BtDeviceInfo {
    pub name: String,
    pub addr: u64,
    pub mac: String,
}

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
        if self.0 != INVALID_SOCKET {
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

fn format_bt_addr(addr: u64) -> String {
    let b = addr.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    )
}

/// Lists all paired (authenticated/remembered) Bluetooth Classic devices on Windows.
pub fn list_paired_bt_devices() -> Vec<BtDeviceInfo> {
    let mut devices = Vec::new();
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: true.into(),
        fReturnRemembered: true.into(),
        fReturnUnknown: false.into(),
        fReturnConnected: true.into(),
        fIssueInquiry: false.into(),
        cTimeoutMultiplier: 0,
        ..Default::default()
    };

    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };

    let Ok(handle) = (unsafe { BluetoothFindFirstDevice(&params, &mut info) }) else {
        return devices;
    };

    loop {
        let addr = unsafe { info.Address.Anonymous.ullLong };
        let name_len = info
            .szName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szName.len());
        let name = String::from_utf16_lossy(&info.szName[..name_len]);
        if addr != 0 {
            devices.push(BtDeviceInfo {
                name: if name.is_empty() {
                    "Unknown".to_string()
                } else {
                    name
                },
                addr,
                mac: format_bt_addr(addr),
            });
        }

        if unsafe { BluetoothFindNextDevice(handle, &mut info) }.is_err() {
            break;
        }
    }

    let _ = unsafe { BluetoothFindDeviceClose(handle) };
    devices
}

/// Runs the Bluetooth RFCOMM client loop, connecting to `target_addr` whenever non-zero.
pub fn run_rfcomm_client(
    target_addr: Arc<AtomicU64>,
    tx: SyncSender<(TransportKind, String, Packet)>,
    shutdown: Arc<AtomicBool>,
) -> Result<(), String> {
    let _wsa = WinsockGuard::init()?;
    let mut deframer = StreamDeframer::new();
    let mut recv_buf = [0_u8; 4096];

    while !shutdown.load(Ordering::Relaxed) {
        let addr = target_addr.load(Ordering::Relaxed);
        if addr == 0 {
            thread::sleep(Duration::from_millis(300));
            continue;
        }

        match connect_and_stream(addr, &target_addr, &tx, &shutdown, &mut deframer, &mut recv_buf) {
            Ok(()) => {}
            Err(err) => {
                eprintln!("[bt] {err}");
                thread::sleep(Duration::from_millis(1200));
            }
        }
    }
    Ok(())
}

fn connect_and_stream(
    addr: u64,
    target_addr: &AtomicU64,
    tx: &SyncSender<(TransportKind, String, Packet)>,
    shutdown: &AtomicBool,
    deframer: &mut StreamDeframer,
    recv_buf: &mut [u8],
) -> Result<(), String> {
    let raw_sock = unsafe {
        socket(AF_BTH as i32, WINSOCK_SOCKET_TYPE(1), BTHPROTO_RFCOMM as i32)
    }
    .map_err(|e| format!("socket(AF_BTH) failed: {e}"))?;
    let sock = SocketGuard(raw_sock);

    let timeout_ms: i32 = 1000;
    let timeout_bytes = timeout_ms.to_ne_bytes();
    unsafe {
        setsockopt(sock.0, SOL_SOCKET, SO_RCVTIMEO, Some(&timeout_bytes));
    }

    let remote_addr = SOCKADDR_BTH {
        addressFamily: AF_BTH,
        btAddr: addr,
        serviceClassId: service_guid(),
        port: 0, // SDP lookup using serviceClassId
    };

    let rc = unsafe {
        connect(
            sock.0,
            (&raw const remote_addr).cast(),
            size_of::<SOCKADDR_BTH>() as i32,
        )
    };
    if rc == SOCKET_ERROR {
        let err = unsafe { WSAGetLastError().0 };
        return Err(format!(
            "BT connect to {} waiting/failed (WSA {err})",
            format_bt_addr(addr)
        ));
    }

    println!("[bt] Connected to phone {} via RFCOMM!", format_bt_addr(addr));
    let peer_label = list_paired_bt_devices()
        .into_iter()
        .find(|d| d.addr == addr)
        .map(|d| d.name)
        .unwrap_or_else(|| format_bt_addr(addr));
    deframer.reset();

    while !shutdown.load(Ordering::Relaxed) && target_addr.load(Ordering::Relaxed) == addr {
        let n = unsafe { recv(sock.0, recv_buf, SEND_RECV_FLAGS(0)) };
        if n == 0 {
            println!("[bt] Phone disconnected.");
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
            let _ = tx.try_send((TransportKind::BtRfcomm, peer_label.clone(), pkt));
        }
    }

    Ok(())
}
