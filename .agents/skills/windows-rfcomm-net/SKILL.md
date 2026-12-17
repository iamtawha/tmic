---
name: windows-rfcomm-net
description: Guides Windows Bluetooth Classic RFCOMM/SPP socket handling via the official windows crate and clean auto-reconnect logic.
---

# Windows RFCOMM Networking

Apply to Thread 1 (`desktop-rust/` Bluetooth transport).

## Implementation Rules
1. **Use Official `windows` Crate:** Use `Win32::Networking::WinSock` (`AF_BTH`, `BTHPROTO_RFCOMM`, `SOCKADDR_BTH`) and `Win32::Devices::Bluetooth` (`BluetoothFindFirstRadio`, `WSASetServiceW` for SDP registration if acting as server, or `connect()` if connecting to Android RFCOMM server).
2. **No HFP/SCO:** Only use RFCOMM/SPP (`BTHPROTO_RFCOMM`). Never route through Windows Hands-Free Profile.
3. **RAII Socket Wrapper:** Wrap `SOCKET` in a struct implementing `Drop` (`closesocket`) so sockets never leak on reconnect or shutdown.
4. **Clean Auto-Reconnect:**
   - Run socket I/O in a dedicated Thread 1 loop checking an `Arc<AtomicBool>` shutdown flag.
   - On disconnect (`recv == 0` or `WSAECONNRESET` / `WSAETIMEDOUT`), close socket, reset deframer state, and retry with bounded exponential backoff (`250ms -> 500ms -> 1s -> 2s max`).
   - Do not block Thread 2 (audio) or Thread 3 (UI) during reconnects.
5. **Winsock Lifecycle:** Call `WSAStartup(0x0202)` once at startup and `WSACleanup()` on clean exit.
