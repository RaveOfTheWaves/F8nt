//! Direct soundcard (manual / VOX) radio driver for F8nt.
//!
//! RX audio comes from a local soundcard input and TX audio goes out a local
//! soundcard output. There is no CAT: the radio is keyed by its own VOX, so
//! frequency / mode / drive are tracked locally to keep band switching,
//! per-band queues and ADIF logging accurate.

use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use f8nt_audio::SoundcardAudio;
use f8nt_radio::{RadioCommand, RadioDriver, RadioEvent, RadioHandle, RadioState};

/// Protocol id of the direct soundcard driver.
pub const ID: &str = "audio";

/// Settings for the direct soundcard (VOX) backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioConfig {
    /// Audio input device name substring (`None` = system default).
    pub audio_in: Option<String>,
    /// Audio output device name substring (`None` = system default).
    pub audio_out: Option<String>,
    /// VOX trigger lead-in before each transmission, in ms (`0` = none).
    pub vox_lead_ms: u16,
    /// Dial frequency to report initially (tracked locally).
    pub initial_freq_hz: u64,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            audio_in: None,
            audio_out: None,
            vox_lead_ms: 100,
            initial_freq_hz: 14_074_000,
        }
    }
}

/// [`RadioDriver`] for a direct soundcard with radio-side VOX keying.
#[derive(Debug, Clone, Default)]
pub struct AudioDriver {
    pub config: AudioConfig,
}

impl AudioDriver {
    pub fn new(config: AudioConfig) -> Self {
        Self { config }
    }
}

impl RadioDriver for AudioDriver {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Direct Soundcard (VOX)"
    }
    fn spawn(&self) -> RadioHandle {
        spawn(self.config.clone())
    }
}

/// Spawn the direct soundcard radio worker thread.
pub fn spawn(config: AudioConfig) -> RadioHandle {
    RadioHandle::spawn_worker("radio-audio", move |cmd_rx, evt_tx| run(config, cmd_rx, evt_tx))
}

/// The soundcard operations the TX logic needs.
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

fn run(cfg: AudioConfig, cmd_rx: Receiver<RadioCommand>, evt_tx: Sender<RadioEvent>) {
    let audio = SoundcardAudio::open(cfg.audio_in.as_deref(), cfg.audio_out.as_deref(), evt_tx.clone());
    let rx_sample_rate = audio.rx_sample_rate;
    serve(cfg, audio, rx_sample_rate, cmd_rx, evt_tx);
}

fn serve(
    cfg: AudioConfig,
    audio: impl TxAudio,
    rx_sample_rate: u32,
    cmd_rx: Receiver<RadioCommand>,
    evt_tx: Sender<RadioEvent>,
) {
    let mut state = RadioState {
        backend_name: "Soundcard (VOX)".to_string(),
        connected: true,
        device_info: "Manual / VOX".to_string(),
        dial_freq_hz: cfg.initial_freq_hz,
        rf_mode: "USB".to_string(),
        tx_drive_pct: Some(50),
        audio_sample_rate: rx_sample_rate,
        ..Default::default()
    };
    if !audio.has_output() {
        let _ = evt_tx.send(RadioEvent::Log(
            "Audio (VOX): warning — no output device opened; TX audio will not be played".into(),
        ));
    }
    let _ = evt_tx.send(RadioEvent::Log(
        "Audio (VOX): direct soundcard active — enable VOX on your radio for TX".into(),
    ));
    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));

    let mut tx_deadline: Option<Instant> = None;

    loop {
        let cmd = match cmd_rx.recv_timeout(Duration::from_millis(15)) {
            Ok(c) => Some(c),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                audio.abort_tx();
                return;
            }
        };

        if let Some(cmd) = cmd {
            match cmd {
                RadioCommand::Shutdown => {
                    audio.abort_tx();
                    if state.ptt {
                        state.ptt = false;
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                        let _ = evt_tx.send(RadioEvent::TxFinished);
                    }
                    return;
                }
                RadioCommand::SetFreq(hz) => {
                    state.dial_freq_hz = hz;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                RadioCommand::SetMode(m) => {
                    state.rf_mode = m.to_ascii_uppercase();
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                RadioCommand::SetDrive(pct) => {
                    state.tx_drive_pct = Some(pct.min(100));
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                }
                // No CAT PTT in VOX mode; keying happens via TX audio.
                RadioCommand::SetPtt(_) => {}
                RadioCommand::TransmitAudio { samples, sample_rate } => {
                    // VOX keys on the audio itself: with no output nothing goes on
                    // the air, so claim neither PTT nor a transmission.
                    if !audio.has_output() {
                        let device = match &cfg.audio_out {
                            Some(name) => format!("output device '{name}' is not available"),
                            None => "no output device is available".into(),
                        };
                        let _ = evt_tx.send(RadioEvent::Log(format!(
                            "Audio (VOX): TX not sent — {device}"
                        )));
                        let _ = evt_tx.send(RadioEvent::TxAborted);
                        continue;
                    }
                    let gain = state.tx_drive_pct.unwrap_or(100) as f32 / 100.0;
                    audio.queue_tx_with_lead(&samples, sample_rate, cfg.vox_lead_ms, gain);
                    let dur_s = samples.len() as f64 / sample_rate.max(1) as f64
                        + cfg.vox_lead_ms as f64 / 1000.0;
                    tx_deadline = Some(Instant::now() + Duration::from_secs_f64(dur_s + 0.1));
                    state.ptt = true;
                    let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                    let _ = evt_tx.send(RadioEvent::TxStarted);
                }
                RadioCommand::AbortTx => {
                    audio.abort_tx();
                    if state.ptt {
                        tx_deadline = None;
                        state.ptt = false;
                        let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                        let _ = evt_tx.send(RadioEvent::TxFinished);
                    }
                }
            }
        }

        if state.ptt {
            let done_audio = !audio.is_tx_playing();
            let done_time = tx_deadline.map(|d| Instant::now() >= d).unwrap_or(false);
            if done_audio || done_time {
                tx_deadline = None;
                state.ptt = false;
                let _ = evt_tx.send(RadioEvent::StateChanged(state.clone()));
                let _ = evt_tx.send(RadioEvent::TxFinished);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_secs(5);

    /// Receive events until `pred` matches; returns the matching event.
    fn wait_for(h: &RadioHandle, pred: impl Fn(&RadioEvent) -> bool) -> RadioEvent {
        let end = Instant::now() + T;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match h.evt_rx.recv_timeout(left) {
                Ok(e) if pred(&e) => return e,
                Ok(_) => {}
                Err(e) => panic!("timed out waiting for event: {e:?}"),
            }
        }
    }

    fn wait_state(h: &RadioHandle, pred: impl Fn(&RadioState) -> bool) -> RadioState {
        match wait_for(h, |e| matches!(e, RadioEvent::StateChanged(s) if pred(s))) {
            RadioEvent::StateChanged(s) => s,
            _ => unreachable!(),
        }
    }

    /// Stand-in soundcard: "plays" until aborted or its time is up.
    #[derive(Default)]
    struct FakeAudio {
        output: bool,
        until: std::cell::Cell<Option<Instant>>,
    }

    impl TxAudio for FakeAudio {
        fn has_output(&self) -> bool {
            self.output
        }
        fn queue_tx_with_lead(&self, samples: &[f32], sample_rate: u32, _: u16, _: f32) {
            assert!(self.output, "queued audio with no output device");
            let dur = Duration::from_secs_f64(samples.len() as f64 / f64::from(sample_rate));
            self.until.set(Some(Instant::now() + dur));
        }
        fn is_tx_playing(&self) -> bool {
            self.until.get().is_some_and(|t| Instant::now() < t)
        }
        fn abort_tx(&self) {
            self.until.set(None);
        }
    }

    fn spawn_fake(config: AudioConfig, output: bool) -> RadioHandle {
        RadioHandle::spawn_worker("radio-audio-test", move |cmd_rx, evt_tx| {
            let audio = FakeAudio { output, ..Default::default() };
            serve(config, audio, 48_000, cmd_rx, evt_tx)
        })
    }

    #[test]
    fn no_output_device_never_claims_a_transmission() {
        let h = spawn_fake(
            AudioConfig {
                audio_out: Some("SignaLink".into()),
                ..Default::default()
            },
            false,
        );
        wait_state(&h, |_| true);
        h.send(RadioCommand::TransmitAudio {
            samples: vec![0.0; 1200],
            sample_rate: 12_000,
        });
        // A later command marks the point by which TX would have been reported.
        h.send(RadioCommand::SetFreq(7_074_000));
        let mut logged = false;
        let mut aborted = false;
        loop {
            match h.evt_rx.recv_timeout(T).expect("event") {
                RadioEvent::TxStarted | RadioEvent::TxFinished => panic!("claimed a TX"),
                RadioEvent::Log(m) => {
                    logged |= m.contains("TX not sent") && m.contains("'SignaLink'");
                }
                RadioEvent::StateChanged(s) => {
                    assert!(!s.ptt, "claimed PTT");
                    if s.dial_freq_hz == 7_074_000 {
                        break;
                    }
                }
                RadioEvent::TxAborted => aborted = true,
                RadioEvent::RxAudio { .. } => {}
            }
        }
        assert!(logged);
        assert!(aborted, "the app must hear that it did not go out");
        h.shutdown();
    }

    #[test]
    fn id_and_display_name() {
        let d = AudioDriver::default();
        assert_eq!(d.id(), "audio");
        assert_eq!(d.display_name(), "Direct Soundcard (VOX)");
    }

    #[test]
    fn manual_state_tracking() {
        let h = AudioDriver::new(AudioConfig {
            initial_freq_hz: 7_074_000,
            ..Default::default()
        })
        .spawn();
        let st = wait_state(&h, |_| true);
        assert!(st.connected);
        assert_eq!(st.backend_name, "Soundcard (VOX)");
        assert_eq!(st.device_info, "Manual / VOX");
        assert_eq!(st.dial_freq_hz, 7_074_000);
        assert_eq!(st.rf_mode, "USB");
        assert_eq!(st.tx_drive_pct, Some(50));

        h.send(RadioCommand::SetFreq(14_074_000));
        wait_state(&h, |s| s.dial_freq_hz == 14_074_000);
        h.send(RadioCommand::SetMode("usb".into()));
        wait_state(&h, |s| s.rf_mode == "USB");
        h.send(RadioCommand::SetDrive(250));
        wait_state(&h, |s| s.tx_drive_pct == Some(100));
        h.shutdown();
    }

    #[test]
    fn transmit_lifecycle_and_abort() {
        let h = spawn_fake(
            AudioConfig {
                vox_lead_ms: 0,
                ..Default::default()
            },
            true,
        );
        wait_state(&h, |_| true);

        // Short TX completes on its own.
        h.send(RadioCommand::TransmitAudio {
            samples: vec![0.0; 1200],
            sample_rate: 12_000,
        });
        wait_for(&h, |e| matches!(e, RadioEvent::TxStarted));
        wait_for(&h, |e| matches!(e, RadioEvent::TxFinished));

        // Long TX is aborted early.
        h.send(RadioCommand::TransmitAudio {
            samples: vec![0.0; 12_000 * 15],
            sample_rate: 12_000,
        });
        wait_for(&h, |e| matches!(e, RadioEvent::TxStarted));
        let t0 = Instant::now();
        h.send(RadioCommand::AbortTx);
        let st = wait_state(&h, |s| !s.ptt);
        assert!(!st.ptt);
        wait_for(&h, |e| matches!(e, RadioEvent::TxFinished));
        assert!(t0.elapsed() < Duration::from_secs(3));
        h.shutdown();
    }
}
