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

#[cfg(test)]
mod tests {
    use super::*;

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
