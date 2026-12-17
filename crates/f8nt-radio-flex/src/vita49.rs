//! VITA-49 wire framing for FlexRadio SmartSDR discovery, meters, and DAX RX/TX audio.

use std::collections::HashMap;

pub const FLEX_OUI: u32 = 0x001C2D;
pub const FLEX_INFO_CLASS: u16 = 0x534C;

pub const PCC_DISCOVERY: u16 = 0xFFFF;
pub const PCC_METER: u16 = 0x8002;
pub const PCC_DAX_AUDIO: u16 = 0x03E3;
pub const PCC_DAX_REDUCED_BW: u16 = 0x0123;

pub const DAX_SAMPLE_RATE: u32 = 24_000;
pub const DAX_FRAMES_PER_PACKET: usize = 128;
pub const DAX_TX_PACKET_BYTES: usize = 28 + DAX_FRAMES_PER_PACKET * 8; // 1052 bytes (263 words)

/// Parsed VITA-49 packet view.
#[derive(Debug, Clone)]
pub struct Vita49Packet<'a> {
    pub packet_type: u8,
    pub packet_count: u8,
    pub stream_id: Option<u32>,
    pub oui: Option<u32>,
    pub info_class: Option<u16>,
    pub packet_class: Option<u16>,
    pub payload: &'a [u8],
}

impl<'a> Vita49Packet<'a> {
    /// Parse a big-endian VITA-49 datagram dynamically respecting C/T/TSI/TSF bits.
    pub fn parse(buf: &'a [u8]) -> Option<Self> {
        if buf.len() < 4 {
            return None;
        }
        let w0 = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let packet_type = ((w0 >> 28) & 0x0F) as u8;
        let has_class_id = (w0 & (1 << 27)) != 0;
        let has_trailer = (w0 & (1 << 26)) != 0;
        let has_tsi = ((w0 >> 22) & 0x03) != 0;
        let has_tsf = ((w0 >> 20) & 0x03) != 0;
        let packet_count = ((w0 >> 16) & 0x0F) as u8;
        let total_bytes = ((w0 & 0xFFFF) as usize) * 4;
        if total_bytes < 4 || total_bytes > buf.len() {
            return None;
        }

        let has_stream_id = matches!(packet_type, 1 | 3 | 4 | 5);
        let mut off = 4usize;

        let stream_id = if has_stream_id {
            if off + 4 > total_bytes {
                return None;
            }
            let v = u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            off += 4;
            Some(v)
        } else {
            None
        };

        let (oui, info_class, packet_class) = if has_class_id {
            if off + 8 > total_bytes {
                return None;
            }
            let hi = u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]]);
            let lo = u32::from_be_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]);
            off += 8;
            (
                Some(hi & 0x00FF_FFFF),
                Some(((lo >> 16) & 0xFFFF) as u16),
                Some((lo & 0xFFFF) as u16),
            )
        } else {
            (None, None, None)
        };

        if has_tsi {
            off += 4;
        }
        if has_tsf {
            off += 8;
        }

        let payload_end = total_bytes.saturating_sub(if has_trailer { 4 } else { 0 });
        if off > payload_end {
            return None;
        }

        Some(Self {
            packet_type,
            packet_count,
            stream_id,
            oui,
            info_class,
            packet_class,
            payload: &buf[off..payload_end],
        })
    }

    pub fn is_flex(&self) -> bool {
        self.oui == Some(FLEX_OUI) && self.info_class == Some(FLEX_INFO_CLASS)
    }
}

/// Decode a FlexRadio DAX RX VITA-49 packet (`0x03E3` stereo f32 BE or `0x0123` mono i16 BE)
/// into mono `f32` samples at 24 kHz.
pub fn decode_dax_rx_audio(pkt: &Vita49Packet<'_>) -> Option<Vec<f32>> {
    if !pkt.is_flex() {
        return None;
    }
    match pkt.packet_class {
        Some(PCC_DAX_AUDIO) => {
            let mut out = Vec::with_capacity(pkt.payload.len() / 8);
            for frame in pkt.payload.chunks_exact(8) {
                let l = f32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]);
                let r = f32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]);
                out.push(0.5 * (l + r));
            }
            Some(out)
        }
        Some(PCC_DAX_REDUCED_BW) => {
            let mut out = Vec::with_capacity(pkt.payload.len() / 2);
            for c in pkt.payload.chunks_exact(2) {
                let s = i16::from_be_bytes([c[0], c[1]]) as f32 / 32768.0;
                out.push(s);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Encode up to 128 mono `f32` samples (at 24 kHz) into a standard 1,052-byte FlexRadio
/// VITA-49 DAX TX packet (`0x03E3`, 28-byte header + 128 big-endian stereo `f32` frames).
pub fn encode_dax_tx_packet(
    stream_id: u32,
    packet_count: u8,
    mono_samples: &[f32],
) -> [u8; DAX_TX_PACKET_BYTES] {
    let mut pkt = [0u8; DAX_TX_PACKET_BYTES];
    // packet_type=1 (IF Data w/ Stream ID), C=1, T=0, TSI=01 (UTC), TSF=10 (RealTime), size=263 words
    let w0: u32 = 0x1860_0107 | (((packet_count & 0x0F) as u32) << 16);
    pkt[0..4].copy_from_slice(&w0.to_be_bytes());
    pkt[4..8].copy_from_slice(&stream_id.to_be_bytes());
    pkt[8..12].copy_from_slice(&FLEX_OUI.to_be_bytes());
    let class_lo: u32 = ((FLEX_INFO_CLASS as u32) << 16) | (PCC_DAX_AUDIO as u32);
    pkt[12..16].copy_from_slice(&class_lo.to_be_bytes());
    // bytes 16..28 = zeroed timestamps

    let mut off = 28usize;
    for i in 0..DAX_FRAMES_PER_PACKET {
        let s = mono_samples.get(i).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
        let b = s.to_be_bytes();
        pkt[off..off + 4].copy_from_slice(&b);
        pkt[off + 4..off + 8].copy_from_slice(&b);
        off += 8;
    }
    pkt
}

/// Decode repeating `(meter_id, raw_i16)` pairs from a VITA-49 meter packet (`0x8002`).
pub fn decode_meter_records(pkt: &Vita49Packet<'_>) -> Option<Vec<(u16, i16)>> {
    if !pkt.is_flex() || pkt.packet_class != Some(PCC_METER) {
        return None;
    }
    let mut out = Vec::with_capacity(pkt.payload.len() / 4);
    for rec in pkt.payload.chunks_exact(4) {
        let id = u16::from_be_bytes([rec[0], rec[1]]);
        let raw = i16::from_be_bytes([rec[2], rec[3]]);
        out.push((id, raw));
    }
    Some(out)
}

/// Discovered FlexRadio transceiver from UDP 4992 VITA-49 discovery broadcast (`0xFFFF`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlexDiscovery {
    pub ip: String,
    pub port: u16,
    pub model: String,
    pub nickname: String,
    pub serial: String,
    pub version: String,
}

/// Parse a VITA-49 discovery payload (`key=value` ASCII string) into [`FlexDiscovery`].
pub fn parse_discovery_packet(pkt: &Vita49Packet<'_>) -> Option<FlexDiscovery> {
    if !pkt.is_flex() || pkt.packet_class != Some(PCC_DISCOVERY) {
        return None;
    }
    let text = std::str::from_utf8(pkt.payload).ok()?.trim_end_matches('\0');
    let mut map: HashMap<&str, &str> = HashMap::new();
    for tok in text.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=') {
            map.insert(k, v);
        }
    }
    let ip = map.get("ip")?.to_string();
    let port = map
        .get("port")
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(4992);
    Some(FlexDiscovery {
        ip,
        port,
        model: map.get("model").copied().unwrap_or("FlexRadio").to_string(),
        nickname: map.get("nickname").copied().unwrap_or("").to_string(),
        serial: map.get("serial").copied().unwrap_or("").to_string(),
        version: map.get("version").copied().unwrap_or("").to_string(),
    })
}

/// Helper to build a VITA-49 meter packet (useful in tests).
pub fn encode_meter_packet(records: &[(u16, i16)], packet_count: u8) -> Vec<u8> {
    let words = 7 + records.len();
    let mut buf = Vec::with_capacity(words * 4);
    let w0: u32 = 0x3860_0000 | (((packet_count & 0x0F) as u32) << 16) | (words as u32 & 0xFFFF);
    buf.extend_from_slice(&w0.to_be_bytes());
    buf.extend_from_slice(&0x7000_0000u32.to_be_bytes());
    buf.extend_from_slice(&FLEX_OUI.to_be_bytes());
    let class_lo: u32 = ((FLEX_INFO_CLASS as u32) << 16) | (PCC_METER as u32);
    buf.extend_from_slice(&class_lo.to_be_bytes());
    buf.extend_from_slice(&[0u8; 12]); // timestamps
    for &(id, raw) in records {
        buf.extend_from_slice(&id.to_be_bytes());
        buf.extend_from_slice(&raw.to_be_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dax_tx_and_rx_roundtrip() {
        let mut src = [0.0f32; DAX_FRAMES_PER_PACKET];
        for (i, s) in src.iter_mut().enumerate() {
            *s = ((i as f32) / 128.0) - 0.5;
        }
        let raw = encode_dax_tx_packet(0x8400_0000, 5, &src);
        assert_eq!(raw.len(), 1052);
        let pkt = Vita49Packet::parse(&raw).unwrap();
        assert_eq!(pkt.stream_id, Some(0x8400_0000));
        assert_eq!(pkt.packet_count, 5);
        assert_eq!(pkt.packet_class, Some(PCC_DAX_AUDIO));
        let decoded = decode_dax_rx_audio(&pkt).unwrap();
        assert_eq!(decoded.len(), 128);
        for (a, b) in src.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 1e-6);
        }
    }

    #[test]
    fn meter_packet_roundtrip() {
        let raw = encode_meter_packet(&[(16, 6400), (18, 192)], 3);
        let pkt = Vita49Packet::parse(&raw).unwrap();
        assert_eq!(pkt.packet_class, Some(PCC_METER));
        let recs = decode_meter_records(&pkt).unwrap();
        assert_eq!(recs, vec![(16, 6400), (18, 192)]);
    }

    #[test]
    fn discovery_packet_parse() {
        let payload = b"discovery_protocol_version=3.0.0.2 model=FLEX-6600 serial=1234-5678 nickname=Shack ip=192.168.1.42 port=4992 version=3.7.4.0\0";
        let pad = (4 - (payload.len() % 4)) % 4;
        let words = 7 + (payload.len() + pad) / 4;
        let mut buf = Vec::with_capacity(words * 4);
        let w0: u32 = 0x3860_0000 | (words as u32 & 0xFFFF);
        buf.extend_from_slice(&w0.to_be_bytes());
        buf.extend_from_slice(&0x0000_0800u32.to_be_bytes());
        buf.extend_from_slice(&FLEX_OUI.to_be_bytes());
        let class_lo: u32 = ((FLEX_INFO_CLASS as u32) << 16) | (PCC_DISCOVERY as u32);
        buf.extend_from_slice(&class_lo.to_be_bytes());
        buf.extend_from_slice(&[0u8; 12]);
        buf.extend_from_slice(payload);
        buf.resize(words * 4, 0);

        let pkt = Vita49Packet::parse(&buf).unwrap();
        let d = parse_discovery_packet(&pkt).unwrap();
        assert_eq!(d.ip, "192.168.1.42");
        assert_eq!(d.port, 4992);
        assert_eq!(d.model, "FLEX-6600");
        assert_eq!(d.nickname, "Shack");
    }
}
