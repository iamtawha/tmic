//! Binary wire protocol and stream deframer matching `docs/PROTOCOL.md`.

/// Fixed 2-byte sync header (`"AM"` with high bit).
pub const MAGIC: [u8; 2] = [0xA1, 0x4D];

/// Header size in bytes: 2 (magic) + 2 (seq) + 2 (len).
pub const HEADER_LEN: usize = 6;

/// Maximum allowed Opus payload length in bytes.
pub const MAX_OPUS_PAYLOAD: usize = 1024;

/// Locked audio sample rate (48 kHz).
pub const SAMPLE_RATE: u32 = 48_000;

/// Locked channel count (Mono).
#[allow(dead_code)]
pub const CHANNELS: u16 = 1;

/// 10 ms frame size in samples at 48 kHz.
#[allow(dead_code)]
pub const FRAME_SAMPLES_10MS: usize = 480;

/// 20 ms frame size in samples at 48 kHz.
pub const FRAME_SAMPLES_20MS: usize = 960;

/// Custom 128-bit Bluetooth RFCOMM Service UUID (`7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D`).
pub const RFCOMM_SERVICE_UUID_STR: &str = "7A9C3E10-4B2D-4F8A-9C1E-2D3F4A5B6C7D";

/// Default UDP (Wi-Fi) and TCP (USB ADB) port.
pub const DEFAULT_NET_PORT: u16 = 48_110;

/// mDNS service type for zero-config Wi-Fi LAN discovery.
pub const MDNS_SERVICE_TYPE: &str = "_airmic._udp.local.";

/// Decoded packet view from the stream deframer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub seq: u16,
    pub payload: Vec<u8>,
}

/// Incremental byte-stream deframer for Bluetooth RFCOMM.
pub struct StreamDeframer {
    buf: Vec<u8>,
}

impl StreamDeframer {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    /// Clears buffered bytes on socket reconnect.
    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// Appends newly received bytes from the stream socket.
    pub fn push_bytes(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Extracts the next valid framed packet, resyncing byte-by-byte on corruption.
    pub fn next_packet(&mut self) -> Option<Packet> {
        loop {
            if self.buf.len() < HEADER_LEN {
                return None;
            }

            // Locate magic header
            if self.buf[0] != MAGIC[0] || self.buf[1] != MAGIC[1] {
                if let Some(pos) = self.buf.windows(2).position(|w| w == MAGIC) {
                    self.buf.drain(..pos);
                } else {
                    // Keep last byte in case it is MAGIC[0]
                    let keep = usize::from(*self.buf.last().unwrap_or(&0) == MAGIC[0]);
                    let drain_len = self.buf.len() - keep;
                    self.buf.drain(..drain_len);
                    return None;
                }
            }

            if self.buf.len() < HEADER_LEN {
                return None;
            }

            let seq = u16::from_be_bytes([self.buf[2], self.buf[3]]);
            let payload_len = u16::from_be_bytes([self.buf[4], self.buf[5]]) as usize;

            if payload_len > MAX_OPUS_PAYLOAD {
                // False sync: discard first magic byte and rescan
                self.buf.drain(..1);
                continue;
            }

            let total_len = HEADER_LEN + payload_len;
            if self.buf.len() < total_len {
                return None;
            }

            let payload = self.buf[HEADER_LEN..total_len].to_vec();
            self.buf.drain(..total_len);
            return Some(Packet { seq, payload });
        }
    }
}

impl Default for StreamDeframer {
    fn default() -> Self {
        Self::new()
    }
}

/// Parses a single datagram packet (used by UDP Wi-Fi transport).
pub fn parse_datagram_packet(data: &[u8]) -> Option<Packet> {
    if data.len() < HEADER_LEN || data[0] != MAGIC[0] || data[1] != MAGIC[1] {
        return None;
    }
    let seq = u16::from_be_bytes([data[2], data[3]]);
    let payload_len = u16::from_be_bytes([data[4], data[5]]) as usize;
    if payload_len > MAX_OPUS_PAYLOAD || data.len() < HEADER_LEN + payload_len {
        return None;
    }
    Some(Packet {
        seq,
        payload: data[HEADER_LEN..HEADER_LEN + payload_len].to_vec(),
    })
}

/// Encodes a packet into wire format (used in tests and control frames).
#[allow(dead_code)]
pub fn encode_packet(seq: u16, payload: &[u8]) -> Vec<u8> {
    let len = payload.len().min(MAX_OPUS_PAYLOAD) as u16;
    let mut out = Vec::with_capacity(HEADER_LEN + len as usize);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&payload[..len as usize]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deframes_split_packets() {
        let mut deframer = StreamDeframer::new();
        let p1 = encode_packet(1, &[10, 20, 30]);
        let p2 = encode_packet(2, &[40, 50]);

        deframer.push_bytes(&p1[..4]);
        assert!(deframer.next_packet().is_none());

        deframer.push_bytes(&p1[4..]);
        deframer.push_bytes(&p2);

        assert_eq!(
            deframer.next_packet(),
            Some(Packet {
                seq: 1,
                payload: vec![10, 20, 30]
            })
        );
        assert_eq!(
            deframer.next_packet(),
            Some(Packet {
                seq: 2,
                payload: vec![40, 50]
            })
        );
        assert!(deframer.next_packet().is_none());
    }

    #[test]
    fn resyncs_past_garbage_and_false_magic() {
        let mut deframer = StreamDeframer::new();
        // Garbage + false magic with oversized len (0xFFFF) + valid packet
        deframer.push_bytes(&[0x00, 0xFF, 0xA1, 0x4D, 0x00, 0x01, 0xFF, 0xFF]);
        let valid = encode_packet(42, &[7, 8, 9]);
        deframer.push_bytes(&valid);

        assert_eq!(
            deframer.next_packet(),
            Some(Packet {
                seq: 42,
                payload: vec![7, 8, 9]
            })
        );
    }

    #[test]
    fn handles_keepalive_zero_length() {
        let mut deframer = StreamDeframer::new();
        deframer.push_bytes(&encode_packet(99, &[]));
        assert_eq!(
            deframer.next_packet(),
            Some(Packet {
                seq: 99,
                payload: vec![]
            })
        );
    }

    #[test]
    fn parses_udp_datagram_packet() {
        let raw = encode_packet(7, &[1, 2, 3, 4]);
        assert_eq!(
            parse_datagram_packet(&raw),
            Some(Packet {
                seq: 7,
                payload: vec![1, 2, 3, 4]
            })
        );
        assert!(parse_datagram_packet(&[0x00, 0x01]).is_none());
    }
}
