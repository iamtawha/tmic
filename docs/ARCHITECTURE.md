# AirMic Architecture

AirMic is a lightweight, ultra-low-latency Android-to-Windows virtual microphone system designed as a modern alternative to WO Mic.

## 1. End-to-End Audio Pipeline

```
[Android Mic] (48 kHz, Mono, PCM16/f32)
   └─▶ Oboe C++ (AAudio / OpenSL ES, LowLatency, 10ms / 20ms frames)
          └─▶ libopus Encoder (48 kHz, Mono, VOIP / LowDelay)
                 └─▶ Binary Packet Framer (Magic + Seq + Len + Opus)
                        └─▶ Transport (Phase 1: Bluetooth Classic RFCOMM/SPP)
                               │
                               ▼
[Windows Desktop Client (desktop-rust/)]
   ├─ Thread 1: Net/BT & Decode
   │     Socket Reader ─▶ Stream Deframer ─▶ Opus Decoder
   │        └─▶ Lock-Free SPSC RingBuffer / Jitter Buffer
   │
   ├─ Thread 2: Real-Time Audio & DSP (ZERO allocs, NO Mutex, NO unwrap)
   │     Pop PCM from RingBuffer
   │        └─▶ Noise Gate ─▶ AI Denoise (nnnoiseless/DeepFilterNet)
   │               ─▶ AGC / Compressor ─▶ EQ / Clarity
   │               ─▶ cpal / WASAPI Output ─▶ VB-Cable (+ optional monitor)
   │               ─▶ Atomic Stats Update (VU peak/RMS, buffer depth, latency ms)
   │
   └─ Thread 3: Decoupled UI & System Tray (<20 MB idle RAM)
         egui (eframe) + tray-icon
            ├─ Reads AtomicU32/AtomicU64 stats (no locks)
            └─ Sends DSP/routing config via Atomic/lock-free channel
```

## 2. Threading & Real-Time Guarantees (Windows)

### Thread 1 — Transport & Opus Decode
- **Responsibility:** Owns the Bluetooth RFCOMM (`windows` crate Winsock `AF_BTH` / `BTHPROTO_RFCOMM`) or later UDP/ADB socket.
- **Deframing:** Accumulates incoming stream bytes into a scratch buffer, synchronizes on the 2-byte Magic Header (`0xA1 0x4D`), validates length, and extracts complete frames.
- **Decoding:** Decodes Opus payloads into `48 kHz` mono `f32` PCM samples and pushes them into a pre-allocated lock-free SPSC `ringbuf`.
- **Resilience:** Handles packet loss concealment (Opus PLC) on sequence gaps and automatic exponential-backoff reconnect on socket drop.

### Thread 2 — Real-Time Audio & DSP Callback
- **Strict Real-Time Rules:**
  - **ZERO** heap allocations (`Vec::new`, `Box`, `String`, `format!`) inside the audio callback.
  - **NO** `Mutex`, `RwLock`, or blocking syscalls.
  - **NO** `.unwrap()`, `.expect()`, or `panic!()` paths.
- **DSP Chain (Pre-allocated state):**
  1. **Noise Gate:** Fast attack, smooth release envelope.
  2. **AI Denoise:** `nnnoiseless` (RNNoise port, 480-sample / 10ms native frames) or DeepFilterNet.
  3. **AGC / Compressor:** Soft-knee vocal leveling + peak limiter.
  4. **EQ / Clarity:** High-pass filter (~80 Hz rumble cut) + presence shelf.
- **Output:** Writes processed frames to `VB-Audio Virtual Cable` via `cpal` / `wasapi` (and optional local headphone monitor).
- **Telemetry:** Updates `Arc<AudioStats>` (`AtomicU32` bit-cast floats for VU meter, `AtomicU64` underruns/latency) using `Ordering::Relaxed`.

### Thread 3 — Decoupled UI & System Tray
- **Stack:** `egui` (`eframe`) + `tray-icon` (pure Rust, ~8–15 MB RAM, zero WebView2 overhead).
- **Behavior:** Lives in the Windows System Tray. When the window is closed, rendering stops completely; the audio/BT threads continue running uninterrupted.
- **Control:** Reads `AudioStats` atomics on UI repaint and toggles DSP parameters via lock-free atomics (`AtomicBool`, `AtomicU32`).

## 3. Android Architecture (`android-app/`)

- **UI:** Kotlin + Jetpack Compose (pure black `#000000` AMOLED theme, minimal battery draw).
- **Lifecycle:** Android 14+ (`API 34+`) Foreground Service with `foregroundServiceType="microphone"` and persistent notification so capture survives screen lock and backgrounding.
- **Hardware Controls:** Intercepts hardware Volume Up/Down (via `MediaSession` / key events while active) for instant Mute/Unmute with `HapticFeedbackConstants` confirmation.
- **Native Engine (C++ NDK):**
  - `Oboe` (`PerformanceMode::LowLatency`, `SharingMode::Exclusive` when available, `48000 Hz`, `Mono`, `Float` or `Int16`).
  - `libopus` statically/dynamically linked via CMake, encoding 10ms (480 samples) or 20ms (960 samples) frames.
  - JNI bridge passes encoded Opus frames to Kotlin's RFCOMM `BluetoothSocket` writer thread (or directly via socket FD in later phases).

## 4. Transport Roadmap

1. **Phase 1 (MVP):** Bluetooth Classic RFCOMM/SPP (`Opus` over custom UUID).
2. **Phase 2:** Wi-Fi LAN (UDP + mDNS/QR auto-discovery) & USB (ADB port forwarding / USB Tethering).
3. **Phase 3:** Wi-Fi Direct & Smart Auto-Switch (seamless failover between transports).
