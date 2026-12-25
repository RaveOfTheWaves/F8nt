//! Core radio contract for F8nt.
//!
//! This crate defines the protocol-independent types every radio backend
//! speaks ([`RadioState`], [`RadioCommand`], [`RadioEvent`], [`RadioHandle`]),
//! the [`RadioDriver`] trait a backend implements, and a [`RadioRegistry`] that
//! lets the application select a driver by its protocol id at runtime.
//!
//! It has no protocol-specific dependencies: each protocol (TCI, Hamlib,
//! simulator, FlexRadio, ...) lives in its own crate that depends on this one.
//!
//! # Writing a new driver
//!
//! ```
//! use f8nt_radio::{RadioCommand, RadioDriver, RadioEvent, RadioHandle, RadioState};
//!
//! pub struct DummyConfig { pub initial_freq_hz: u64 }
//! pub struct DummyDriver { cfg: DummyConfig }
//!
//! impl RadioDriver for DummyDriver {
//!     fn id(&self) -> &'static str { "dummy" }
//!     fn display_name(&self) -> &'static str { "Dummy radio" }
//!     fn spawn(&self) -> RadioHandle {
//!         let freq = self.cfg.initial_freq_hz;
//!         RadioHandle::spawn_worker("radio-dummy", move |cmd_rx, evt_tx| {
//!             let state = RadioState { dial_freq_hz: freq, connected: true, ..Default::default() };
//!             let _ = evt_tx.send(RadioEvent::StateChanged(state));
//!             while let Ok(cmd) = cmd_rx.recv() {
//!                 if matches!(cmd, RadioCommand::Shutdown) { break; }
//!             }
//!         })
//!     }
//! }
//!
//! let h = DummyDriver { cfg: DummyConfig { initial_freq_hz: 7_074_000 } }.spawn();
//! h.shutdown();
//! ```

use std::thread::{self, JoinHandle};

pub use crossbeam_channel::{Receiver, Sender};

/// Capacity of the bounded event channel created by [`RadioHandle::spawn_worker`].
pub const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Snapshot of live transceiver state reported to the UI and state machine.
#[derive(Debug, Clone)]
pub struct RadioState {
    pub backend_name: String,
    pub connected: bool,
    pub device_info: String,
    pub dial_freq_hz: u64,
    pub rf_mode: String,
    pub ptt: bool,
    pub s_meter_dbm: Option<f32>,
    /// Radio TX drive / RF power setting in percent (0..=100).
    pub tx_drive_pct: Option<u8>,
    pub tx_power_w: Option<f32>,
    pub tx_swr: Option<f32>,
    /// Power amplifier temperature in °C, where the radio reports it.
    pub pa_temp_c: Option<f32>,
    /// DC supply voltage, where the radio reports it.
    pub supply_volts: Option<f32>,
    pub audio_sample_rate: u32,
    pub last_error: Option<String>,
}

impl Default for RadioState {
    fn default() -> Self {
        Self {
            backend_name: "NONE".to_string(),
            connected: false,
            device_info: String::new(),
            dial_freq_hz: 14_074_000,
            rf_mode: "DIGU".to_string(),
            ptt: false,
            s_meter_dbm: None,
            tx_drive_pct: None,
            tx_power_w: None,
            tx_swr: None,
            pa_temp_c: None,
            supply_volts: None,
            audio_sample_rate: 48_000,
            last_error: None,
        }
    }
}

/// Commands sent from the application controller to the active radio backend.
#[derive(Debug, Clone)]
pub enum RadioCommand {
    SetFreq(u64),
    SetMode(String),
    SetPtt(bool),
    /// Key PTT and transmit mono f32 audio (at `sample_rate` Hz), then unkey.
    TransmitAudio {
        samples: Vec<f32>,
        sample_rate: u32,
    },
    /// Immediately abort any in-progress transmission and drop PTT.
    AbortTx,
    SetDrive(u8),
    Shutdown,
}

/// Events emitted by the radio backend to the application controller / DSP.
#[derive(Debug, Clone)]
pub enum RadioEvent {
    StateChanged(RadioState),
    RxAudio {
        samples: Vec<f32>,
        sample_rate: u32,
    },
    TxStarted,
    TxFinished,
    /// A requested transmission was refused or cut short by the radio side: the message
    /// did not go out whole and must not be counted as sent.
    TxAborted,
    Log(String),
}

/// Active radio worker handle.
pub struct RadioHandle {
    pub cmd_tx: Sender<RadioCommand>,
    pub evt_rx: Receiver<RadioEvent>,
    worker: Option<JoinHandle<()>>,
}

impl RadioHandle {
    pub fn new(
        cmd_tx: Sender<RadioCommand>,
        evt_rx: Receiver<RadioEvent>,
        worker: JoinHandle<()>,
    ) -> Self {
        Self {
            cmd_tx,
            evt_rx,
            worker: Some(worker),
        }
    }

    /// Spawn a named worker thread with a fresh command channel (unbounded)
    /// and event channel (bounded, [`EVENT_CHANNEL_CAPACITY`]), returning the
    /// handle. This is the standard way for a driver to implement
    /// [`RadioDriver::spawn`].
    ///
    /// The worker must exit when it receives [`RadioCommand::Shutdown`] or
    /// when the command channel disconnects.
    pub fn spawn_worker<F>(thread_name: &str, worker: F) -> Self
    where
        F: FnOnce(Receiver<RadioCommand>, Sender<RadioEvent>) + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<RadioCommand>();
        let (evt_tx, evt_rx) = crossbeam_channel::bounded::<RadioEvent>(EVENT_CHANNEL_CAPACITY);
        let handle = thread::Builder::new()
            .name(thread_name.to_string())
            .spawn(move || worker(cmd_rx, evt_tx))
            .unwrap_or_else(|e| panic!("spawn {thread_name} thread: {e}"));
        Self::new(cmd_tx, evt_rx, handle)
    }

    pub fn send(&self, cmd: RadioCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn shutdown(mut self) {
        let _ = self.cmd_tx.send(RadioCommand::AbortTx);
        let _ = self.cmd_tx.send(RadioCommand::Shutdown);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

/// A radio protocol backend that can be started to produce a [`RadioHandle`].
///
/// A driver is a cheap, already-configured value (it owns its typed config);
/// [`RadioDriver::spawn`] starts the worker thread. Drivers are `Send + Sync`
/// so they can be stored in a [`RadioRegistry`] and shared freely.
pub trait RadioDriver: Send + Sync {
    /// Stable, lowercase protocol id used for selection (e.g. `"tci"`, `"hamlib"`).
    fn id(&self) -> &'static str;
    /// Human-readable protocol name (e.g. `"Expert Electronics TCI"`).
    fn display_name(&self) -> &'static str;
    /// Start the backend worker and return its handle.
    fn spawn(&self) -> RadioHandle;
}

impl<D: RadioDriver + ?Sized> RadioDriver for Box<D> {
    fn id(&self) -> &'static str {
        (**self).id()
    }
    fn display_name(&self) -> &'static str {
        (**self).display_name()
    }
    fn spawn(&self) -> RadioHandle {
        (**self).spawn()
    }
}

/// A set of configured drivers, selectable by protocol id.
///
/// Registering a driver whose id is already present replaces the earlier one.
#[derive(Default)]
pub struct RadioRegistry {
    drivers: Vec<Box<dyn RadioDriver>>,
}

impl RadioRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add (or replace, by id) a driver.
    pub fn register<D: RadioDriver + 'static>(&mut self, driver: D) -> &mut Self {
        let boxed: Box<dyn RadioDriver> = Box::new(driver);
        match self.drivers.iter().position(|d| d.id() == boxed.id()) {
            Some(i) => self.drivers[i] = boxed,
            None => self.drivers.push(boxed),
        }
        self
    }

    /// Builder-style [`register`](Self::register).
    pub fn with<D: RadioDriver + 'static>(mut self, driver: D) -> Self {
        self.register(driver);
        self
    }

    /// Look up a driver by protocol id (case-insensitive).
    pub fn get(&self, id: &str) -> Option<&dyn RadioDriver> {
        self.drivers
            .iter()
            .find(|d| d.id().eq_ignore_ascii_case(id))
            .map(|d| d.as_ref())
    }

    /// Spawn the driver registered under `id`, if any.
    pub fn spawn(&self, id: &str) -> Option<RadioHandle> {
        self.get(id).map(|d| d.spawn())
    }

    /// Registered drivers in registration order.
    pub fn drivers(&self) -> impl Iterator<Item = &dyn RadioDriver> {
        self.drivers.iter().map(|d| d.as_ref())
    }

    /// Registered protocol ids in registration order.
    pub fn ids(&self) -> Vec<&'static str> {
        self.drivers.iter().map(|d| d.id()).collect()
    }
}

/// Simple linear resampler for mono `f32` audio.
pub fn resample_linear(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return input.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = input.get(idx).copied().unwrap_or(0.0);
        let s1 = input.get(idx + 1).copied().unwrap_or(s0);
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

/// Low-pass corner used before downsampling, as a fraction of the output rate.
const ANTI_ALIAS_CUTOFF: f64 = 5.0 / 12.0;
/// Width of the filter's transition band, as a fraction of the output rate.
const ANTI_ALIAS_TRANSITION: f64 = 1.0 / 6.0;

/// Chunk-by-chunk linear resampler for a continuous mono `f32` stream.
///
/// Unlike [`resample_linear`], which rounds the output length of every buffer it
/// is given, this carries the fractional read position across calls, so chunk
/// sizes do not change the output rate (and therefore the pitch). When
/// downsampling, a windowed-sinc low-pass runs first: for a 12 kHz output it is
/// flat to about 4 kHz and stops from 6 kHz up.
#[derive(Debug, Clone)]
pub struct StreamResampler {
    to_rate: u32,
    from_rate: u32,
    /// Next output position in units of `1 / to_rate` input samples, counted
    /// from `last`.
    pos: u64,
    /// Final (filtered) sample of the previous chunk.
    last: Option<f32>,
    /// Anti-alias FIR coefficients; empty when not downsampling.
    taps: Vec<f32>,
    /// The `taps.len() - 1` most recent raw input samples.
    history: Vec<f32>,
}

impl StreamResampler {
    pub fn new(to_rate: u32) -> Self {
        Self {
            to_rate,
            from_rate: 0,
            pos: 0,
            last: None,
            taps: Vec::new(),
            history: Vec::new(),
        }
    }

    /// Forget all stream state, as before the first chunk.
    pub fn reset(&mut self) {
        *self = Self::new(self.to_rate);
    }

    /// Resample the next chunk. A change of `from_rate` starts a new stream.
    pub fn process(&mut self, input: &[f32], from_rate: u32) -> Vec<f32> {
        if input.is_empty() || from_rate == 0 || self.to_rate == 0 {
            return Vec::new();
        }
        if from_rate != self.from_rate {
            self.reset();
            self.from_rate = from_rate;
            if from_rate > self.to_rate {
                self.taps = low_pass_taps(from_rate, self.to_rate);
                self.history = vec![0.0; self.taps.len() - 1];
            }
        }
        if from_rate == self.to_rate {
            return input.to_vec();
        }

        let filtered;
        let input = if self.taps.is_empty() {
            input
        } else {
            filtered = self.low_pass(input);
            &filtered[..]
        };

        let to = u64::from(self.to_rate);
        let step = u64::from(from_rate);
        let len = input.len() as u64;
        // The first chunk has no previous sample: start on its first one.
        let prev = match self.last {
            Some(s) => s,
            None => {
                self.pos = to;
                input[0]
            }
        };
        let mut out = Vec::with_capacity((len * to / step) as usize + 1);
        // Index 0 is `prev`, index `n` is `input[n - 1]`.
        while self.pos / to < len {
            let idx = (self.pos / to) as usize;
            let frac = (self.pos % to) as f32 / to as f32;
            let s0 = if idx == 0 { prev } else { input[idx - 1] };
            let s1 = input[idx];
            out.push(s0 + (s1 - s0) * frac);
            self.pos += step;
        }
        self.pos -= len * to;
        self.last = input.last().copied();
        out
    }

    fn low_pass(&mut self, input: &[f32]) -> Vec<f32> {
        let mut buf = std::mem::take(&mut self.history);
        buf.extend_from_slice(input);
        let out = buf
            .windows(self.taps.len())
            .map(|w| w.iter().zip(&self.taps).map(|(s, t)| s * t).sum())
            .collect();
        buf.drain(..input.len());
        self.history = buf;
        out
    }
}

/// Blackman-windowed sinc low-pass with unity gain at DC.
fn low_pass_taps(from_rate: u32, to_rate: u32) -> Vec<f32> {
    use std::f64::consts::PI;
    let cutoff = f64::from(to_rate) * ANTI_ALIAS_CUTOFF / f64::from(from_rate);
    let width = f64::from(to_rate) * ANTI_ALIAS_TRANSITION / f64::from(from_rate);
    // A Blackman window's transition band is about 5.5 / len wide.
    let len = (5.5 / width).ceil() as usize | 1;
    let mid = (len / 2) as f64;
    let mut taps: Vec<f64> = (0..len)
        .map(|i| {
            let x = i as f64 - mid;
            let sinc = if x == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * x).sin() / (PI * x)
            };
            let a = 2.0 * PI * i as f64 / (len - 1) as f64;
            sinc * (0.42 - 0.5 * a.cos() + 0.08 * (2.0 * a).cos())
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    taps.into_iter().map(|t| t as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    /// Feed `src` through a 12 kHz [`StreamResampler`] in chunks cycling through `sizes`.
    fn stream(src: &[f32], rate: u32, sizes: &[usize]) -> Vec<f32> {
        let mut rs = StreamResampler::new(12_000);
        let mut out = Vec::new();
        let mut rest = src;
        for &n in sizes.iter().cycle() {
            if rest.is_empty() {
                break;
            }
            let (chunk, tail) = rest.split_at(n.min(rest.len()));
            out.extend(rs.process(chunk, rate));
            rest = tail;
        }
        out
    }

    /// Frequency from interpolated rising zero crossings.
    fn measure_hz(s: &[f32], rate: f64) -> f64 {
        let crossings: Vec<f64> = s
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
            .map(|(i, w)| i as f64 + f64::from(-w[0] / (w[1] - w[0])))
            .collect();
        let span = crossings[crossings.len() - 1] - crossings[0];
        (crossings.len() - 1) as f64 * rate / span
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt()
    }

    const CHUNKS: [&[usize]; 5] = [&[512], &[1024], &[441], &[1, 7, 4096, 333, 2], &[1_000_000]];

    #[test]
    fn stream_resampling_does_not_drift() {
        for rate in [44_100, 48_000] {
            let src = tone(1500.0, rate, 15 * rate as usize);
            for sizes in CHUNKS {
                let out = stream(&src, rate, sizes);
                assert!(
                    out.len().abs_diff(180_000) <= 1,
                    "{rate} {sizes:?}: {} samples",
                    out.len()
                );
                let hz = measure_hz(&out[1200..], 12_000.0);
                assert!((hz - 1500.0).abs() < 0.05, "{rate} {sizes:?}: {hz} Hz");
            }
        }
    }

    #[test]
    fn chunking_does_not_change_the_output() {
        for rate in [8_000, 12_000, 44_100, 48_000] {
            let src = tone(1234.0, rate, 20_000);
            let whole = stream(&src, rate, &[20_000]);
            assert_eq!(stream(&src, rate, &[1, 63, 512, 5]), whole, "{rate}");
        }
    }

    #[test]
    fn downsampling_passes_the_audio_band_and_stops_aliases() {
        for rate in [44_100, 48_000] {
            let level = |hz| rms(&stream(&tone(hz, rate, rate as usize), rate, &[512])[1200..]);
            let full = std::f32::consts::FRAC_1_SQRT_2;
            for hz in [200.0, 1500.0, 3000.0] {
                let db = 20.0 * (level(hz) / full).log10();
                assert!(db.abs() < 0.5, "{rate}: {hz} Hz passband {db} dB");
            }
            for hz in [6500.0, 8000.0, 10_500.0, 15_000.0] {
                let db = 20.0 * (level(hz) / full).log10();
                assert!(db < -50.0, "{rate}: {hz} Hz leaked at {db} dB");
            }
        }
    }

    #[test]
    fn rate_change_and_reset_start_a_new_stream() {
        let src = tone(1000.0, 44_100, 4410);
        let fresh = StreamResampler::new(12_000).process(&src, 44_100);
        let mut rs = StreamResampler::new(12_000);
        rs.process(&tone(700.0, 48_000, 1001), 48_000);
        assert_eq!(rs.process(&src, 44_100), fresh);
        rs.reset();
        assert_eq!(rs.process(&src, 44_100), fresh);
    }

    #[test]
    fn resample_preserves_length_ratio() {
        let src: Vec<f32> = (0..1200).map(|i| (i as f32 * 0.01).sin()).collect();
        let up = resample_linear(&src, 12_000, 48_000);
        assert_eq!(up.len(), 4800);
        let down = resample_linear(&up, 48_000, 12_000);
        assert_eq!(down.len(), 1200);
    }

    struct Echo(&'static str);
    impl RadioDriver for Echo {
        fn id(&self) -> &'static str {
            self.0
        }
        fn display_name(&self) -> &'static str {
            "Echo"
        }
        fn spawn(&self) -> RadioHandle {
            let name = self.0.to_string();
            RadioHandle::spawn_worker("radio-echo", move |cmd_rx, evt_tx| {
                let _ = evt_tx.send(RadioEvent::StateChanged(RadioState {
                    backend_name: name,
                    connected: true,
                    ..Default::default()
                }));
                while let Ok(cmd) = cmd_rx.recv() {
                    if let RadioCommand::SetFreq(f) = cmd {
                        let _ = evt_tx.send(RadioEvent::Log(format!("freq {f}")));
                    }
                    if matches!(cmd, RadioCommand::Shutdown) {
                        break;
                    }
                }
            })
        }
    }

    #[test]
    fn registry_selects_and_spawns_by_id() {
        let mut reg = RadioRegistry::new().with(Echo("a")).with(Echo("b"));
        reg.register(Echo("a"));
        assert_eq!(reg.ids(), vec!["a", "b"]);
        assert!(reg.get("B").is_some());
        assert!(reg.spawn("missing").is_none());

        let h = reg.spawn("b").expect("driver b");
        match h.evt_rx.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(RadioEvent::StateChanged(st)) => {
                assert!(st.connected);
                assert_eq!(st.backend_name, "b");
            }
            other => panic!("unexpected {other:?}"),
        }
        h.send(RadioCommand::SetFreq(7_074_000));
        match h.evt_rx.recv_timeout(std::time::Duration::from_secs(1)) {
            Ok(RadioEvent::Log(m)) => assert_eq!(m, "freq 7074000"),
            other => panic!("unexpected {other:?}"),
        }
        h.shutdown();
    }
}
