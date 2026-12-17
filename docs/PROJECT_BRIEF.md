# Project Brief: Modern Low-Latency Android-to-Windows Virtual Microphone

## 1. Project Overview & Goal
Build a modern, ultra-lightweight, ultra-low-latency alternative to **WO Mic** that turns an Android smartphone into a studio-grade virtual microphone for Windows.

**Core Philosophy:**
- **Zero-Friction UX:** Fast pairing, automatic reconnection, no manual IP typing, no clunky 2014-style UI or unstable drivers.
- **Minimal Resource Footprint:** The Windows client must consume minimal RAM (**< 20 MB idle in System Tray**) and negligible CPU so it can run silently in the background during gaming, streaming, or meetings.
- **Studio-Grade Audio:** Built-in real-time DSP on the Windows side eliminates the need for external tools like Krisp or RTX Voice.

## 2. Connectivity & Transport Modes (Prioritized)
The transport layer must be modular so multiple transports share the exact same packet framing and audio pipeline:
1. **Bluetooth Classic via RFCOMM/SPP (Priority 1 — Default Mode):**
   - Do NOT use standard Bluetooth audio profiles (HFP/SCO), which destroy audio quality (8–16kHz).
   - Treat Bluetooth RFCOMM/SPP as a raw serial data pipe and stream **Opus-encoded frames** over it.
2. **Wi-Fi LAN (Phase 4):** UDP + Opus with zero-config discovery (**mDNS / UDP Broadcast** or **QR Code**).
3. **USB — Gaming/Zero-Latency Mode (Phase 4):** `adb forward` and/or **USB Tethering**.
4. **Wi-Fi Direct (Future Phase):** Direct peer-to-peer connection without a router.
5. **Remote / Internet via WebRTC (Future / Optional):** Out of scope for early versions.
6. **Reliability:** Auto-Reconnect + Smart Auto-Switch (later phase).

## 3. System Architecture (Monorepo)
- `desktop-rust/` — Windows client (Rust)
- `android-app/` — Android sender app (Kotlin + C++ NDK)
- `docs/` — `PROJECT_BRIEF.md`, `ARCHITECTURE.md`, `PROTOCOL.md`

## 4. Phased Development Roadmap
- **Phase 0 (Foundation):** Environment audit, Monorepo setup, `ARCHITECTURE.md`, `PROTOCOL.md`, and project-specific agent skills.
- **Phase 1 (MVP Audio Pipe — Headless/CLI):** Minimal Bluetooth RFCOMM connection streaming Opus audio from Android (Oboe + libopus + Foreground Service) to Windows Rust CLI → VB-Cable (`CABLE Input`) + optional `--monitor` flag.
- **Phase 2 (DSP Engine):** Add Lock-Free Jitter Buffer, Noise Gate, AI Denoise (`nnnoiseless`), AGC/Compressor, and EQ to the Windows Rust audio thread.
- **Phase 3 (UI & Polish):** Build the Windows Dark UI + System Tray + Global Hotkeys + Profiles, and polish the Android AMOLED UI + Volume-Key Mute.
- **Phase 4 (Multi-Transport):** Add Wi-Fi (UDP + mDNS/QR), USB (ADB forward / USB Tethering), Auto-Reconnect, and Smart Auto-Switch.
- **Phase 5 (Future):** Wi-Fi Direct, custom Windows virtual audio driver (`Sysvad`), and optional WebRTC remote mode.
