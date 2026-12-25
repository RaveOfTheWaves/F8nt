//! "Heard me": who is receiving my signal, from the public PSK Reporter MQTT feed.
//!
//! A tiny MQTT 3.1.1 subscriber (no extra dependencies) runs on its own thread and
//! subscribes to `pskr/filter/v2/+/+/<MYCALL>/#` on `mqtt.pskreporter.info`, i.e. only
//! reports whose *sender* is my callsign. Every report becomes a [`HeardSpot`] that the
//! TUI lists and plots on a world map.
//!
//! Privacy: the subscription (topic and client id) contains my callsign, and the plain
//! TCP port is used, so the feature is **opt-in** and off by default.
//!
//! Feed: <https://www.mqtt.pskreporter.info/> (PSK Reporter by Philip Gladstone, MQTT feed
//! by Tom Fanning M0LTE). Be polite: one connection, one narrow subscription, backoff.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender};

use crate::queue::grid_to_latlon;

pub const DEFAULT_HOST: &str = "mqtt.pskreporter.info";
/// Plain MQTT. (1884 is TLS; the feed carries only public data, but see the privacy note.)
pub const DEFAULT_PORT: u16 = 1883;
const KEEPALIVE_S: u16 = 60;
const BACKOFF_MIN: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(120);
const SUBSCRIBE_ID: u16 = 1;
/// How long reports stay in the roster.
pub const RETENTION_S: i64 = 3600;
/// Window used for the per-band summary.
pub const SUMMARY_WINDOW_S: i64 = 900;
const MAX_SPOTS: usize = 400;
const MAX_SEEN_SEQ: usize = 4096;

// ---------------------------------------------------------------- data

/// One station that reported hearing me.
#[derive(Debug, Clone, PartialEq)]
pub struct HeardSpot {
    /// The receiving (reporting) station.
    pub call: String,
    pub grid: String,
    pub snr_db: i32,
    pub band: String,
    pub mode: String,
    pub freq_hz: u64,
    pub time_unix: i64,
    pub lat: f64,
    pub lon: f64,
    pub dist_km: Option<f64>,
    pub bearing_deg: Option<f64>,
    /// US state or country of the reporter, from its grid.
    pub region: Option<&'static str>,
}

/// A decoded MQTT payload before geography is attached.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSpot {
    pub seq: Option<u64>,
    pub sender: String,
    pub receiver: String,
    pub receiver_grid: String,
    pub snr_db: i32,
    pub band: String,
    pub mode: String,
    pub freq_hz: u64,
    pub time_unix: i64,
}

#[derive(Debug, Clone)]
pub enum HeardEvent {
    /// Connection state change (`true` = subscribed and live).
    Status { live: bool, detail: String },
    Spot(RawSpot),
}

/// Parse one PSK Reporter MQTT JSON payload. Returns `None` if essential fields are missing.
pub fn parse_payload(payload: &[u8]) -> Option<RawSpot> {
    let v: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let n = |k: &str| v.get(k).and_then(|x| x.as_i64());
    Some(RawSpot {
        seq: v.get("sq").and_then(|x| x.as_u64()),
        sender: s("sc")?.to_ascii_uppercase(),
        receiver: s("rc")?.to_ascii_uppercase(),
        receiver_grid: s("rl").unwrap_or_default().to_ascii_uppercase(),
        snr_db: n("rp").unwrap_or(0) as i32,
        band: s("b").unwrap_or_default().to_ascii_uppercase(),
        mode: s("md").unwrap_or_default().to_ascii_uppercase(),
        freq_hz: n("f").unwrap_or(0).max(0) as u64,
        time_unix: n("t").unwrap_or(0),
    })
}

/// Topic filter for reports whose sender is `call` (`/` in a callsign is `.` in topics).
pub fn topic_for(call: &str) -> String {
    format!("pskr/filter/v2/+/+/{}/#", call.trim().to_ascii_uppercase().replace('/', "."))
}

/// Initial great-circle bearing from `a` to `b` in degrees (0 = north).
pub fn bearing_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (p1, p2) = (a.0.to_radians(), b.0.to_radians());
    let dl = (b.1 - a.1).to_radians();
    let y = dl.sin() * p2.cos();
    let x = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (p1, p2) = (a.0.to_radians(), b.0.to_radians());
    let dphi = p2 - p1;
    let dl = (b.1 - a.1).to_radians();
    let h = (dphi / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * 6371.0 * h.sqrt().asin()
}

/// Per-band summary over the recent window.
#[derive(Debug, Clone, PartialEq)]
pub struct BandSummary {
    pub band: String,
    pub reporters: usize,
    pub farthest_km: Option<f64>,
}

/// Roster of stations that heard me.
#[derive(Debug, Default)]
pub struct HeardStore {
    spots: Vec<HeardSpot>,
    seen_seq: HashSet<u64>,
    seen_order: VecDeque<u64>,
    /// Total reports accepted this session.
    pub total: u64,
}

impl HeardStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.spots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.spots.is_empty()
    }

    pub fn clear(&mut self) -> usize {
        let n = self.spots.len();
        self.spots.clear();
        self.seen_seq.clear();
        self.seen_order.clear();
        n
    }

    /// Add a report. `my_call` filters out anything not sent by me; `my_grid` gives distance.
    /// Returns true if the roster changed.
    pub fn add(&mut self, raw: &RawSpot, my_call: &str, my_grid: &str) -> bool {
        if !raw.sender.eq_ignore_ascii_case(my_call) || raw.receiver.eq_ignore_ascii_case(my_call) {
            return false;
        }
        // F8nt only transmits FT8/FT4; the feed also carries CW skimmer spots and other modes.
        if !matches!(raw.mode.as_str(), "FT8" | "FT4") {
            return false;
        }
        if let Some(sq) = raw.seq {
            if !self.seen_seq.insert(sq) {
                return false;
            }
            self.seen_order.push_back(sq);
            while self.seen_order.len() > MAX_SEEN_SEQ {
                if let Some(old) = self.seen_order.pop_front() {
                    self.seen_seq.remove(&old);
                }
            }
        }
        // Receiver locators can be 4, 6 or 8 characters; use at most 6.
        let g: String = raw.receiver_grid.chars().take(if raw.receiver_grid.len() >= 6 { 6 } else { 4 }).collect();
        let Some((lat, lon)) = grid_to_latlon(&g) else { return false };
        let me = grid_to_latlon(my_grid);
        let spot = HeardSpot {
            call: raw.receiver.clone(),
            grid: g,
            snr_db: raw.snr_db,
            band: raw.band.clone(),
            mode: raw.mode.clone(),
            freq_hz: raw.freq_hz,
            time_unix: raw.time_unix,
            lat,
            lon,
            dist_km: me.map(|m| distance_km(m, (lat, lon))),
            bearing_deg: me.map(|m| bearing_deg(m, (lat, lon))),
            region: crate::region::region_for(lat, lon),
        };
        self.total += 1;
        // One row per reporter / band / mode: keep the newest.
        if let Some(e) = self
            .spots
            .iter_mut()
            .find(|e| e.call == spot.call && e.band == spot.band && e.mode == spot.mode)
        {
            if spot.time_unix >= e.time_unix {
                *e = spot;
            }
        } else {
            self.spots.push(spot);
        }
        if self.spots.len() > MAX_SPOTS {
            self.spots.sort_by_key(|s| std::cmp::Reverse(s.time_unix));
            self.spots.truncate(MAX_SPOTS);
        }
        true
    }

    /// Drop reports older than [`RETENTION_S`].
    pub fn prune(&mut self, now_unix: i64) {
        self.spots.retain(|s| now_unix - s.time_unix <= RETENTION_S);
    }

    /// Newest first.
    pub fn sorted(&self) -> Vec<HeardSpot> {
        let mut v = self.spots.clone();
        v.sort_by(|a, b| b.time_unix.cmp(&a.time_unix).then_with(|| a.call.cmp(&b.call)));
        v
    }

    /// Distinct reporters and farthest distance per band over the last `window_s` seconds,
    /// busiest band first.
    pub fn band_summary(&self, now_unix: i64, window_s: i64) -> Vec<BandSummary> {
        let mut by: HashMap<&str, (HashSet<&str>, Option<f64>)> = HashMap::new();
        for s in self.spots.iter().filter(|s| now_unix - s.time_unix <= window_s) {
            let e = by.entry(s.band.as_str()).or_default();
            e.0.insert(s.call.as_str());
            if let Some(d) = s.dist_km {
                e.1 = Some(e.1.map_or(d, |m| m.max(d)));
            }
        }
        let mut v: Vec<BandSummary> = by
            .into_iter()
            .map(|(b, (c, d))| BandSummary { band: b.to_string(), reporters: c.len(), farthest_km: d })
            .collect();
        v.sort_by(|a, b| b.reporters.cmp(&a.reporters).then_with(|| a.band.cmp(&b.band)));
        v
    }
}

// ---------------------------------------------------------------- MQTT 3.1.1

fn push_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
    buf.extend_from_slice(s.as_bytes());
}

fn push_remaining_len(buf: &mut Vec<u8>, mut n: usize) {
    loop {
        let mut b = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            b |= 0x80;
        }
        buf.push(b);
        if n == 0 {
            break;
        }
    }
}

fn packet(first: u8, body: Vec<u8>) -> Vec<u8> {
    let mut p = vec![first];
    push_remaining_len(&mut p, body.len());
    p.extend(body);
    p
}

pub fn connect_packet(client_id: &str, keepalive_s: u16) -> Vec<u8> {
    let mut body = Vec::new();
    push_str(&mut body, "MQTT");
    body.push(4); // protocol level 3.1.1
    body.push(0x02); // clean session
    body.extend_from_slice(&keepalive_s.to_be_bytes());
    push_str(&mut body, client_id);
    packet(0x10, body)
}

pub fn subscribe_packet(packet_id: u16, topic: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&packet_id.to_be_bytes());
    push_str(&mut body, topic);
    body.push(0); // QoS 0
    packet(0x82, body)
}

const PINGREQ: [u8; 2] = [0xC0, 0x00];
const DISCONNECT: [u8; 2] = [0xE0, 0x00];

/// Topic and payload of a PUBLISH packet (`first` is the fixed-header byte).
pub fn parse_publish(first: u8, body: &[u8]) -> Option<(String, Vec<u8>)> {
    if body.len() < 2 {
        return None;
    }
    let tl = u16::from_be_bytes([body[0], body[1]]) as usize;
    let mut i = 2 + tl;
    let topic = std::str::from_utf8(body.get(2..i)?).ok()?.to_string();
    if (first >> 1) & 0x03 > 0 {
        i += 2; // packet identifier (we only subscribe at QoS 0, but be tolerant)
    }
    Some((topic, body.get(i..)?.to_vec()))
}

/// Read one packet. `Ok(None)` means the read timed out before any byte arrived.
fn read_packet(stream: &mut TcpStream) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut first = [0u8; 1];
    match stream.read(&mut first) {
        Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "broker closed the connection")),
        Ok(_) => {}
        Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(None),
        Err(e) => return Err(e),
    }
    let mut len = 0usize;
    let mut mult = 1usize;
    loop {
        let mut b = [0u8; 1];
        read_full(stream, &mut b)?;
        len += (b[0] & 0x7F) as usize * mult;
        if b[0] & 0x80 == 0 {
            break;
        }
        mult *= 128;
        if mult > 128 * 128 * 128 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad remaining length"));
        }
    }
    if len > 1 << 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized packet"));
    }
    let mut body = vec![0u8; len];
    read_full(stream, &mut body)?;
    Ok(Some((first[0], body)))
}

/// `read_exact` that tolerates the socket's short read timeout mid-packet.
fn read_full(stream: &mut TcpStream, buf: &mut [u8]) -> io::Result<()> {
    let mut off = 0;
    let mut stalls = 0;
    while off < buf.len() {
        match stream.read(&mut buf[off..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "broker closed the connection")),
            Ok(n) => {
                off += n;
                stalls = 0;
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                stalls += 1;
                if stalls > 15 {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "stalled mid-packet"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- client thread

/// Client timings; tests shorten them.
#[derive(Debug, Clone, Copy)]
struct Timings {
    /// MQTT keepalive. A PINGREQ goes out every half of this, and the session is dropped
    /// when a ping has had no traffic at all in reply for twice this.
    keepalive: Duration,
    /// Socket read timeout, and so how quickly the thread notices a stop request.
    read_tick: Duration,
    /// Longest wait for CONNACK, and for SUBACK.
    ack_timeout: Duration,
    backoff_min: Duration,
    backoff_max: Duration,
    /// A session that lasted longer than this resets the backoff.
    backoff_reset: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            keepalive: Duration::from_secs(u64::from(KEEPALIVE_S)),
            read_tick: Duration::from_secs(1),
            ack_timeout: Duration::from_secs(10),
            backoff_min: BACKOFF_MIN,
            backoff_max: BACKOFF_MAX,
            backoff_reset: Duration::from_secs(120),
        }
    }
}

/// Handle to the background subscriber. Dropping it stops the thread.
pub struct HeardMeClient {
    pub rx: Receiver<HeardEvent>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl HeardMeClient {
    pub fn spawn(call: &str) -> Self {
        Self::spawn_to(call, DEFAULT_HOST.to_string(), DEFAULT_PORT)
    }

    pub fn spawn_to(call: &str, host: String, port: u16) -> Self {
        Self::spawn_with(call, host, port, Timings::default())
    }

    fn spawn_with(call: &str, host: String, port: u16, timings: Timings) -> Self {
        let (tx, rx) = bounded::<HeardEvent>(1024);
        let stop = Arc::new(AtomicBool::new(false));
        let call = call.trim().to_ascii_uppercase();
        let stop2 = stop.clone();
        let handle = thread::Builder::new()
            .name("heard-me".to_string())
            .spawn(move || worker(&call, &host, port, timings, tx, stop2))
            .expect("spawn heard-me thread");
        Self { rx, stop, handle: Some(handle) }
    }

    /// A client with no connection, fed by the test.
    #[cfg(test)]
    pub(crate) fn detached(rx: Receiver<HeardEvent>) -> Self {
        Self { rx, stop: Arc::new(AtomicBool::new(false)), handle: None }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The worker notices within its 1 s read timeout; do not block the UI waiting for it.
        self.handle.take();
    }
}

impl Drop for HeardMeClient {
    fn drop(&mut self) {
        self.stop();
    }
}

fn status(tx: &Sender<HeardEvent>, live: bool, detail: impl Into<String>) {
    let _ = tx.try_send(HeardEvent::Status { live, detail: detail.into() });
}

fn worker(
    call: &str,
    host: &str,
    port: u16,
    timings: Timings,
    tx: Sender<HeardEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut backoff = timings.backoff_min;
    while !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        match session(call, host, port, &timings, &tx, &stop) {
            Ok(()) => return, // stopped on request
            Err(e) => status(&tx, false, format!("disconnected: {e}")),
        }
        // A session that stayed up for a while resets the backoff.
        if started.elapsed() > timings.backoff_reset {
            backoff = timings.backoff_min;
        }
        let until = Instant::now() + backoff;
        while Instant::now() < until {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let left = until.saturating_duration_since(Instant::now());
            thread::sleep(left.min(Duration::from_millis(250)));
        }
        backoff = (backoff * 2).min(timings.backoff_max);
    }
}

/// Check the SUBACK for our one subscription. `Ok(false)` if it acknowledges something else.
fn check_suback(body: &[u8]) -> io::Result<bool> {
    if body.len() < 3 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short SUBACK"));
    }
    if u16::from_be_bytes([body[0], body[1]]) != SUBSCRIBE_ID {
        return Ok(false);
    }
    match body[2] {
        0..=2 => Ok(true),
        0x80 => Err(io::Error::new(io::ErrorKind::PermissionDenied, "broker rejected the subscription")),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "bad SUBACK return code")),
    }
}

fn session(
    call: &str,
    host: &str,
    port: u16,
    timings: &Timings,
    tx: &Sender<HeardEvent>,
    stop: &AtomicBool,
) -> io::Result<()> {
    status(tx, false, format!("connecting to {host}:{port}"));
    let addr = (host, port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address for broker"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    stream.set_read_timeout(Some(timings.read_tick))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.set_nodelay(true).ok();

    let client_id = format!("F8nt-{}", call.replace('/', "."));
    let keepalive_s = u16::try_from(timings.keepalive.as_secs()).unwrap_or(u16::MAX);
    stream.write_all(&connect_packet(&client_id, keepalive_s))?;

    // Wait for CONNACK.
    let deadline = Instant::now() + timings.ack_timeout;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match read_packet(&mut stream)? {
            Some((0x20, body)) => {
                if body.get(1).copied().unwrap_or(0xFF) != 0 {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "broker refused the connection"));
                }
                break;
            }
            _ if Instant::now() > deadline => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no CONNACK"));
            }
            _ => {}
        }
    }

    let topic = topic_for(call);
    stream.write_all(&subscribe_packet(SUBSCRIBE_ID, &topic))?;
    let suback_deadline = Instant::now() + timings.ack_timeout;
    let mut subscribed = false;

    let mut last_ping = Instant::now();
    // When the oldest ping with nothing received since was sent. A half-open connection
    // still accepts writes, so silence after a ping is the only sign that it is dead.
    let mut unanswered: Option<Instant> = None;
    let silence_limit = timings.keepalive * 2;
    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = stream.write_all(&DISCONNECT);
            return Ok(());
        }
        if last_ping.elapsed() >= timings.keepalive / 2 {
            stream.write_all(&PINGREQ)?;
            last_ping = Instant::now();
            unanswered.get_or_insert(last_ping);
        }
        let packet = read_packet(&mut stream)?;
        if !subscribed && Instant::now() > suback_deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "no SUBACK"));
        }
        let Some((first, body)) = packet else {
            // Checked only after a read found nothing, so queued replies are never missed.
            if unanswered.is_some_and(|sent| sent.elapsed() >= silence_limit) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "no response from broker to ping"));
            }
            continue;
        };
        unanswered = None;
        match first >> 4 {
            3 => {
                if let Some((_topic, payload)) = parse_publish(first, &body) {
                    if let Some(raw) = parse_payload(&payload) {
                        // Drop on a full channel: a lagging UI must never stall the socket.
                        let _ = tx.try_send(HeardEvent::Spot(raw));
                    }
                }
            }
            9 if !subscribed && check_suback(&body)? => {
                subscribed = true;
                status(tx, true, format!("subscribed to {topic}"));
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn raw(seq: u64, rx: &str, grid: &str, band: &str, t: i64) -> RawSpot {
        RawSpot {
            seq: Some(seq),
            sender: "K1ABC".into(),
            receiver: rx.into(),
            receiver_grid: grid.into(),
            snr_db: -10,
            band: band.into(),
            mode: "FT8".into(),
            freq_hz: 14_074_000,
            time_unix: t,
        }
    }

    #[test]
    fn topic_and_payload_parsing() {
        assert_eq!(topic_for("k1abc"), "pskr/filter/v2/+/+/K1ABC/#");
        assert_eq!(topic_for("W1AW/4"), "pskr/filter/v2/+/+/W1AW.4/#");
        let p = br#"{"sq":7,"f":14074950,"md":"FT8","rp":-12,"t":1700000000,"sc":"k1abc","sl":"FN42","rc":"ja1xyz","rl":"pm95","sa":291,"ra":339,"b":"20m"}"#;
        let r = parse_payload(p).unwrap();
        assert_eq!(r.sender, "K1ABC");
        assert_eq!(r.receiver, "JA1XYZ");
        assert_eq!(r.receiver_grid, "PM95");
        assert_eq!((r.snr_db, r.band.as_str(), r.freq_hz, r.seq), (-12, "20M", 14_074_950, Some(7)));
        assert!(parse_payload(b"not json").is_none());
        assert!(parse_payload(br#"{"sc":"K1ABC"}"#).is_none());
    }

    #[test]
    fn packet_encoding() {
        let c = connect_packet("F8nt-K1ABC", 60);
        assert_eq!(c[0], 0x10);
        assert_eq!(&c[2..8], &[0, 4, b'M', b'Q', b'T', b'T']);
        assert_eq!(c[8], 4);
        let s = subscribe_packet(1, "a/#");
        assert_eq!(s, vec![0x82, 8, 0, 1, 0, 3, b'a', b'/', b'#', 0]);
        let mut long = Vec::new();
        push_remaining_len(&mut long, 321);
        assert_eq!(long, vec![0xC1, 0x02]);
        let (t, pl) = parse_publish(0x30, &[0, 1, b't', b'h', b'i']).unwrap();
        assert_eq!((t.as_str(), pl.as_slice()), ("t", &b"hi"[..]));
    }

    #[test]
    fn store_dedupes_filters_and_summarizes() {
        let mut st = HeardStore::new();
        assert!(st.add(&raw(1, "JA1XYZ", "PM95", "20M", 1000), "K1ABC", "FN42"));
        assert!(!st.add(&raw(1, "JA1XYZ", "PM95", "20M", 1000), "K1ABC", "FN42"), "same sq");
        assert!(!st.add(&raw(2, "K1ABC", "FN42", "20M", 1000), "K1ABC", "FN42"), "self report");
        let mut other = raw(3, "G4ABC", "IO91", "20M", 1010);
        other.sender = "W1AW".into();
        assert!(!st.add(&other, "K1ABC", "FN42"), "not my signal");
        let mut cw = raw(9, "VE7RU", "CN88", "20M", 1010);
        cw.mode = "CW".into();
        assert!(!st.add(&cw, "K1ABC", "FN42"), "CW skimmer spots are not FT8/FT4");
        // Newer report from the same station/band replaces the row.
        assert!(st.add(&raw(4, "JA1XYZ", "PM95", "20M", 1100), "K1ABC", "FN42"));
        assert!(st.add(&raw(5, "G4ABC", "IO91", "40M", 1050), "K1ABC", "FN42"));
        assert_eq!(st.len(), 2);
        let v = st.sorted();
        assert_eq!(v[0].call, "JA1XYZ");
        assert!(v[0].dist_km.unwrap() > 9000.0, "Japan is far from New England");
        assert!(v[0].bearing_deg.is_some());
        let sum = st.band_summary(1200, 900);
        assert_eq!(sum.len(), 2);
        st.prune(1000 + RETENTION_S + 200);
        assert!(st.is_empty());
    }

    #[test]
    fn bearing_is_sane() {
        let b = bearing_deg((0.0, 0.0), (10.0, 0.0));
        assert!(b < 1.0 || b > 359.0);
        let e = bearing_deg((0.0, 0.0), (0.0, 10.0));
        assert!((e - 90.0).abs() < 1.0);
    }

    /// A throwaway local broker: accepts CONNECT, answers CONNACK/SUBACK, publishes one spot.
    #[test]
    fn client_subscribes_and_receives_a_spot() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let broker = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let (first, _) = read_packet(&mut s).unwrap().unwrap();
            assert_eq!(first, 0x10, "CONNECT");
            s.write_all(&[0x20, 2, 0, 0]).unwrap();
            let (first, body) = read_packet(&mut s).unwrap().unwrap();
            assert_eq!(first, 0x82, "SUBSCRIBE");
            let tl = u16::from_be_bytes([body[2], body[3]]) as usize;
            assert_eq!(std::str::from_utf8(&body[4..4 + tl]).unwrap(), "pskr/filter/v2/+/+/K1ABC/#");
            s.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
            let topic = "pskr/filter/v2/20m/FT8/K1ABC/JA1XYZ/FN42/PM95/291/339";
            let payload = br#"{"sq":1,"f":14074950,"md":"FT8","rp":-9,"t":1700000000,"sc":"K1ABC","sl":"FN42","rc":"JA1XYZ","rl":"PM95","b":"20m"}"#;
            let mut body = Vec::new();
            push_str(&mut body, topic);
            body.extend_from_slice(payload);
            s.write_all(&packet(0x30, body)).unwrap();
            thread::sleep(Duration::from_millis(500));
        });
        let client = HeardMeClient::spawn_to("K1ABC", "127.0.0.1".into(), port);
        let mut live = false;
        let mut spot = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && spot.is_none() {
            match client.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(HeardEvent::Status { live: l, .. }) => live |= l,
                Ok(HeardEvent::Spot(s)) => spot = Some(s),
                Err(_) => {}
            }
        }
        assert!(live, "should report subscribed");
        let s = spot.expect("spot delivered");
        assert_eq!((s.receiver.as_str(), s.snr_db), ("JA1XYZ", -9));
        drop(client);
        broker.join().unwrap();
    }

    fn fast() -> Timings {
        Timings {
            keepalive: Duration::from_millis(200),
            read_tick: Duration::from_millis(20),
            ack_timeout: Duration::from_secs(2),
            backoff_min: Duration::from_millis(50),
            backoff_max: Duration::from_millis(100),
            backoff_reset: Duration::from_secs(60),
        }
    }

    fn mock_listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        (listener, port)
    }

    /// Accept one client, answer CONNECT and read its SUBSCRIBE.
    fn accept_subscriber(listener: &TcpListener) -> TcpStream {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut s = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) => assert!(Instant::now() < deadline, "no client: {e}"),
            }
            thread::sleep(Duration::from_millis(5));
        };
        s.set_nonblocking(false).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert_eq!(read_packet(&mut s).unwrap().unwrap().0, 0x10, "CONNECT");
        s.write_all(&[0x20, 2, 0, 0]).unwrap();
        assert_eq!(read_packet(&mut s).unwrap().unwrap().0, 0x82, "SUBSCRIBE");
        s
    }

    /// Events up to and including the first one matching `done`.
    fn events_until(client: &HeardMeClient, done: impl Fn(&HeardEvent) -> bool) -> Vec<HeardEvent> {
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(ev) = client.rx.recv_timeout(Duration::from_millis(50)) {
                let stop = done(&ev);
                seen.push(ev);
                if stop {
                    return seen;
                }
            }
        }
        panic!("expected event never arrived; saw {seen:?}");
    }

    fn is_live(ev: &HeardEvent) -> bool {
        matches!(ev, HeardEvent::Status { live: true, .. })
    }

    fn is_down(ev: &HeardEvent, why: &str) -> bool {
        matches!(ev, HeardEvent::Status { live: false, detail } if detail.contains(why))
    }

    #[test]
    fn half_open_connection_is_dropped_and_reconnected() {
        let (listener, port) = mock_listener();
        let client = HeardMeClient::spawn_with("K1ABC", "127.0.0.1".into(), port, fast());
        let mut first = accept_subscriber(&listener);
        first.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        events_until(&client, is_live);
        // Say nothing more, but keep the socket open so the client's writes succeed.
        let silent_since = Instant::now();
        events_until(&client, |e| is_down(e, "no response from broker"));
        assert!(silent_since.elapsed() >= fast().keepalive * 2, "dropped too eagerly");
        let mut second = accept_subscriber(&listener);
        second.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        events_until(&client, is_live);
    }

    #[test]
    fn quiet_feed_that_answers_pings_stays_live() {
        let (listener, port) = mock_listener();
        let timings = Timings { keepalive: Duration::from_millis(500), ..fast() };
        let client = HeardMeClient::spawn_with("K1ABC", "127.0.0.1".into(), port, timings);
        let mut s = accept_subscriber(&listener);
        s.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        events_until(&client, is_live);
        let until = Instant::now() + timings.keepalive * 5;
        let mut pings = 0;
        while Instant::now() < until {
            assert_eq!(read_packet(&mut s).unwrap().unwrap().0, 0xC0, "PINGREQ");
            s.write_all(&[0xD0, 0]).unwrap();
            pings += 1;
        }
        assert!(pings >= 5);
        let after: Vec<_> = client.rx.try_iter().collect();
        assert!(after.is_empty(), "session should be undisturbed: {after:?}");
    }

    #[test]
    fn rejected_subscription_is_never_live_and_retries() {
        let (listener, port) = mock_listener();
        let client = HeardMeClient::spawn_with("K1ABC", "127.0.0.1".into(), port, fast());
        for _ in 0..2 {
            let mut s = accept_subscriber(&listener);
            s.write_all(&[0x90, 3, 0, 1, 0x80]).unwrap();
            let seen = events_until(&client, |e| is_down(e, "rejected the subscription"));
            assert!(!seen.iter().any(is_live), "{seen:?}");
        }
    }

    #[test]
    fn publish_before_suback_is_delivered_but_not_live_yet() {
        let (listener, port) = mock_listener();
        let timings = Timings { keepalive: Duration::from_secs(5), ..fast() };
        let client = HeardMeClient::spawn_with("K1ABC", "127.0.0.1".into(), port, timings);
        let mut s = accept_subscriber(&listener);
        let mut body = Vec::new();
        push_str(&mut body, "t");
        body.extend_from_slice(br#"{"sc":"K1ABC","rc":"JA1XYZ"}"#);
        s.write_all(&packet(0x30, body)).unwrap();
        let seen = events_until(&client, |e| matches!(e, HeardEvent::Spot(_)));
        assert!(!seen.iter().any(is_live), "{seen:?}");
        s.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        events_until(&client, is_live);
    }

    #[test]
    fn missing_suback_times_out() {
        let (listener, port) = mock_listener();
        let timings = Timings { ack_timeout: Duration::from_millis(200), ..fast() };
        let client = HeardMeClient::spawn_with("K1ABC", "127.0.0.1".into(), port, timings);
        let _s = accept_subscriber(&listener);
        let seen = events_until(&client, |e| is_down(e, "no SUBACK"));
        assert!(!seen.iter().any(is_live), "{seen:?}");
    }
}
