# AirMic Wire Protocol Specification

> **Single Source of Truth:** Both `desktop-rust/` and `android-app/` MUST strictly conform to this specification.

## 1. Bluetooth Classic RFCOMM Service Identity

- **Service Name:** `AirMic Audio Stream`
- **Custom RFCOMM Service UUID (128-bit):**
  ```
  7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D
  ```
- **Transport Mode:** Bluetooth Classic RFCOMM / SPP (byte-stream socket). Do **NOT** use HFP/SCO.

## 2. Locked Opus Audio Parameters

| Parameter | Value | Notes |
| :--- | :--- | :--- |
| **Sample Rate** | `48000 Hz` | Native Oboe & RNNoise (`nnnoiseless`) rate |
| **Channels** | `1` (Mono) | Voice capture |
| **Frame Duration** | `10 ms` (default) or `20 ms` | `480` samples @ 10ms; `960` samples @ 20ms |
| **Application Mode** | `OPUS_APPLICATION_VOIP` (or `OPUS_APPLICATION_RESTRICTED_LOWDELAY`) | Ultra-low algorithmic delay |
| **Bitrate** | `32000` – `64000 bps` (default `48000 bps` VBR) | High speech clarity over RFCOMM |
| **DTX / FEC** | DTX: `false` (or `true` optional), Inband FEC: `false` (RFCOMM is reliable) | RFCOMM guarantees ordered delivery |

## 3. Binary Packet Framing (Byte-Stream Safe)

Because Bluetooth RFCOMM is a continuous byte stream (not message-delimited), every audio packet MUST be framed with a fixed 6-byte header:

```
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|      Magic (0xA1, 0x4D)       |        Sequence Number        |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
|       Payload Length (N)      |   Opus Payload (N bytes)...   |
+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+-+
```

### Header Fields (Big-Endian / Network Byte Order)

| Offset | Size | Field | Type | Description |
| :--- | :--- | :--- | :--- | :--- |
| `0` | `2 bytes` | `magic` | `[u8; 2]` | Fixed sync bytes: `0xA1`, `0x4D` (`"AM"` with high bit) |
| `2` | `2 bytes` | `seq` | `u16` (BE) | Wrapping sequence counter (`0..=65535`), increments by `1` per frame |
| `4` | `2 bytes` | `len` | `u16` (BE) | Byte length `N` of the Opus payload (`1 <= N <= 1024`) |
| `6` | `N bytes` | `payload` | `[u8; N]` | Raw Opus-encoded frame (or control/keepalive if `N == 0` in future) |

### Validation & Deframing Rules
1. **Sync Search:** Reader scans for `0xA1, 0x4D`. If misaligned, advance byte-by-byte until magic matches.
2. **Length Bounds:** `MAX_OPUS_PAYLOAD = 1024` bytes. If `len > 1024`, treat as false sync, discard `0xA1`, and rescan.
3. **Keepalive / Mute:** `len == 0` MAY be sent as a heartbeat/muted frame; receiver feeds silence or skips decode without dropping connection.
4. **Sequence Gap:** On UDP (Phase 2), `seq` gaps trigger Opus PLC (`decode(..., None, false)`). On RFCOMM (Phase 1), `seq` verifies framing integrity.
