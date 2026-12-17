---
name: audio-protocol-spec
description: Enforces strict binary wire protocol and Opus parameter synchronization with docs/PROTOCOL.md across both desktop-rust/ and android-app/.
---

# Audio Protocol Spec

Always read `docs/PROTOCOL.md` before modifying packet framing, Opus codec setup, or Bluetooth RFCOMM UUIDs in either `desktop-rust/` or `android-app/`.

## Mandatory Invariants
1. **RFCOMM UUID:** `7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D` must match identically on Android (`UUID.fromString(...)`) and Windows (`GUID`).
2. **Audio Format:** `48000 Hz`, Mono (`1` channel), `10 ms` (`480` samples) or `20 ms` (`960` samples) frames, `OPUS_APPLICATION_VOIP` (or `RESTRICTED_LOWDELAY`).
3. **6-Byte Big-Endian Header:**
   - `[0..2]`: Magic `0xA1, 0x4D`
   - `[2..4]`: `seq: u16` (wrapping big-endian)
   - `[4..6]`: `len: u16` (big-endian, `0 <= len <= 1024`)
   - `[6..6+len]`: Opus payload
4. **Deframer Safety:** Scan byte-by-byte on desync; reject `len > 1024` as false sync; treat `len == 0` as keepalive/mute without dropping socket.
5. **Cross-Repo Rule:** Any change to header layout, magic bytes, UUID, or sample rate requires updating `docs/PROTOCOL.md`, `desktop-rust/`, and `android-app/` in the same commit.
