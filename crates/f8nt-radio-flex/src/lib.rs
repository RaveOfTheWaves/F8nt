//! FlexRadio SmartSDR (TCP/IP control + VITA-49 DAX RX/TX audio & meters) driver for F8nt.
//!
//! Implements [`f8nt_radio::RadioDriver`] for FLEX-6000 / FLEX-8000 series transceivers
//! running SmartSDR v2/v3/v4, without requiring external CAT/DAX virtual audio drivers.

pub mod protocol;
pub mod vita49;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{SocketAddr, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use f8nt_radio::{resample_linear, RadioCommand, RadioDriver, RadioEvent, RadioHandle, RadioState};

use crate::protocol::{
    dbm_to_watts, parse_kv_pairs, parse_line, parse_meter_list, scale_meter_raw, MeterDef,
    SmartSdrLine,
};
use crate::vita49::{
    decode_dax_rx_audio, decode_meter_records, encode_dax_tx_packet, parse_discovery_packet,
    FlexDiscovery, Vita49Packet, DAX_FRAMES_PER_PACKET, DAX_SAMPLE_RATE,
};

pub const DEFAULT_FLEX_PORT: u16 = 4992;
pub const DEFAULT_FLEX_UDP_TX_PORT: u16 = 4991;

/// Configuration for the FlexRadio SmartSDR backend.
#[derive(Debug, Clone)]
pub struct FlexConfig {
    /// Radio IP/hostname, or empty / `"auto"` to auto-discover via UDP port 4992.
    pub host: String,
    /// SmartSDR TCP API port (default `4992`).
    pub port: u16,
    /// Radio VITA-49 UDP receive port for DAX TX packets (default `4991`).
    pub udp_tx_port: u16,
    /// Target slice index (default `0` = Slice A).
    pub slice: u32,
    /// DAX RX channel number (`1..=8`, default `1`).
    pub dax_channel: u8,
    /// Optional MultiFLEX GUI client UUID for `client bind client_id=<uuid>`.
    pub client_id: Option<String>,
    /// Initial dial frequency in Hz.
    pub initial_freq_hz: u64,
}

impl Default for FlexConfig {
    fn default() -> Self {
        Self {
            host: "auto".to_string(),
            port: DEFAULT_FLEX_PORT,
            udp_tx_port: DEFAULT_FLEX_UDP_TX_PORT,
            slice: 0,
            dax_channel: 1,
            client_id: None,
            initial_freq_hz: 14_074_000,
        }
    }
}

/// [`RadioDriver`] implementation for FlexRadio SmartSDR.
#[derive(Debug, Clone)]
pub struct FlexDriver {
    cfg: FlexConfig,
}

impl FlexDriver {
    pub fn new(cfg: FlexConfig) -> Self {
        Self { cfg }
    }
}

impl RadioDriver for FlexDriver {
    fn id(&self) -> &'static str {
        "flex"
    }

    fn display_name(&self) -> &'static str {
        "FlexRadio SmartSDR"
    }

    fn spawn(&self) -> RadioHandle {
        spawn(self.cfg.clone())
    }
}

/// Spawn the FlexRadio SmartSDR worker thread directly.
pub fn spawn(cfg: FlexConfig) -> RadioHandle {
    RadioHandle::spawn_worker("radio-flex", move |cmd_rx, evt_tx| {
        run_flex_loop(cfg, cmd_rx, evt_tx);
    })
}

/// Listen on UDP port 4992 for FlexRadio VITA-49 discovery broadcasts for up to `timeout`.
pub fn discover_first(timeout: Duration) -> Option<FlexDiscovery> {
    let sock = UdpSocket::bind(("0.0.0.0", DEFAULT_FLEX_PORT)).ok()?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some(pkt) = Vita49Packet::parse(&buf[..n]) {
                if let Some(d) = parse_discovery_packet(&pkt) {
                    return Some(d);
                }
            }
        }
    }
    None
}

fn run_flex_loop(
    cfg: FlexConfig,
    cmd_rx: Receiver<RadioCommand>,
    evt_tx: Sender<RadioEvent>,
) {
    let mut state = RadioState {
        backend_name: format!("Flex ({})", cfg.host),
        connected: false,
        device_info: "Connecting...".to_string(),
        dial_freq_hz: cfg.initial_freq_hz,
        rf_mode: "DIGU".to_string(),
        ptt: false,
        s_meter_dbm: None,
        tx_drive_pct: None,
        tx_power_w: None,
        tx_swr: None,
        audio_sample_rate: DAX_SAMPLE_RATE,
        last_error: None,
    };
    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));

    let mut backoff_ms = 500u64;

    loop {
        match cmd_rx.try_recv() {
            Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
            _ => {}
        }

        // Resolve host via UDP discovery if set to empty or "auto"
        let (target_ip, target_port) = if cfg.host.trim().is_empty()
            || cfg.host.eq_ignore_ascii_case("auto")
        {
            let _ = evt_tx.send(RadioEvent::Log(
                "Flex: listening on UDP 4992 for SmartSDR radio discovery...".into(),
            ));
            match discover_first(Duration::from_secs(3)) {
                Some(d) => {
                    let label = if d.nickname.is_empty() {
                        d.model.clone()
                    } else {
                        format!("{} ({})", d.model, d.nickname)
                    };
                    state.device_info = label;
                    state.backend_name = format!("Flex ({}:{})", d.ip, d.port);
                    let _ = evt_tx.send(RadioEvent::Log(format!(
                        "Flex: discovered {} at {}:{}",
                        state.device_info, d.ip, d.port
                    )));
                    (d.ip, d.port)
                }
                None => {
                    state.last_error = Some("No FlexRadio discovered on UDP 4992".into());
                    state.device_info = "Not found".into();
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                    thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(5_000);
                    continue;
                }
            }
        } else {
            (cfg.host.clone(), cfg.port)
        };

        let addr = format!("{target_ip}:{target_port}");
        let _ = evt_tx.send(RadioEvent::Log(format!("Flex: connecting to {addr} ...")));

        match TcpStream::connect(&addr) {
            Ok(stream) => {
                backoff_ms = 500;
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(15)));

                let shutdown = run_connected_session(
                    stream,
                    &target_ip,
                    &cfg,
                    &mut state,
                    &cmd_rx,
                    &evt_tx,
                );
                if shutdown {
                    return;
                }

                state.connected = false;
                state.ptt = false;
                state.device_info = "Disconnected".to_string();
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::Log(
                    "Flex: disconnected, reconnecting...".into(),
                ));
            }
            Err(e) => {
                state.connected = false;
                state.last_error = Some(e.to_string());
                state.device_info = "Offline".to_string();
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::Log(format!("Flex: connect failed: {e}")));
            }
        }

        let deadline = Instant::now() + Duration::from_millis(backoff_ms);
        while Instant::now() < deadline {
            match cmd_rx.try_recv() {
                Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                _ => thread::sleep(Duration::from_millis(50)),
            }
        }
        backoff_ms = (backoff_ms * 2).min(5_000);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingCmd {
    MeterList,
    CreateDaxRxV3,
    CreateDaxRxV2,
    CreateDaxTxV3,
    CreateDaxTxV2,
}

fn send_cmd(
    writer: &mut TcpStream,
    seq: &mut u32,
    cmd: &str,
) -> std::io::Result<u32> {
    let s = *seq;
    *seq = seq.wrapping_add(1);
    write!(writer, "C{s}|{cmd}\n")?;
    writer.flush()?;
    Ok(s)
}

fn run_connected_session(
    tcp: TcpStream,
    radio_ip: &str,
    cfg: &FlexConfig,
    state: &mut RadioState,
    cmd_rx: &Receiver<RadioCommand>,
    evt_tx: &Sender<RadioEvent>,
) -> bool {
    let Ok(mut writer) = tcp.try_clone() else {
        return false;
    };
    let mut reader = BufReader::new(tcp);

    // Bind local ephemeral UDP socket for incoming VITA-49 DAX RX audio + meters,
    // and also use it to send DAX TX packets to `<radio_ip>:<udp_tx_port>`.
    let Ok(udp) = UdpSocket::bind("0.0.0.0:0") else {
        let _ = evt_tx.send(RadioEvent::Log("Flex: failed to bind local UDP socket".into()));
        return false;
    };
    let local_udp_port = udp.local_addr().map(|a| a.port()).unwrap_or(0);
    let _ = udp.set_nonblocking(true);
    let tx_udp_addr: Option<SocketAddr> = format!("{radio_ip}:{}", cfg.udp_tx_port).parse().ok();

    state.connected = true;
    state.last_error = None;
    if state.device_info == "Connecting..." || state.device_info == "Offline" {
        state.device_info = "SmartSDR".to_string();
    }
    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
    let _ = evt_tx.send(RadioEvent::Log(format!(
        "Flex: connected to {radio_ip}:{} (local UDP :{local_udp_port})",
        cfg.port
    )));

    let mut seq: u32 = 1;
    let mut pending: HashMap<u32, PendingCmd> = HashMap::new();
    let mut meters: HashMap<u16, MeterDef> = HashMap::new();
    let mut fwd_meter_id: Option<u16> = None;
    let mut swr_meter_id: Option<u16> = None;
    let mut s_meter_id: Option<u16> = None;
    let mut dax_rx_stream_id: Option<u32> = None;
    let mut dax_tx_stream_id: Option<u32> = None;

    // Initial registration, subscriptions, and DAX stream creation
    let init_cmds = [
        "client program F8nt".to_string(),
        format!("client udpport {local_udp_port}"),
        "sub slice all".to_string(),
        "sub tx all".to_string(),
        "sub meter all".to_string(),
        format!("slice set {} mode=DIGU dax={} tx=1", cfg.slice, cfg.dax_channel),
        "transmit set dax=1".to_string(),
    ];
    for c in &init_cmds {
        if send_cmd(&mut writer, &mut seq, c).is_err() {
            return false;
        }
    }
    if let Some(ref cid) = cfg.client_id {
        if !cid.trim().is_empty() {
            let _ = send_cmd(&mut writer, &mut seq, &format!("client bind client_id={cid}"));
        }
    }
    if let Ok(s) = send_cmd(&mut writer, &mut seq, "meter list") {
        pending.insert(s, PendingCmd::MeterList);
    }
    if let Ok(s) = send_cmd(
        &mut writer,
        &mut seq,
        &format!("stream create type=dax_rx dax_channel={}", cfg.dax_channel),
    ) {
        pending.insert(s, PendingCmd::CreateDaxRxV3);
    }
    if let Ok(s) = send_cmd(&mut writer, &mut seq, "stream create type=dax_tx") {
        pending.insert(s, PendingCmd::CreateDaxTxV3);
    }

    // TX DAX audio pacing state (drift-free 128 / 24000 s per packet)
    let mut tx_queue: VecDeque<f32> = VecDeque::new();
    let mut tx_active = false;
    let mut tx_start_instant: Option<Instant> = None;
    let mut tx_pkt_index: u64 = 0;
    let mut tx_pkt_count: u8 = 0;

    let mut last_ping = Instant::now();
    let mut line_buf = String::new();
    let mut udp_buf = [0u8; 4096];

    loop {
        // 1. Process outbound RadioCommands
        loop {
            match cmd_rx.try_recv() {
                Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                    let _ = send_cmd(&mut writer, &mut seq, "xmit 0");
                    if let Some(id) = dax_rx_stream_id {
                        let _ = send_cmd(&mut writer, &mut seq, &format!("stream remove 0x{id:08X}"));
                    }
                    if let Some(id) = dax_tx_stream_id {
                        let _ = send_cmd(&mut writer, &mut seq, &format!("stream remove 0x{id:08X}"));
                    }
                    return true;
                }
                Ok(RadioCommand::SetFreq(hz)) => {
                    let mhz = (hz as f64) / 1_000_000.0;
                    if send_cmd(
                        &mut writer,
                        &mut seq,
                        &format!("slice tune {} {:.6}", cfg.slice, mhz),
                    )
                    .is_err()
                    {
                        return false;
                    }
                    state.dial_freq_hz = hz;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetMode(m)) => {
                    let mode_up = m.to_ascii_uppercase();
                    if send_cmd(
                        &mut writer,
                        &mut seq,
                        &format!("slice set {} mode={mode_up}", cfg.slice),
                    )
                    .is_err()
                    {
                        return false;
                    }
                    state.rf_mode = mode_up;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetPtt(on)) => {
                    let v = if on { 1 } else { 0 };
                    if send_cmd(&mut writer, &mut seq, &format!("xmit {v}")).is_err() {
                        return false;
                    }
                    state.ptt = on;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetDrive(pct)) => {
                    let p = pct.min(100);
                    if send_cmd(&mut writer, &mut seq, &format!("transmit set rfpower={p}"))
                        .is_err()
                    {
                        return false;
                    }
                    state.tx_drive_pct = Some(p);
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::TransmitAudio {
                    samples,
                    sample_rate,
                }) => {
                    let resampled = resample_linear(&samples, sample_rate, DAX_SAMPLE_RATE);
                    tx_queue.clear();
                    tx_queue.extend(resampled);
                    tx_active = true;
                    tx_start_instant = Some(Instant::now());
                    tx_pkt_index = 0;
                    if send_cmd(&mut writer, &mut seq, "xmit 1").is_err() {
                        return false;
                    }
                    state.ptt = true;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                    let _ = evt_tx.send(RadioEvent::TxStarted);
                }
                Ok(RadioCommand::AbortTx) => {
                    tx_queue.clear();
                    if tx_active || state.ptt {
                        tx_active = false;
                        tx_start_instant = None;
                        let _ = send_cmd(&mut writer, &mut seq, "xmit 0");
                        state.ptt = false;
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                        let _ = evt_tx.send(RadioEvent::TxFinished);
                    }
                }
                Err(TryRecvError::Empty) => break,
            }
        }

        // 2. Pace outbound VITA-49 DAX TX audio packets (128 frames @ 24 kHz = 5.333 ms/pkt)
        if tx_active {
            if let (Some(start), Some(dest)) = (tx_start_instant, tx_udp_addr) {
                let stream_id = dax_tx_stream_id.unwrap_or(0x8400_0000);
                // Catch up any due packets (capped at 4 per loop tick to avoid bursts)
                for _ in 0..4 {
                    let due_ns = (tx_pkt_index * DAX_FRAMES_PER_PACKET as u64 * 1_000_000_000)
                        / DAX_SAMPLE_RATE as u64;
                    if start.elapsed() < Duration::from_nanos(due_ns) {
                        break;
                    }
                    if tx_queue.is_empty() {
                        tx_active = false;
                        tx_start_instant = None;
                        let _ = send_cmd(&mut writer, &mut seq, "xmit 0");
                        state.ptt = false;
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                        let _ = evt_tx.send(RadioEvent::TxFinished);
                        break;
                    }
                    let n = DAX_FRAMES_PER_PACKET.min(tx_queue.len());
                    let chunk: Vec<f32> = tx_queue.drain(..n).collect();
                    let pkt = encode_dax_tx_packet(stream_id, tx_pkt_count, &chunk);
                    let _ = udp.send_to(&pkt, dest);
                    tx_pkt_count = (tx_pkt_count + 1) & 0x0F;
                    tx_pkt_index += 1;
                }
            }
        }

        // 3. Drain incoming UDP VITA-49 packets (DAX RX audio + live meters)
        loop {
            match udp.recv_from(&mut udp_buf) {
                Ok((n, _)) => {
                    if let Some(pkt) = Vita49Packet::parse(&udp_buf[..n]) {
                        // DAX RX Audio
                        let stream_matches = match dax_rx_stream_id {
                            Some(id) => pkt.stream_id == Some(id),
                            None => true,
                        };
                        if stream_matches {
                            if let Some(mono) = decode_dax_rx_audio(&pkt) {
                                if !mono.is_empty() {
                                    let _ = evt_tx.try_send(RadioEvent::RxAudio {
                                        samples: mono,
                                        sample_rate: DAX_SAMPLE_RATE,
                                    });
                                }
                                continue;
                            }
                        }

                        // VITA-49 Meters (FWDPWR, SWR, S-meter)
                        if let Some(recs) = decode_meter_records(&pkt) {
                            let mut changed = false;
                            for (id, raw) in recs {
                                if Some(id) == fwd_meter_id {
                                    if let Some(def) = meters.get(&id) {
                                        let val = scale_meter_raw(raw, &def.unit);
                                        let watts = if def.unit.eq_ignore_ascii_case("w") {
                                            val.max(0.0)
                                        } else {
                                            dbm_to_watts(val)
                                        };
                                        state.tx_power_w = Some(if state.ptt { watts } else { 0.0 });
                                        changed = true;
                                    }
                                } else if Some(id) == swr_meter_id {
                                    if let Some(def) = meters.get(&id) {
                                        let swr = scale_meter_raw(raw, &def.unit).max(1.0);
                                        state.tx_swr = Some(swr);
                                        changed = true;
                                    }
                                } else if Some(id) == s_meter_id {
                                    if let Some(def) = meters.get(&id) {
                                        state.s_meter_dbm = Some(scale_meter_raw(raw, &def.unit));
                                        changed = true;
                                    }
                                }
                            }
                            if changed {
                                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                            }
                        }
                    }
                }
                Err(ref e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        // 4. Periodic TCP keepalive ping every 5s
        if last_ping.elapsed() >= Duration::from_secs(5) {
            last_ping = Instant::now();
            if send_cmd(&mut writer, &mut seq, "ping").is_err() {
                return false;
            }
        }

        // 5. Drain available TCP SmartSDR lines (non-blocking via 15ms timeout on first read)
        for _ in 0..64 {
            line_buf.clear();
            match reader.read_line(&mut line_buf) {
                Ok(0) => return false, // EOF
                Ok(_) => {
                if let Some(parsed) = parse_line(&line_buf) {
                    let mut changed = false;
                    match parsed {
                        SmartSdrLine::Version(v) => {
                            state.device_info = format!("SmartSDR v{v}");
                            changed = true;
                        }
                        SmartSdrLine::Handle(_) => {}
                        SmartSdrLine::Response {
                            seq: rseq,
                            err_code,
                            message,
                        } => {
                            if let Some(kind) = pending.remove(&rseq) {
                                match kind {
                                    PendingCmd::MeterList if err_code == 0 => {
                                        parse_meter_list(&message, &mut meters);
                                        resolve_meter_ids(
                                            &meters,
                                            cfg.slice,
                                            &mut fwd_meter_id,
                                            &mut swr_meter_id,
                                            &mut s_meter_id,
                                        );
                                    }
                                    PendingCmd::CreateDaxRxV3 => {
                                        if err_code == 0 {
                                            if let Ok(id) = u32::from_str_radix(
                                                message.trim().trim_start_matches("0x"),
                                                16,
                                            ) {
                                                dax_rx_stream_id = Some(id);
                                                let _ = evt_tx.send(RadioEvent::Log(format!(
                                                    "Flex: DAX RX stream 0x{id:08X} active"
                                                )));
                                            }
                                        } else if let Ok(s) = send_cmd(
                                            &mut writer,
                                            &mut seq,
                                            &format!("stream create dax={}", cfg.dax_channel),
                                        ) {
                                            pending.insert(s, PendingCmd::CreateDaxRxV2);
                                        }
                                    }
                                    PendingCmd::CreateDaxRxV2 if err_code == 0 => {
                                        if let Ok(id) = u32::from_str_radix(
                                            message.trim().trim_start_matches("0x"),
                                            16,
                                        ) {
                                            dax_rx_stream_id = Some(id);
                                        }
                                    }
                                    PendingCmd::CreateDaxTxV3 => {
                                        if err_code == 0 {
                                            if let Ok(id) = u32::from_str_radix(
                                                message.trim().trim_start_matches("0x"),
                                                16,
                                            ) {
                                                dax_tx_stream_id = Some(id);
                                                let _ = evt_tx.send(RadioEvent::Log(format!(
                                                    "Flex: DAX TX stream 0x{id:08X} active"
                                                )));
                                            }
                                        } else if let Ok(s) =
                                            send_cmd(&mut writer, &mut seq, "stream create daxtx")
                                        {
                                            pending.insert(s, PendingCmd::CreateDaxTxV2);
                                        }
                                    }
                                    PendingCmd::CreateDaxTxV2 if err_code == 0 => {
                                        if let Ok(id) = u32::from_str_radix(
                                            message.trim().trim_start_matches("0x"),
                                            16,
                                        ) {
                                            dax_tx_stream_id = Some(id);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        SmartSdrLine::Status { object, rest, .. } => match object.as_str() {
                            "slice" => {
                                let mut parts = rest.splitn(2, ' ');
                                let idx = parts
                                    .next()
                                    .and_then(|s| s.parse::<u32>().ok());
                                let kv_str = parts.next().unwrap_or("");
                                if idx == Some(cfg.slice) {
                                    for (k, v) in parse_kv_pairs(kv_str) {
                                        match k {
                                            "RF_frequency" => {
                                                if let Ok(mhz) = v.parse::<f64>() {
                                                    let hz = (mhz * 1_000_000.0).round() as u64;
                                                    if state.dial_freq_hz != hz {
                                                        state.dial_freq_hz = hz;
                                                        changed = true;
                                                    }
                                                }
                                            }
                                            "mode" => {
                                                let m = v.to_ascii_uppercase();
                                                if state.rf_mode != m {
                                                    state.rf_mode = m;
                                                    changed = true;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            "transmit" => {
                                for (k, v) in parse_kv_pairs(&rest) {
                                    match k {
                                        "rfpower" => {
                                            if let Ok(p) = v.parse::<u8>() {
                                                let pct = p.min(100);
                                                if state.tx_drive_pct != Some(pct) {
                                                    state.tx_drive_pct = Some(pct);
                                                    changed = true;
                                                }
                                            }
                                        }
                                        "mox" => {
                                            let on = v == "1";
                                            if state.ptt != on {
                                                state.ptt = on;
                                                changed = true;
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            "interlock" => {
                                for (k, v) in parse_kv_pairs(&rest) {
                                    if k == "state" {
                                        let on = v.eq_ignore_ascii_case("TRANSMITTING");
                                        if state.ptt != on {
                                            state.ptt = on;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            "meter" => {
                                parse_meter_list(&rest, &mut meters);
                                resolve_meter_ids(
                                    &meters,
                                    cfg.slice,
                                    &mut fwd_meter_id,
                                    &mut swr_meter_id,
                                    &mut s_meter_id,
                                );
                            }
                            _ => {}
                        },
                        SmartSdrLine::Message { text, .. } => {
                            let _ = evt_tx.send(RadioEvent::Log(format!("Flex msg: {text}")));
                        }
                    }
                    if changed {
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                    }
                }
            }
                Err(ref e)
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                {
                    break;
                }
                Err(_) => return false,
            }
        }
    }
}

fn resolve_meter_ids(
    meters: &HashMap<u16, MeterDef>,
    slice: u32,
    fwd_id: &mut Option<u16>,
    swr_id: &mut Option<u16>,
    s_id: &mut Option<u16>,
) {
    for def in meters.values() {
        if def.nam == "FWDPWR" || (def.nam == "FWD" && fwd_id.is_none()) {
            *fwd_id = Some(def.id);
        } else if def.nam == "SWR" {
            *swr_id = Some(def.id);
        } else if (def.nam == "LEVEL" || def.nam == "S-METER")
            && def.src.eq_ignore_ascii_case("SLC")
            && def.num == slice
        {
            *s_id = Some(def.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vita49::encode_meter_packet;
    use std::net::TcpListener;

    #[test]
    fn mock_flex_smartsdr_tcp_and_vita49_roundtrip() {
        let tcp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp_port = tcp_listener.local_addr().unwrap().port();
        let radio_udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let radio_udp_port = radio_udp.local_addr().unwrap().port();
        radio_udp
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let server = thread::spawn(move || {
            let (stream, _) = tcp_listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let reader = BufReader::new(stream);

            writeln!(writer, "V3.7.4.0").unwrap();
            writeln!(writer, "H1234ABCD").unwrap();
            writeln!(writer, "S0|slice 0 RF_frequency=7.074000 mode=DIGU dax=1").unwrap();
            writeln!(writer, "S0|transmit rfpower=40 dax=1 mox=0").unwrap();
            writer.flush().unwrap();

            let mut client_udp_port: Option<u16> = None;
            let mut got_tune = false;
            let mut got_rfpower = false;
            let mut got_xmit_on = false;

            for line in reader.lines().map_while(Result::ok) {
                let Some((seq_s, cmd)) = line.strip_prefix('C').and_then(|s| s.split_once('|')) else {
                    continue;
                };
                if let Some(p) = cmd.strip_prefix("client udpport ") {
                    client_udp_port = p.trim().parse::<u16>().ok();
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                } else if cmd == "meter list" {
                    writeln!(
                        writer,
                        "R{seq_s}|0|16.src=TX-#16.num=1#16.nam=FWDPWR#16.unit=dBm#18.src=TX-#18.num=3#18.nam=SWR#18.unit=SWR#"
                    )
                    .unwrap();
                } else if cmd.starts_with("stream create type=dax_rx") {
                    writeln!(writer, "R{seq_s}|0|04000001").unwrap();
                    if let Some(cp) = client_udp_port {
                        let dest = format!("127.0.0.1:{cp}");
                        // Send one DAX RX audio packet (128 samples)
                        let rx_pkt = encode_dax_tx_packet(0x0400_0001, 1, &[0.25; 128]);
                        let _ = radio_udp.send_to(&rx_pkt, &dest);
                    }
                } else if cmd == "stream create type=dax_tx" {
                    writeln!(writer, "R{seq_s}|0|84000000").unwrap();
                } else if cmd.starts_with("slice tune 0 14.074000") {
                    got_tune = true;
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                } else if cmd == "transmit set rfpower=55" {
                    got_rfpower = true;
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                } else if cmd == "xmit 1" {
                    got_xmit_on = true;
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                    writeln!(writer, "S0|interlock state=TRANSMITTING").unwrap();
                    if let Some(cp) = client_udp_port {
                        // Send live TX FWDPWR (46.99 dBm ~ 50W) + SWR (1.50) meter packet
                        let mpkt = encode_meter_packet(&[(16, 6015), (18, 192)], 1);
                        let _ = radio_udp.send_to(&mpkt, format!("127.0.0.1:{cp}"));
                    }
                } else if cmd == "xmit 0" {
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                    writeln!(writer, "S0|interlock state=RECEIVE").unwrap();
                } else {
                    writeln!(writer, "R{seq_s}|0|").unwrap();
                }
                let _ = writer.flush();

                if got_tune && got_rfpower && got_xmit_on {
                    // Wait for at least one DAX TX VITA-49 packet on radio_udp
                    let mut buf = [0u8; 2048];
                    let (n, _) = radio_udp.recv_from(&mut buf).unwrap();
                    let pkt = Vita49Packet::parse(&buf[..n]).unwrap();
                    assert_eq!(pkt.stream_id, Some(0x8400_0000));
                    assert_eq!(pkt.packet_class, Some(vita49::PCC_DAX_AUDIO));
                    // Keep socket open briefly so client processes the meter packet cleanly
                    thread::sleep(Duration::from_millis(80));
                    break;
                }
            }
            assert!(got_tune);
            assert!(got_rfpower);
            assert!(got_xmit_on);
        });

        let drv = FlexDriver::new(FlexConfig {
            host: "127.0.0.1".into(),
            port: tcp_port,
            udp_tx_port: radio_udp_port,
            slice: 0,
            dax_channel: 1,
            client_id: None,
            initial_freq_hz: 14_074_000,
        });
        assert_eq!(drv.id(), "flex");
        let handle = drv.spawn();

        let mut saw_rx_audio = false;
        let mut saw_initial_drive = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !(saw_rx_audio && saw_initial_drive) {
            if let Ok(evt) = handle.evt_rx.recv_timeout(Duration::from_millis(50)) {
                match evt {
                    RadioEvent::RxAudio { samples, sample_rate }
                        if samples.len() == 128 && sample_rate == 24_000 =>
                    {
                        saw_rx_audio = true;
                    }
                    RadioEvent::StateChanged(st) if st.tx_drive_pct == Some(40) => {
                        saw_initial_drive = true;
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_rx_audio, "expected 128-sample 24kHz DAX RX audio");
        assert!(saw_initial_drive, "expected initial rfpower=40");

        handle.send(RadioCommand::SetFreq(14_074_000));
        handle.send(RadioCommand::SetDrive(55));
        handle.send(RadioCommand::TransmitAudio {
            samples: vec![0.3; 6_000],
            sample_rate: 12_000,
        });

        let mut saw_tx_meters = false;
        let deadline2 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline2 && !saw_tx_meters {
            if let Ok(RadioEvent::StateChanged(st)) =
                handle.evt_rx.recv_timeout(Duration::from_millis(50))
            {
                if st.tx_power_w.unwrap_or(0.0) > 40.0 && st.tx_swr == Some(1.5) {
                    saw_tx_meters = true;
                }
            }
        }
        assert!(saw_tx_meters, "expected live VITA-49 TX power + SWR meters");

        server.join().unwrap();
        handle.shutdown();
    }
}
