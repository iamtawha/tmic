---
name: android-oboe-service
description: Guides Oboe + libopus NDK/CMake integration, JNI bridge, runtime permissions, and Android 14+ microphone Foreground Service lifecycle.
---

# Android Oboe & Foreground Service

Apply to all Android audio capture, NDK/C++, and service code in `android-app/`.

## Native C++ (`Oboe` + `libopus`)
1. **Oboe Stream Config:**
   - `Direction::Input`, `PerformanceMode::LowLatency`, `SharingMode::Exclusive` (fallback to `Shared`).
   - `SampleRate = 48000`, `ChannelCount = 1`, `Format::Float` (or `I16`), `FramesPerDataCallback = 480` (10ms) or `960` (20ms).
   - Zero allocations and no locks inside `onAudioReady`; push PCM to a lock-free ring buffer or encode directly if `libopus` frame size matches callback.
2. **CMake & JNI:**
   - Link `oboe::oboe` (via Prefab) and `opus` cleanly in `CMakeLists.txt`.
   - Validate all JNI buffer bounds and release local refs promptly; never cache `JNIEnv*` across threads (use `JavaVM::AttachCurrentThread`).

## Android 14+ Service & Permissions
1. **Manifest (`API 34+`):**
   - Declare `RECORD_AUDIO`, `BLUETOOTH_CONNECT`, `BLUETOOTH_SCAN` (if scanning), `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_MICROPHONE`, `POST_NOTIFICATIONS`.
   - Service tag MUST include `android:foregroundServiceType="microphone"`.
2. **Runtime Permissions:** Request `RECORD_AUDIO` and `BLUETOOTH_CONNECT` (API 31+) + `POST_NOTIFICATIONS` (API 33+) before calling `startForegroundService()`.
3. **Screen-Lock Resilience:** Start foreground notification immediately in `onStartCommand()` with `ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE`.
4. **Hardware Volume Mute:** Intercept Volume Up/Down (`MediaSession` / `VolumeProviderCompat` or Activity `onKeyDown` when focused) to toggle Mute with `HapticFeedbackConstants.CONFIRM`.
