<p align="center">
  <b>English</b> | <a href="README.fa.md">فارسی</a> | <a href="README.ar.md">العربية</a>
</p>

# AirMic

**Ultra-low-latency, lightweight Android-to-Windows virtual microphone** — a modern alternative to WO Mic.

- **Windows Client (`desktop-rust/`):** Rust + lock-free `ringbuf` + real-time DSP (`Input Gain` → `80 Hz HPF` → `nnnoiseless` AI Denoise → `VAD Noise Gate` → `AGC & Limiter` → `3-Band EQ`) → `VB-Cable` (`CABLE Input`). Runs in the Windows System Tray at **~20 MB idle RAM**, with lazy on-demand Studio UI and global mute hotkey (`Ctrl+Shift+M`).
- **Android App (`android-app/`):** Kotlin + Jetpack Compose (pure black AMOLED UI) + C++ NDK (`Oboe` 48 kHz + `libopus` 96 kbps Fullband). Runs inside an Android 14+ `microphone` Foreground Service with **Push-to-Talk**, live mic ring, and **customizable Volume-Key Mute** (`1×`, `2× Vol+`, `2× Vol-`, `2× Any`, `Off`).
- **Multi-Transport + Smart Auto-Switch:**
  1. **USB (`adb reverse tcp:48110 tcp:48110`)** — Priority 1
  2. **Wi-Fi LAN (UDP + mDNS `_airmic._udp.local.` + QR Code + Opus PLC)** — Priority 2
  3. **Bluetooth Classic RFCOMM/SPP** (Android RFCOMM Server / Windows Client, WO Mic style) — Priority 3

---

## Quick Install

### Windows (One-Line PowerShell)
> Prerequisite: [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) installed on Windows.

```powershell
irm https://raw.githubusercontent.com/iamtawha/tmic/master/install.ps1 | iex
```

### Android
1. Download the latest `app-release.apk` from [GitHub Releases](https://github.com/iamtawha/tmic/releases), **or** install via ADB:
   ```powershell
   adb install -r app-release.apk
   ```
2. Both Windows and Android include a built-in **Check for Update** button wired to GitHub Releases.

---

## Build from Source

### Windows (`desktop-rust/`)
Requires Rust, CMake, and Visual Studio C++ Build Tools:
```powershell
cd desktop-rust
cargo build --release
.\target\release\airmic-desktop.exe
```

### Android (`android-app/`)
Requires JDK 17, Android SDK 35, NDK 27, and CMake 3.22.1:
```powershell
cd android-app
gradle assembleRelease
```

---

## Documentation
- [Project Brief](docs/PROJECT_BRIEF.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Wire Protocol](docs/PROTOCOL.md)
