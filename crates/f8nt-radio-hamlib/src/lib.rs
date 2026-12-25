//! Hamlib `rigctld` TCP CAT/PTT client + local soundcard audio (`cpal`).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};

use f8nt_radio::{RadioCommand, RadioDriver, RadioEvent, RadioHandle, RadioState};

pub use f8nt_audio::{list_audio_devices, SoundcardAudio};

/// Simple synchronous Hamlib `rigctld` TCP client.
pub struct RigctldClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    /// An I/O error, timeout or nonsense reply means later replies can no longer be
    /// matched to commands: the connection must be dropped.
    broken: bool,
}

impl RigctldClient {
    pub fn connect(addr: &str) -> std::io::Result<Self> {
        let stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(Duration::from_millis(800)))?;
        stream.set_write_timeout(Some(Duration::from_millis(800)))?;
        let writer = stream.try_clone()?;
        let reader = BufReader::new(stream);
        Ok(Self {
            reader,
            writer,
            broken: false,
        })
    }

    fn is_broken(&self) -> bool {
        self.broken
    }

    fn send_line(&mut self, cmd: &str) -> std::io::Result<()> {
        if self.broken {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "rigctld connection is out of sync",
            ));
        }
        let res = self.write_line(cmd);
        self.broken = res.is_err();
        res
    }

    fn write_line(&mut self, cmd: &str) -> std::io::Result<()> {
        self.writer.write_all(format!("{cmd}\n").as_bytes())?;
        self.writer.flush()
    }

    fn read_line(&mut self) -> std::io::Result<String> {
        let mut line = String::new();
        let res = match self.reader.read_line(&mut line) {
            Ok(0) => Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "rigctld closed connection",
            )),
            Ok(_) => Ok(line.trim().to_string()),
            Err(e) => Err(e),
        };
        self.broken |= res.is_err();
        res
    }

    pub fn get_freq(&mut self) -> std::io::Result<u64> {
        self.send_line("f")?;
        let line = self.read_line()?;
        line.parse::<u64>().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad freq: {line}"))
        })
    }

    pub fn set_freq(&mut self, hz: u64) -> std::io::Result<()> {
        self.send_line(&format!("F {hz}"))?;
        let _ = self.read_line()?; // RPRT 0
        Ok(())
    }

    pub fn get_mode(&mut self) -> std::io::Result<String> {
        self.send_line("m")?;
        let mode = self.read_line()?;
        if mode.starts_with("RPRT ") {
            // An error is a single line: waiting for a passband would time out.
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("bad mode: {mode}"),
            ));
        }
        let _passband = self.read_line()?;
        Ok(mode)
    }

    pub fn set_mode(&mut self, mode: &str) -> std::io::Result<()> {
        self.send_line(&format!("M {} 0", mode.to_ascii_uppercase()))?;
        let _ = self.read_line()?; // RPRT 0
        Ok(())
    }

    /// An error reply (e.g. `RPRT -11`, unsupported) means unknown, not keyed.
    pub fn get_ptt(&mut self) -> std::io::Result<bool> {
        self.send_line("t")?;
        let line = self.read_line()?;
        // 0 = receive; 1..=3 = transmit (by source).
        line.parse::<u8>().map(|v| v != 0).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad ptt: {line}"))
        })
    }

    pub fn set_ptt(&mut self, on: bool) -> std::io::Result<()> {
        let v = if on { 1 } else { 0 };
        self.send_line(&format!("T {v}"))?;
        let resp = self.read_line()?;
        match resp.strip_prefix("RPRT ").and_then(|c| c.trim().parse::<i32>().ok()) {
            Some(code) if code < 0 => Err(std::io::Error::other(format!(
                "rigctld rejected PTT (RPRT {code})"
            ))),
            Some(_) => Ok(()),
            None => {
                self.broken = true;
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("bad PTT reply: {resp}"),
                ))
            }
        }
    }

    pub fn get_strength(&mut self) -> std::io::Result<f32> {
        self.send_line("l STRENGTH")?;
        let line = self.read_line()?;
        // Hamlib STRENGTH is dB relative to S9 (-54..+60). Convert to approx dBm (-73 + val).
        let rel = line.parse::<f32>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("bad strength: {line}"),
            )
        })?;
        Ok(-73.0 + rel)
    }

    pub fn get_rf_power(&mut self) -> std::io::Result<u8> {
        self.send_line("l RFPOWER")?;
        let line = self.read_line()?;
        let frac = line.parse::<f32>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("bad rfpower: {line}"),
            )
        })?;
        Ok((frac.clamp(0.0, 1.0) * 100.0).round() as u8)
    }

    pub fn set_rf_power(&mut self, pct: u8) -> std::io::Result<()> {
        let frac = (pct.min(100) as f32) / 100.0;
        self.send_line(&format!("L RFPOWER {frac:.2}"))?;
        let _ = self.read_line()?; // RPRT 0
        Ok(())
    }

    /// Measured output in watts, or `None` if Hamlib cannot say. The relative meter is
    /// only converted with Hamlib's own figure for this rig, frequency and mode.
    pub fn get_tx_power_watts(&mut self, hz: u64, mode: &str) -> std::io::Result<Option<f32>> {
        // Error replies (`RPRT -n`) fail these parses.
        let number = |line: String| line.parse::<f32>().ok().filter(|v| *v >= 0.0);
        self.send_line("l RFPOWER_METER_WATTS")?;
        if let Some(watts) = number(self.read_line()?) {
            return Ok(Some(watts));
        }
        self.send_line("l RFPOWER_METER")?;
        let Some(frac) = number(self.read_line()?) else {
            return Ok(None);
        };
        self.send_line(&format!("\\power2mW {} {hz} {mode}", frac.min(1.0)))?;
        Ok(number(self.read_line()?).map(|mw| mw / 1000.0))
    }

    pub fn get_swr(&mut self) -> std::io::Result<f32> {
        self.send_line("l SWR")?;
        let line = self.read_line()?;
        let swr = line.parse::<f32>().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, format!("bad swr: {line}"))
        })?;
        if swr < 1.0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid swr: {swr}"),
            ));
        }
        Ok(swr)
    }
}

/// Protocol id of the Hamlib driver.
pub const ID: &str = "hamlib";

/// Connection settings for the Hamlib `rigctld` + soundcard backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HamlibConfig {
    /// `rigctld` `host:port`.
    pub rigctld_addr: String,
    /// Audio input device name substring (`None` = system default).
    pub audio_in: Option<String>,
    /// Audio output device name substring (`None` = system default).
    pub audio_out: Option<String>,
    /// Dial frequency to tune on connect.
    pub initial_freq_hz: u64,
    /// Key TX through the radio's VOX (soundcard audio) instead of CAT `T 1`/`T 0`.
    pub vox_ptt: bool,
    /// VOX trigger lead-in before each transmission, in ms (`0` = none).
    pub vox_lead_ms: u16,
}

impl Default for HamlibConfig {
    fn default() -> Self {
        Self {
            rigctld_addr: "127.0.0.1:4532".to_string(),
            audio_in: None,
            audio_out: None,
            initial_freq_hz: 14_074_000,
            vox_ptt: false,
            vox_lead_ms: 100,
        }
    }
}

/// [`RadioDriver`] for Hamlib `rigctld` CAT/PTT plus a local soundcard.
#[derive(Debug, Clone, Default)]
pub struct HamlibDriver {
    pub config: HamlibConfig,
}

impl HamlibDriver {
    pub fn new(config: HamlibConfig) -> Self {
        Self { config }
    }
}

impl RadioDriver for HamlibDriver {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Hamlib rigctld + soundcard"
    }
    fn spawn(&self) -> RadioHandle {
        spawn(self.config.clone())
    }
}

/// Spawn the Hamlib `rigctld` + soundcard radio worker thread.
pub fn spawn(config: HamlibConfig) -> RadioHandle {
    RadioHandle::spawn_worker("radio-hamlib", move |cmd_rx, evt_tx| {
        run_hamlib_loop(
            config.rigctld_addr,
            config.audio_in,
            config.audio_out,
            config.initial_freq_hz,
            config.vox_ptt,
            config.vox_lead_ms,
            cmd_rx,
            evt_tx,
        );
    })
}

/// The soundcard operations the PTT logic needs.
trait TxAudio {
    fn has_output(&self) -> bool;
    fn queue_tx_with_lead(&self, samples: &[f32], sample_rate: u32, lead_ms: u16, gain: f32);
    fn is_tx_playing(&self) -> bool;
    fn abort_tx(&self);
}

impl TxAudio for SoundcardAudio {
    fn has_output(&self) -> bool {
        SoundcardAudio::has_output(self)
    }
    fn queue_tx_with_lead(&self, samples: &[f32], sample_rate: u32, lead_ms: u16, gain: f32) {
        SoundcardAudio::queue_tx_with_lead(self, samples, sample_rate, lead_ms, gain);
    }
    fn is_tx_playing(&self) -> bool {
        SoundcardAudio::is_tx_playing(self)
    }
    fn abort_tx(&self) {
        SoundcardAudio::abort_tx(self);
    }
}

/// What we may still owe the radio after sending `T 1`. Outlives the connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CatKey {
    #[default]
    Idle,
    /// `T 1` was accepted, or its reply was lost: `T 0` must be delivered.
    Keyed,
    /// `T 1` was cleanly rejected: send one `T 0` anyway.
    Rejected,
    /// `T 0` was tried and not accepted: keep retrying.
    UnkeyOwed,
}

fn key(client: &mut RigctldClient, cat: &mut CatKey) -> std::io::Result<()> {
    let before = *cat;
    *cat = CatKey::Keyed;
    let res = client.set_ptt(true);
    if res.is_err() && !client.is_broken() && before == CatKey::Idle {
        *cat = CatKey::Rejected;
    }
    res
}

/// Send `T 0` if a CAT key may be outstanding.
fn unkey(client: &mut RigctldClient, cat: &mut CatKey, evt_tx: &Sender<RadioEvent>) {
    if *cat == CatKey::Idle {
        return;
    }
    match client.set_ptt(false) {
        Ok(()) => *cat = CatKey::Idle,
        Err(_) if *cat == CatKey::Rejected && !client.is_broken() => *cat = CatKey::Idle,
        Err(e) => {
            if *cat != CatKey::UnkeyOwed {
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Hamlib: CAT unkey failed ({e}); will retry — check the radio is not transmitting"
                )));
            }
            *cat = CatKey::UnkeyOwed;
        }
    }
}

/// Last chance to unkey before the worker exits without a usable connection.
fn final_unkey(addr: &str, cat: &mut CatKey, evt_tx: &Sender<RadioEvent>) {
    for attempt in 0..3 {
        if *cat == CatKey::Idle {
            return;
        }
        if attempt > 0 {
            thread::sleep(Duration::from_millis(200));
        }
        if let Ok(mut client) = RigctldClient::connect(addr) {
            unkey(&mut client, cat, evt_tx);
        }
    }
    if *cat != CatKey::Idle {
        let _ = evt_tx.try_send(RadioEvent::Log(
            "Hamlib: could not unkey the radio before exiting — CHECK THE RADIO".into(),
        ));
    }
}

fn run_hamlib_loop(
    addr: String,
    audio_in: Option<String>,
    audio_out: Option<String>,
    initial_freq_hz: u64,
    vox_ptt: bool,
    vox_lead_ms: u16,
    cmd_rx: Receiver<RadioCommand>,
    evt_tx: Sender<RadioEvent>,
) {
    let audio = SoundcardAudio::open(audio_in.as_deref(), audio_out.as_deref(), evt_tx.clone());

    let tx = TxMode {
        vox_ptt,
        vox_lead_ms,
    };
    if vox_ptt {
        let _ = evt_tx.send(RadioEvent::Log(
            "Hamlib: VOX TX — CAT for freq/mode/meters, soundcard audio keys the radio (enable VOX)"
                .into(),
        ));
    }

    let state = RadioState {
        backend_name: format!("Hamlib ({addr})"),
        connected: false,
        device_info: "Connecting...".to_string(),
        dial_freq_hz: initial_freq_hz,
        rf_mode: "PKTUSB".to_string(),
        ptt: false,
        s_meter_dbm: None,
        tx_drive_pct: None,
        tx_power_w: None,
        tx_swr: None,
        pa_temp_c: None,
        supply_volts: None,
        audio_sample_rate: audio.rx_sample_rate,
        last_error: None,
    };
    run_radio(&addr, &audio, tx, state, &cmd_rx, &evt_tx);
}

/// Connect to `rigctld`, serve commands, and reconnect until shut down.
fn run_radio<A: TxAudio>(
    addr: &str,
    audio: &A,
    tx: TxMode,
    mut state: RadioState,
    cmd_rx: &Receiver<RadioCommand>,
    evt_tx: &Sender<RadioEvent>,
) {
    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));

    let mut backoff_ms = 500u64;
    let mut cat = CatKey::Idle;
    let mut warned_no_watts = false;

    'reconnect: loop {
        match cmd_rx.try_recv() {
            Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => break,
            _ => {}
        }

        let _ = evt_tx.send(RadioEvent::Log(format!("Hamlib: connecting to {addr} ...")));
        let connected = RigctldClient::connect(addr).and_then(|mut client| {
            // An interrupted transmission is unkeyed before anything else is said.
            unkey(&mut client, &mut cat, evt_tx);
            if client.is_broken() {
                Err(std::io::Error::other("lost rigctld while unkeying"))
            } else {
                Ok(client)
            }
        });
        match connected {
            Ok(mut client) => {
                backoff_ms = 500;
                // Whatever is queued by now was sent while we were not connected.
                let stale = cmd_rx.len();
                state.connected = true;
                state.last_error = None;
                state.device_info = "rigctld".to_string();
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::Log(format!("Hamlib: connected to {addr}")));

                let mut tx_active = false;
                let shutdown = run_connected_hamlib(
                    &mut client,
                    audio,
                    tx,
                    &mut state,
                    cmd_rx,
                    evt_tx,
                    stale,
                    &mut cat,
                    &mut tx_active,
                    &mut warned_no_watts,
                );

                // Leaving the session, for whatever reason: stop the audio and unkey.
                audio.abort_tx();
                if client.is_broken() {
                    // Best effort only: without a reply it stays owed.
                    if cat != CatKey::Idle {
                        let _ = client.write_line("T 0");
                    }
                } else if shutdown && cat == CatKey::Idle {
                    let _ = client.set_ptt(false);
                } else {
                    unkey(&mut client, &mut cat, evt_tx);
                }
                state.ptt = false;
                state.tx_power_w = None;
                if tx_active {
                    let _ = evt_tx.send(RadioEvent::TxAborted);
                }
                if shutdown {
                    break;
                }

                state.connected = false;
                state.device_info = "Disconnected".to_string();
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::Log(
                    "Hamlib: disconnected, reconnecting...".into(),
                ));
            }
            Err(e) => {
                state.connected = false;
                state.last_error = Some(e.to_string());
                state.device_info = "Offline".to_string();
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::Log(format!("Hamlib: connect failed: {e}")));
            }
        }

        // Don't back off far while the radio may still be keyed.
        let wait_ms = if cat == CatKey::Idle {
            backoff_ms
        } else {
            500
        };
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        while Instant::now() < deadline {
            match cmd_rx.try_recv() {
                Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => break 'reconnect,
                _ => thread::sleep(Duration::from_millis(50)),
            }
        }
        backoff_ms = (backoff_ms * 2).min(5_000);
    }

    audio.abort_tx();
    final_unkey(addr, &mut cat, evt_tx);
}

/// How TX is keyed in the hybrid CAT + soundcard mode.
#[derive(Debug, Clone, Copy)]
struct TxMode {
    vox_ptt: bool,
    vox_lead_ms: u16,
}

/// Serve one connection. Returns `true` on shutdown, `false` if the connection must be
/// replaced. The caller does the unkeying and reports an unfinished TX.
#[allow(clippy::too_many_arguments)]
fn run_connected_hamlib<A: TxAudio>(
    client: &mut RigctldClient,
    audio: &A,
    tx: TxMode,
    state: &mut RadioState,
    cmd_rx: &Receiver<RadioCommand>,
    evt_tx: &Sender<RadioEvent>,
    mut stale: usize,
    cat: &mut CatKey,
    tx_active: &mut bool,
    warned_no_watts: &mut bool,
) -> bool {
    let mut last_poll = Instant::now() - Duration::from_secs(10);
    let mut last_tx_meter_poll = Instant::now() - Duration::from_secs(10);
    let mut tx_deadline: Option<Instant> = None;

    loop {
        // 1. Handle outbound commands
        loop {
            let cmd = cmd_rx.try_recv();
            if stale > 0 {
                stale -= 1;
                if matches!(
                    cmd,
                    Ok(RadioCommand::TransmitAudio { .. } | RadioCommand::SetPtt(true))
                ) {
                    let _ = evt_tx.send(RadioEvent::Log(
                        "Hamlib: dropped a TX command queued while disconnected".into(),
                    ));
                    let _ = evt_tx.send(RadioEvent::TxAborted);
                    continue;
                }
            }
            match cmd {
                Ok(RadioCommand::Shutdown) | Err(TryRecvError::Disconnected) => return true,
                Ok(RadioCommand::SetFreq(hz)) => {
                    if client.set_freq(hz).is_err() {
                        return false;
                    }
                    state.dial_freq_hz = hz;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetMode(m)) => {
                    if client.set_mode(&m).is_err() {
                        return false;
                    }
                    state.rf_mode = m.to_ascii_uppercase();
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetPtt(on)) => {
                    let ok = if on {
                        key(client, cat).is_ok()
                    } else if *cat == CatKey::Idle {
                        client.set_ptt(false).is_ok()
                    } else {
                        unkey(client, cat, evt_tx);
                        *cat == CatKey::Idle
                    };
                    if !ok {
                        return false;
                    }
                    state.ptt = on;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::SetDrive(pct)) => {
                    let p = pct.min(100);
                    if client.set_rf_power(p).is_err() {
                        return false;
                    }
                    state.tx_drive_pct = Some(p);
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                Ok(RadioCommand::TransmitAudio {
                    samples,
                    sample_rate,
                }) => {
                    if !audio.has_output() {
                        let _ = evt_tx.send(RadioEvent::Log(
                            "Hamlib: TX refused, radio not keyed: no soundcard output device".into(),
                        ));
                        let _ = evt_tx.send(RadioEvent::TxAborted);
                        continue;
                    }
                    // Never judge this transmission by the last one's reading.
                    state.tx_power_w = None;
                    let mut lead_ms = tx.vox_lead_ms;
                    if !tx.vox_ptt {
                        match key(client, cat) {
                            Ok(()) => lead_ms = 0,
                            Err(e) if client.is_broken() => {
                                let _ = evt_tx.send(RadioEvent::Log(format!(
                                    "Hamlib: CAT PTT failed ({e}); transmission abandoned"
                                )));
                                // The caller unkeys and reports this TX as finished.
                                *tx_active = true;
                                return false;
                            }
                            Err(e) => {
                                let _ = evt_tx.send(RadioEvent::Log(format!(
                                    "Hamlib: CAT PTT failed ({e}); falling back to soundcard VOX keying"
                                )));
                            }
                        }
                    }
                    state.ptt = true;
                    *tx_active = true;
                    let dur_s = samples.len() as f64 / sample_rate.max(1) as f64
                        + lead_ms as f64 / 1000.0;
                    tx_deadline = Some(Instant::now() + Duration::from_secs_f64(dur_s + 0.1));
                    audio.queue_tx_with_lead(&samples, sample_rate, lead_ms, 1.0);
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                    let _ = evt_tx.send(RadioEvent::TxStarted);
                }
                Ok(RadioCommand::AbortTx) => {
                    audio.abort_tx();
                    let was_active = *tx_active || state.ptt;
                    unkey(client, cat, evt_tx);
                    if was_active {
                        *tx_active = false;
                        tx_deadline = None;
                        state.ptt = false;
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                        let _ = evt_tx.send(RadioEvent::TxFinished);
                    }
                }
                Err(TryRecvError::Empty) => break,
            }
            if client.is_broken() {
                return false;
            }
        }

        // 2. Check if TX playback completed & poll live TX power/SWR meters during TX
        if *tx_active {
            if last_tx_meter_poll.elapsed() >= Duration::from_millis(200) {
                last_tx_meter_poll = Instant::now();
                let mut changed = false;
                if let Ok(watts) = client.get_tx_power_watts(state.dial_freq_hz, &state.rf_mode) {
                    if watts.is_none() && !*warned_no_watts {
                        *warned_no_watts = true;
                        let _ = evt_tx.send(RadioEvent::Log(
                            "Hamlib: output power in watts unavailable — the power limit CANNOT be enforced (SWR limit still applies)"
                                .into(),
                        ));
                    }
                    changed |= watts.is_some() || state.tx_power_w.is_some();
                    state.tx_power_w = watts;
                } else {
                    changed |= state.tx_power_w.take().is_some();
                }
                if let Ok(swr) = client.get_swr() {
                    state.tx_swr = Some(swr);
                    changed = true;
                }
                if changed {
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
            }

            let done_audio = !audio.is_tx_playing();
            let done_time = tx_deadline.map(|d| Instant::now() >= d).unwrap_or(false);
            if client.is_broken() {
                return false;
            }
            if done_audio || done_time {
                unkey(client, cat, evt_tx);
                *tx_active = false;
                tx_deadline = None;
                state.ptt = false;
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::TxFinished);
            }
        }

        // 3. Periodic CAT poll (every 500 ms when idle)
        if !*tx_active && last_poll.elapsed() >= Duration::from_millis(500) {
            last_poll = Instant::now();
            if *cat == CatKey::UnkeyOwed {
                unkey(client, cat, evt_tx);
            }
            let mut changed = false;
            match client.get_freq() {
                Ok(hz) if hz != state.dial_freq_hz => {
                    state.dial_freq_hz = hz;
                    changed = true;
                }
                Ok(_) => {}
                Err(_) => return false,
            }
            if let Ok(m) = client.get_mode() {
                if m != state.rf_mode && !m.is_empty() {
                    state.rf_mode = m;
                    changed = true;
                }
            }
            if let Ok(p) = client.get_ptt() {
                if !tx.vox_ptt && p != state.ptt {
                    state.ptt = p;
                    changed = true;
                }
            }
            if let Ok(dbm) = client.get_strength() {
                state.s_meter_dbm = Some(dbm);
                changed = true;
            }
            if let Ok(pct) = client.get_rf_power() {
                if state.tx_drive_pct != Some(pct) {
                    state.tx_drive_pct = Some(pct);
                    changed = true;
                }
            }
            if changed {
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
            }
        }

        if client.is_broken() {
            return false;
        }

        thread::sleep(Duration::from_millis(15));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn rigctld_client_freq_mode_ptt_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            let reader = BufReader::new(stream);
            let mut freq = 14_074_000u64;
            let mut mode = "PKTUSB".to_string();
            let mut ptt = 0u8;
            let mut rfpower = 0.50f32;

            for line in reader.lines().map_while(Result::ok) {
                let parts: Vec<&str> = line.split_whitespace().collect();
                match parts.first().copied() {
                    Some("f") => {
                        let _ = writeln!(writer, "{freq}");
                    }
                    Some("F") => {
                        freq = parts[1].parse().unwrap();
                        let _ = writeln!(writer, "RPRT 0");
                    }
                    Some("m") => {
                        let _ = writeln!(writer, "{mode}");
                        let _ = writeln!(writer, "2400");
                    }
                    Some("M") => {
                        mode = parts[1].to_string();
                        let _ = writeln!(writer, "RPRT 0");
                    }
                    Some("t") => {
                        let _ = writeln!(writer, "{ptt}");
                    }
                    Some("T") => {
                        ptt = parts[1].parse().unwrap();
                        let _ = writeln!(writer, "RPRT 0");
                    }
                    Some("L") if parts.get(1).copied() == Some("RFPOWER") => {
                        rfpower = parts[2].parse().unwrap();
                        let _ = writeln!(writer, "RPRT 0");
                    }
                    Some("l") => match parts.get(1).copied() {
                        Some("STRENGTH") => {
                            let _ = writeln!(writer, "-10");
                        }
                        Some("RFPOWER") => {
                            let _ = writeln!(writer, "{rfpower:.2}");
                        }
                        Some("RFPOWER_METER_WATTS") => {
                            let _ = writeln!(writer, "{:.1}", rfpower * 100.0);
                        }
                        Some("SWR") => {
                            let _ = writeln!(writer, "1.35");
                        }
                        _ => {
                            let _ = writeln!(writer, "0");
                        }
                    },
                    _ => break,
                }
                let _ = writer.flush();
            }
        });

        let mut cli = RigctldClient::connect(&addr).unwrap();
        assert_eq!(cli.get_freq().unwrap(), 14_074_000);
        cli.set_freq(7_074_000).unwrap();
        assert_eq!(cli.get_freq().unwrap(), 7_074_000);
        assert_eq!(cli.get_mode().unwrap(), "PKTUSB");
        cli.set_mode("USB").unwrap();
        assert_eq!(cli.get_mode().unwrap(), "USB");
        assert!(!cli.get_ptt().unwrap());
        cli.set_ptt(true).unwrap();
        assert!(cli.get_ptt().unwrap());
        assert!((cli.get_strength().unwrap() - (-83.0)).abs() < 0.01);
        assert_eq!(cli.get_rf_power().unwrap(), 50);
        cli.set_rf_power(35).unwrap();
        assert_eq!(cli.get_rf_power().unwrap(), 35);
        assert!((cli.get_tx_power_watts(7_074_000, "USB").unwrap().unwrap() - 35.0).abs() < 0.1);
        assert!((cli.get_swr().unwrap() - 1.35).abs() < 0.01);
        drop(cli);
        server.join().unwrap();
    }

    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FakeAudio {
        playing: Arc<AtomicBool>,
        no_output: bool,
    }

    impl TxAudio for FakeAudio {
        fn has_output(&self) -> bool {
            !self.no_output
        }
        fn queue_tx_with_lead(&self, _: &[f32], _: u32, _: u16, _: f32) {
            self.playing.store(true, Ordering::SeqCst);
        }
        fn is_tx_playing(&self) -> bool {
            self.playing.load(Ordering::SeqCst)
        }
        fn abort_tx(&self) {
            self.playing.store(false, Ordering::SeqCst);
        }
    }

    #[derive(Clone, Copy)]
    enum Act {
        Normal,
        /// Close the connection without replying.
        Drop,
        /// Obey, but reply after the client has given up.
        Late,
        Reject,
        Reply(&'static str),
    }

    /// (connection number, command line)
    type Seen = Arc<Mutex<Vec<(usize, String)>>>;

    fn mock(act: impl Fn(usize, &str) -> Act + Send + Sync + 'static) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = Seen::default();
        let log = seen.clone();
        let act = Arc::new(act);
        thread::spawn(move || {
            for (n, stream) in listener.incoming().map_while(Result::ok).enumerate() {
                let (log, act) = (log.clone(), act.clone());
                thread::spawn(move || {
                    let mut writer = stream.try_clone().unwrap();
                    for line in BufReader::new(stream).lines().map_while(Result::ok) {
                        log.lock().unwrap().push((n, line.clone()));
                        let reply = match line.split(' ').next().unwrap() {
                            "f" => "14074000",
                            "m" => "PKTUSB\n2400",
                            "t" => "0",
                            "l" => "1.5",
                            _ => "RPRT 0",
                        };
                        let reply = match act(n, &line) {
                            Act::Normal => reply,
                            Act::Drop => {
                                let _ = writer.shutdown(std::net::Shutdown::Both);
                                return;
                            }
                            Act::Late => {
                                thread::sleep(Duration::from_millis(1000));
                                reply
                            }
                            Act::Reject => "RPRT -11",
                            Act::Reply(r) => r,
                        };
                        let _ = writeln!(writer, "{reply}");
                    }
                });
            }
        });
        (addr, seen)
    }

    struct Rig {
        cmd: Sender<RadioCommand>,
        evt: Receiver<RadioEvent>,
        playing: Arc<AtomicBool>,
        seen: Seen,
        finished: usize,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl Rig {
        fn start(vox_ptt: bool, act: impl Fn(usize, &str) -> Act + Send + Sync + 'static) -> Self {
            Self::start_with(vox_ptt, FakeAudio::default(), act)
        }

        fn start_with(
            vox_ptt: bool,
            audio: FakeAudio,
            act: impl Fn(usize, &str) -> Act + Send + Sync + 'static,
        ) -> Self {
            let (addr, seen) = mock(act);
            let (cmd, cmd_rx) = crossbeam_channel::unbounded();
            let (evt_tx, evt) = crossbeam_channel::unbounded();
            let playing = audio.playing.clone();
            let worker = thread::spawn(move || {
                let tx = TxMode {
                    vox_ptt,
                    vox_lead_ms: 0,
                };
                // As the driver starts it: a TX can arrive before the first poll.
                let state = RadioState {
                    rf_mode: "PKTUSB".to_string(),
                    ..Default::default()
                };
                run_radio(&addr, &audio, tx, state, &cmd_rx, &evt_tx);
            });
            let mut rig = Self {
                cmd,
                evt,
                playing,
                seen,
                finished: 0,
                worker: Some(worker),
            };
            rig.wait_connected(true);
            rig
        }

        fn next(&mut self, timeout: Duration) -> Option<RadioEvent> {
            let e = self.evt.recv_timeout(timeout).ok();
            self.finished += usize::from(matches!(e, Some(RadioEvent::TxFinished | RadioEvent::TxAborted)));
            e
        }

        fn wait_connected(&mut self, want: bool) {
            loop {
                match self.next(Duration::from_secs(5)).expect("state change") {
                    RadioEvent::StateChanged(s) if s.connected == want => return,
                    _ => {}
                }
            }
        }

        /// Collect events for a while.
        fn settle(&mut self, ms: u64) {
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                self.next(left);
            }
        }

        fn transmit(&self, seconds: f32) {
            let _ = self.cmd.send(RadioCommand::TransmitAudio {
                samples: vec![0.0; (seconds * 12_000.0) as usize],
                sample_rate: 12_000,
            });
        }

        /// PTT commands the server received, with connection numbers.
        fn ptt(&self) -> Vec<(usize, String)> {
            let seen = self.seen.lock().unwrap();
            seen.iter().filter(|c| c.1.starts_with("T ")).cloned().collect()
        }

        fn first_on(&self, conn: usize) -> Option<String> {
            let seen = self.seen.lock().unwrap();
            seen.iter().find(|c| c.0 == conn).map(|c| c.1.clone())
        }

        fn stop(&mut self) {
            let _ = self.cmd.send(RadioCommand::Shutdown);
            if let Some(w) = self.worker.take() {
                w.join().unwrap();
            }
        }
    }

    #[test]
    fn ptt_timeout_unkeys_on_a_fresh_connection() {
        let mut rig = Rig::start(false, |n, c| match (n, c) {
            (0, "T 1") => Act::Late,
            _ => Act::Normal,
        });
        rig.transmit(30.0);
        rig.wait_connected(false);
        rig.wait_connected(true);
        rig.settle(600);
        assert_eq!(rig.first_on(1).as_deref(), Some("T 0"));
        assert!(!rig.playing.load(Ordering::SeqCst));
        assert_eq!(rig.finished, 1);
        rig.stop();
    }

    #[test]
    fn meter_timeout_during_tx_drops_the_connection_and_unkeys() {
        let mut rig = Rig::start(false, |n, c| match (n, c) {
            (0, "l SWR") => Act::Late,
            _ => Act::Normal,
        });
        rig.transmit(30.0);
        rig.wait_connected(false);
        rig.wait_connected(true);
        assert_eq!(rig.first_on(1).as_deref(), Some("T 0"));
        assert_eq!(rig.finished, 1);
        rig.stop();
    }

    #[test]
    fn rejected_ptt_falls_back_to_vox_and_still_sends_unkey() {
        let mut rig = Rig::start(false, |_, c| match c {
            "T 1" | "T 0" => Act::Reject,
            _ => Act::Normal,
        });
        rig.transmit(0.2);
        rig.settle(1500);
        assert_eq!(rig.ptt(), [(0, "T 1".into()), (0, "T 0".into())]);
        assert_eq!(rig.finished, 1);
        rig.stop();
    }

    #[test]
    fn rejected_unkey_is_retried() {
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let mut rig = Rig::start(false, move |_, c| {
            if c == "T 0" && tries.fetch_add(1, Ordering::SeqCst) == 0 {
                Act::Reject
            } else {
                Act::Normal
            }
        });
        rig.transmit(0.2);
        rig.settle(1500);
        assert_eq!(rig.ptt().iter().filter(|c| c.1 == "T 0").count(), 2);
        rig.stop();
    }

    #[test]
    fn dropped_connection_mid_tx_unkeys_until_delivered() {
        let dropped = AtomicBool::new(false);
        let mut rig = Rig::start(false, move |n, c| match (n, c) {
            (0, "l SWR") => {
                dropped.store(true, Ordering::SeqCst);
                Act::Drop
            }
            (1 | 2, "T 0") => Act::Drop,
            _ => Act::Normal,
        });
        rig.transmit(30.0);
        rig.wait_connected(false);
        rig.wait_connected(true);
        rig.settle(300);
        for conn in 1..=3 {
            assert_eq!(rig.first_on(conn).as_deref(), Some("T 0"), "connection {conn}");
        }
        assert!(!rig.playing.load(Ordering::SeqCst));
        assert_eq!(rig.finished, 1);
        rig.stop();
    }

    #[test]
    fn tx_commands_queued_while_disconnected_are_not_executed() {
        let mut rig = Rig::start(false, |n, c| match (n, c) {
            (0, "f") => Act::Drop,
            _ => Act::Normal,
        });
        rig.wait_connected(false);
        // More than the reconnect wait can consume one by one.
        for _ in 0..30 {
            rig.transmit(0.1);
            let _ = rig.cmd.send(RadioCommand::SetPtt(true));
        }
        rig.wait_connected(true);
        rig.settle(600);
        assert!(!rig.ptt().iter().any(|c| c.1 == "T 1"), "{:?}", rig.ptt());
        rig.stop();
    }

    #[test]
    fn vox_reconnect_sends_no_ptt() {
        let mut rig = Rig::start(true, |n, c| match (n, c) {
            (0, "l SWR") => Act::Drop,
            _ => Act::Normal,
        });
        rig.transmit(30.0);
        rig.wait_connected(false);
        rig.wait_connected(true);
        rig.settle(600);
        assert!(rig.ptt().is_empty(), "{:?}", rig.ptt());
        assert_eq!(rig.finished, 1);
        rig.stop();
    }

    #[test]
    fn abort_unkeys_a_manual_key() {
        let mut rig = Rig::start(false, |_, _| Act::Normal);
        let _ = rig.cmd.send(RadioCommand::SetPtt(true));
        let _ = rig.cmd.send(RadioCommand::AbortTx);
        rig.settle(300);
        assert_eq!(rig.ptt(), [(0, "T 1".into()), (0, "T 0".into())]);
        rig.stop();
    }

    #[test]
    fn shutdown_while_disconnected_still_unkeys() {
        let mut rig = Rig::start(false, |n, c| match (n, c) {
            (0, "l SWR") => Act::Drop,
            _ => Act::Normal,
        });
        rig.transmit(30.0);
        rig.wait_connected(false);
        rig.stop();
        thread::sleep(Duration::from_millis(100));
        assert!(rig.ptt().contains(&(1, "T 0".into())), "{:?}", rig.ptt());
    }

    /// Transmit for a while and return every power reading reported, plus log lines.
    fn power_readings(rig: &mut Rig) -> (Vec<Option<f32>>, Vec<String>) {
        rig.transmit(0.7);
        let (mut readings, mut logs) = (Vec::new(), Vec::new());
        loop {
            match rig.next(Duration::from_secs(5)).expect("event") {
                RadioEvent::StateChanged(s) if s.ptt => readings.push(s.tx_power_w),
                RadioEvent::Log(m) => logs.push(m),
                RadioEvent::TxFinished => return (readings, logs),
                _ => {}
            }
        }
    }

    #[test]
    fn relative_meter_is_converted_by_hamlib() {
        let mut rig = Rig::start(false, |_, c| match c {
            "l RFPOWER_METER_WATTS" => Act::Reject,
            "l RFPOWER_METER" => Act::Reply("0.5"),
            "\\power2mW 0.5 14074000 PKTUSB" => Act::Reply("5000"),
            _ => Act::Normal,
        });
        let (readings, _) = power_readings(&mut rig);
        assert_eq!(readings.last(), Some(&Some(5.0)), "{readings:?}");
        rig.stop();
    }

    #[test]
    fn unknown_watts_are_reported_as_none_and_logged_once() {
        let mut rig = Rig::start(false, |_, c| match c {
            "l RFPOWER_METER_WATTS" => Act::Reject,
            "l RFPOWER_METER" => Act::Reply("0.5"),
            c if c.starts_with("\\power2mW") => Act::Reject,
            _ => Act::Normal,
        });
        let (mut readings, mut logs) = power_readings(&mut rig);
        let second = power_readings(&mut rig);
        readings.extend(second.0);
        logs.extend(second.1);
        assert!(readings.iter().all(Option::is_none), "{readings:?}");
        let warnings = logs.iter().filter(|m| m.contains("power limit")).count();
        assert_eq!(warnings, 1, "{logs:?}");
        rig.stop();
    }

    #[test]
    fn old_power_reading_does_not_linger() {
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let mut rig = Rig::start(false, move |_, c| match c {
            "l RFPOWER_METER_WATTS" if asked.fetch_add(1, Ordering::SeqCst) == 0 => {
                Act::Reply("42")
            }
            "l RFPOWER_METER_WATTS" | "l RFPOWER_METER" => Act::Reject,
            _ => Act::Normal,
        });
        let (first, _) = power_readings(&mut rig);
        assert!(first.contains(&Some(42.0)), "{first:?}");
        assert_eq!(first.last(), Some(&None), "{first:?}");
        rig.stop();
    }

    #[test]
    fn ptt_error_reply_is_not_keyed() {
        let mut rig = Rig::start(false, |_, c| match c {
            "t" => Act::Reject,
            _ => Act::Normal,
        });
        let end = Instant::now() + Duration::from_millis(800);
        while Instant::now() < end {
            if let Some(RadioEvent::StateChanged(s)) = rig.next(Duration::from_millis(100)) {
                assert!(!s.ptt);
            }
        }
        rig.stop();
    }

    #[test]
    fn no_output_device_means_no_keying() {
        for vox in [false, true] {
            let audio = FakeAudio {
                no_output: true,
                ..Default::default()
            };
            let mut rig = Rig::start_with(vox, audio, |_, _| Act::Normal);
            rig.transmit(0.2);
            let (mut started, mut logged) = (false, false);
            let end = Instant::now() + Duration::from_millis(800);
            while Instant::now() < end {
                match rig.next(Duration::from_millis(100)) {
                    Some(RadioEvent::TxStarted) => started = true,
                    Some(RadioEvent::Log(m)) => logged |= m.contains("TX refused"),
                    _ => {}
                }
            }
            assert!(logged && !started);
            // Reported as aborted, exactly once, so the app doesn't wait for it.
            assert_eq!(rig.finished, 1);
            assert!(rig.ptt().is_empty(), "{:?}", rig.ptt());
            rig.stop();
        }
    }
}
