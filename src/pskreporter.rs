//! Background PSK Reporter spot uploader (IPFIX over UDP to `report.pskreporter.info:4739`).
//!
//! Heard stations are queued by the app, de-duplicated per (call, band), and sent in
//! batches from a dedicated thread so networking never touches the TUI/DSP loops.

use std::collections::HashMap;
use std::net::{ToSocketAddrs, UdpSocket};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};

pub const DEFAULT_PSK_ENDPOINT: &str = "report.pskreporter.info:4739";
/// How often queued spots are flushed to the server.
const FLUSH_INTERVAL: Duration = Duration::from_secs(120);
/// Do not re-report the same call on the same band within this window.
const DEDUP_WINDOW: Duration = Duration::from_secs(600);
/// Max spots per UDP datagram (keeps packets well under typical MTU).
const MAX_SPOTS_PER_PACKET: usize = 20;

/// One heard station.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub call: String,
    pub grid: Option<String>,
    /// Absolute RF frequency in Hz (dial + audio offset).
    pub freq_hz: u64,
    pub snr_db: i32,
    pub mode: String,
    /// Unix seconds when heard.
    pub heard_unix: u32,
}

/// Static receiver identity included in every packet.
#[derive(Debug, Clone)]
pub struct StationInfo {
    pub call: String,
    pub grid: String,
    pub software: String,
}

enum Msg {
    Spot(Spot),
    Station(StationInfo),
}

/// Result of a flush, reported back to the UI event log.
#[derive(Debug, Clone)]
pub struct PskResult {
    pub ok: bool,
    pub detail: String,
}

pub struct PskReporter {
    tx: Sender<Msg>,
    pub result_rx: Receiver<PskResult>,
    _handle: JoinHandle<()>,
}

impl PskReporter {
    pub fn spawn() -> Self {
        Self::spawn_with_endpoint(DEFAULT_PSK_ENDPOINT.to_string())
    }

    pub fn spawn_with_endpoint(endpoint: String) -> Self {
        let (tx, rx) = bounded::<Msg>(512);
        let (res_tx, res_rx) = bounded::<PskResult>(16);
        let handle = thread::Builder::new()
            .name("psk-reporter".to_string())
            .spawn(move || worker(rx, res_tx, endpoint))
            .expect("spawn psk-reporter thread");
        Self {
            tx,
            result_rx: res_rx,
            _handle: handle,
        }
    }

    pub fn set_station(&self, call: String, grid: String) {
        let software = format!("F8nt {}", env!("CARGO_PKG_VERSION"));
        let _ = self.tx.try_send(Msg::Station(StationInfo { call, grid, software }));
    }

    pub fn submit(&self, spot: Spot) -> bool {
        self.tx.try_send(Msg::Spot(spot)).is_ok()
    }
}

fn worker(rx: Receiver<Msg>, res_tx: Sender<PskResult>, endpoint: String) {
    let session_id: u32 = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ (d.as_secs() as u32))
        .unwrap_or(0x1234_5678))
        | 1;
    let mut seq: u32 = 0;
    let mut station: Option<StationInfo> = None;
    let mut pending: Vec<Spot> = Vec::new();
    let mut seen: HashMap<(String, u64), Instant> = HashMap::new();
    let mut next_flush = Instant::now() + FLUSH_INTERVAL;

    loop {
        let wait = next_flush.saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(Msg::Station(s)) => station = Some(s),
            Ok(Msg::Spot(s)) => {
                let key = (s.call.clone(), s.freq_hz / 1_000_000);
                let now = Instant::now();
                let fresh = seen
                    .get(&key)
                    .map(|t| now.duration_since(*t) >= DEDUP_WINDOW)
                    .unwrap_or(true);
                if fresh {
                    seen.insert(key, now);
                    pending.push(s);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if Instant::now() < next_flush {
            continue;
        }
        next_flush = Instant::now() + FLUSH_INTERVAL;
        seen.retain(|_, t| t.elapsed() < DEDUP_WINDOW);
        if pending.is_empty() {
            continue;
        }
        let Some(st) = station.clone() else {
            pending.clear();
            continue;
        };
        let spots = std::mem::take(&mut pending);
        let res = send_spots(&endpoint, &st, &spots, session_id, &mut seq);
        let _ = res_tx.try_send(res);
    }
}

fn send_spots(
    endpoint: &str,
    st: &StationInfo,
    spots: &[Spot],
    session_id: u32,
    seq: &mut u32,
) -> PskResult {
    let addr = match endpoint.to_socket_addrs().ok().and_then(|mut a| a.next()) {
        Some(a) => a,
        None => {
            return PskResult {
                ok: false,
                detail: format!("cannot resolve {endpoint}"),
            }
        }
    };
    let sock = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            return PskResult {
                ok: false,
                detail: format!("udp bind failed: {e}"),
            }
        }
    };
    let now = unix_now();
    let mut sent = 0usize;
    for chunk in spots.chunks(MAX_SPOTS_PER_PACKET) {
        let pkt = build_packet(st, chunk, session_id, *seq, now);
        if let Err(e) = sock.send_to(&pkt, addr) {
            return PskResult {
                ok: false,
                detail: format!("send failed after {sent} spots: {e}"),
            };
        }
        *seq = seq.wrapping_add(chunk.len() as u32);
        sent += chunk.len();
    }
    PskResult {
        ok: true,
        detail: format!("reported {sent} heard stations"),
    }
}

pub fn unix_now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

const RX_TEMPLATE: [u8; 36] = [
    0x00, 0x03, 0x00, 0x24, 0x99, 0x92, 0x00, 0x03, 0x00, 0x00, //
    0x80, 0x02, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // receiverCallsign
    0x80, 0x04, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // receiverLocator
    0x80, 0x08, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // decodingSoftware
    0x00, 0x00,
];

const TX_TEMPLATE: [u8; 60] = [
    0x00, 0x02, 0x00, 0x3C, 0x99, 0x93, 0x00, 0x07, //
    0x80, 0x01, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // senderCallsign
    0x80, 0x05, 0x00, 0x04, 0x00, 0x00, 0x76, 0x8F, // frequency
    0x80, 0x06, 0x00, 0x01, 0x00, 0x00, 0x76, 0x8F, // sNR
    0x80, 0x0A, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // mode
    0x80, 0x03, 0xFF, 0xFF, 0x00, 0x00, 0x76, 0x8F, // senderLocator
    0x80, 0x0B, 0x00, 0x01, 0x00, 0x00, 0x76, 0x8F, // informationSource
    0x00, 0x96, 0x00, 0x04, // flowStartSeconds
];

fn put_str(buf: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(254);
    buf.push(n as u8);
    buf.extend_from_slice(&b[..n]);
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

/// Build one IPFIX datagram: header + templates + receiver record + spot records.
pub fn build_packet(st: &StationInfo, spots: &[Spot], session_id: u32, seq: u32, now: u32) -> Vec<u8> {
    let mut rx = vec![0x99, 0x92, 0, 0];
    put_str(&mut rx, &st.call);
    put_str(&mut rx, &st.grid);
    put_str(&mut rx, &st.software);
    pad4(&mut rx);
    let rx_len = rx.len() as u16;
    rx[2..4].copy_from_slice(&rx_len.to_be_bytes());

    let mut tx = vec![0x99, 0x93, 0, 0];
    for s in spots {
        put_str(&mut tx, &s.call);
        tx.extend_from_slice(&(s.freq_hz.min(u32::MAX as u64) as u32).to_be_bytes());
        tx.push(s.snr_db.clamp(-128, 127) as i8 as u8);
        put_str(&mut tx, &s.mode);
        put_str(&mut tx, s.grid.as_deref().unwrap_or(""));
        tx.push(1); // informationSource: automatically extracted
        tx.extend_from_slice(&s.heard_unix.to_be_bytes());
    }
    pad4(&mut tx);
    let tx_len = tx.len() as u16;
    tx[2..4].copy_from_slice(&tx_len.to_be_bytes());

    let total = 16 + RX_TEMPLATE.len() + TX_TEMPLATE.len() + rx.len() + tx.len();
    let mut pkt = Vec::with_capacity(total);
    pkt.extend_from_slice(&0x000Au16.to_be_bytes());
    pkt.extend_from_slice(&(total as u16).to_be_bytes());
    pkt.extend_from_slice(&now.to_be_bytes());
    pkt.extend_from_slice(&seq.to_be_bytes());
    pkt.extend_from_slice(&session_id.to_be_bytes());
    pkt.extend_from_slice(&RX_TEMPLATE);
    pkt.extend_from_slice(&TX_TEMPLATE);
    pkt.extend_from_slice(&rx);
    pkt.extend_from_slice(&tx);
    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> StationInfo {
        StationInfo {
            call: "N0TRG".into(),
            grid: "EM28".into(),
            software: "F8nt test".into(),
        }
    }

    fn spot(call: &str) -> Spot {
        Spot {
            call: call.into(),
            grid: Some("FN42".into()),
            freq_hz: 14_075_500,
            snr_db: -12,
            mode: "FT8".into(),
            heard_unix: 1_700_000_000,
        }
    }

    #[test]
    fn packet_lengths_are_consistent_and_aligned() {
        let p = build_packet(&st(), &[spot("K1ABC"), spot("W1AW/4")], 7, 3, 1_700_000_100);
        assert_eq!(u16::from_be_bytes([p[0], p[1]]), 10);
        assert_eq!(u16::from_be_bytes([p[2], p[3]]) as usize, p.len());
        assert_eq!(p.len() % 4, 0);
        assert_eq!(&p[8..12], &3u32.to_be_bytes());
        // Receiver data set follows the two templates.
        let off = 16 + RX_TEMPLATE.len() + TX_TEMPLATE.len();
        assert_eq!(&p[off..off + 2], &[0x99, 0x92]);
        let rx_len = u16::from_be_bytes([p[off + 2], p[off + 3]]) as usize;
        assert_eq!(&p[off + 4..off + 10], &[5, b'N', b'0', b'T', b'R', b'G']);
        assert_eq!(&p[off + rx_len..off + rx_len + 2], &[0x99, 0x93]);
        let tx_len = u16::from_be_bytes([p[off + rx_len + 2], p[off + rx_len + 3]]) as usize;
        assert_eq!(off + rx_len + tx_len, p.len());
    }

    #[test]
    fn spot_record_encodes_freq_snr_and_strings() {
        let p = build_packet(&st(), &[spot("K1ABC")], 1, 0, 0);
        let hay = &p[16 + RX_TEMPLATE.len() + TX_TEMPLATE.len()..];
        let needle = [&[5u8][..], b"K1ABC", &14_075_500u32.to_be_bytes(), &[(-12i8) as u8, 3]].concat();
        assert!(hay.windows(needle.len()).any(|w| w == needle.as_slice()));
    }

    #[test]
    fn send_spots_delivers_udp_datagram() {
        let srv = UdpSocket::bind("127.0.0.1:0").unwrap();
        srv.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let addr = srv.local_addr().unwrap();
        let mut seq = 0;
        let res = send_spots(&addr.to_string(), &st(), &[spot("K1ABC")], 9, &mut seq);
        assert!(res.ok, "{}", res.detail);
        assert_eq!(seq, 1);
        let mut buf = [0u8; 1500];
        let (n, _) = srv.recv_from(&mut buf).unwrap();
        assert_eq!(u16::from_be_bytes([buf[2], buf[3]]) as usize, n);
    }
}
