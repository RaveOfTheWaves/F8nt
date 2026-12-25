//! Shared local soundcard audio I/O via `cpal` (used by the Hamlib and direct VOX backends).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream};
use crossbeam_channel::Sender;

use f8nt_radio::{resample_linear, RadioEvent};

/// Return human-readable list of available audio input and output devices.
pub fn list_audio_devices() -> String {
    let host = cpal::default_host();
    let mut out = String::new();
    out.push_str("=== Audio Input Devices ===\n");
    if let Ok(devs) = host.input_devices() {
        for (i, d) in devs.enumerate() {
            let name = d.name().unwrap_or_else(|_| "<unknown>".into());
            out.push_str(&format!("  [{i}] {name}\n"));
        }
    } else {
        out.push_str("  (none or unavailable)\n");
    }
    out.push_str("=== Audio Output Devices ===\n");
    if let Ok(devs) = host.output_devices() {
        for (i, d) in devs.enumerate() {
            let name = d.name().unwrap_or_else(|_| "<unknown>".into());
            out.push_str(&format!("  [{i}] {name}\n"));
        }
    } else {
        out.push_str("  (none or unavailable)\n");
    }
    out
}

/// Pick the first device whose name contains `filter` (ignoring ASCII case).
///
/// The system default is used only when no device was named: falling back from
/// a named device could put the microphone or desktop audio on the air.
fn select_device<D>(
    filter: Option<&str>,
    devices: impl IntoIterator<Item = D>,
    name: impl Fn(&D) -> Option<String>,
    default: impl FnOnce() -> Option<D>,
) -> Option<D> {
    let Some(sub) = filter else {
        return default();
    };
    let low = sub.to_ascii_lowercase();
    devices
        .into_iter()
        .find(|d| name(d).is_some_and(|n| n.to_ascii_lowercase().contains(&low)))
}

fn find_input_device(filter: Option<&str>) -> Option<Device> {
    let host = cpal::default_host();
    select_device(
        filter,
        host.input_devices().into_iter().flatten(),
        |d| d.name().ok(),
        || host.default_input_device(),
    )
}

fn find_output_device(filter: Option<&str>) -> Option<Device> {
    let host = cpal::default_host();
    select_device(
        filter,
        host.output_devices().into_iter().flatten(),
        |d| d.name().ok(),
        || host.default_output_device(),
    )
}

/// Log line for a direction that is disabled for want of a device.
fn missing_device_message(direction: &str, filter: Option<&str>) -> String {
    let audio = if direction == "input" { "RX" } else { "TX" };
    match filter {
        Some(want) => format!(
            "Audio: {direction} device '{want}' not found ({audio} audio disabled; \
             not falling back to the system default)"
        ),
        None => format!("Audio: no {direction} device found ({audio} audio disabled)"),
    }
}

/// Frequency of the VOX trigger lead-in tone.
pub const VOX_LEAD_TONE_HZ: f32 = 1500.0;
/// Peak level of the VOX lead-in tone (before `gain`).
const VOX_LEAD_PEAK: f32 = 0.5;

/// Scale `samples` by `gain` and prepend a soft-ramped ~1500 Hz lead-in of
/// `lead_ms` milliseconds so a radio's VOX trips before the first FT8 symbol.
///
/// `lead_ms == 0` adds no lead tone. Output is clamped to `[-1.0, 1.0]`.
pub fn prep_vox_lead(samples: &[f32], sample_rate: u32, lead_ms: u16, gain: f32) -> Vec<f32> {
    let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
    let lead_len = (sample_rate as u64 * lead_ms as u64 / 1000) as usize;
    let mut out = Vec::with_capacity(lead_len + samples.len());
    let sr = sample_rate.max(1) as f32;
    for i in 0..lead_len {
        // Raised-sine ramp up over the first half of the lead-in, hold, so it
        // joins the payload at full level without a click.
        let ramp = ((i as f32 / (lead_len as f32 * 0.5).max(1.0)).min(1.0) * std::f32::consts::FRAC_PI_2)
            .sin();
        let t = i as f32 / sr;
        let s = (2.0 * std::f32::consts::PI * VOX_LEAD_TONE_HZ * t).sin() * VOX_LEAD_PEAK * ramp;
        out.push((s * gain).clamp(-1.0, 1.0));
    }
    out.extend(samples.iter().map(|&s| (s * gain).clamp(-1.0, 1.0)));
    out
}

/// Manages active `cpal` RX and TX streams for soundcard-based radio operation.
pub struct SoundcardAudio {
    _in_stream: Option<Stream>,
    _out_stream: Option<Stream>,
    pub rx_sample_rate: u32,
    pub tx_sample_rate: u32,
    tx_buf: Arc<Mutex<VecDeque<f32>>>,
    tx_active: Arc<AtomicBool>,
}

impl SoundcardAudio {
    pub fn open(
        in_filter: Option<&str>,
        out_filter: Option<&str>,
        evt_tx: Sender<RadioEvent>,
    ) -> Self {
        let tx_buf = Arc::new(Mutex::new(VecDeque::<f32>::new()));
        let tx_active = Arc::new(AtomicBool::new(false));

        let (in_stream, rx_sr) = Self::open_input(in_filter, evt_tx.clone());
        let (out_stream, tx_sr) =
            Self::open_output(out_filter, tx_buf.clone(), tx_active.clone(), evt_tx);

        Self {
            _in_stream: in_stream,
            _out_stream: out_stream,
            rx_sample_rate: rx_sr,
            tx_sample_rate: tx_sr,
            tx_buf,
            tx_active,
        }
    }

    fn open_input(
        filter: Option<&str>,
        evt_tx: Sender<RadioEvent>,
    ) -> (Option<Stream>, u32) {
        let Some(dev) = find_input_device(filter) else {
            let _ = evt_tx.send(RadioEvent::Log(missing_device_message("input", filter)));
            return (None, 48_000);
        };
        let dev_name = dev.name().unwrap_or_else(|_| "default".into());
        let Ok(cfg) = dev.default_input_config() else {
            let _ = evt_tx.send(RadioEvent::Log(format!(
                "Audio: failed to query input config for {dev_name}"
            )));
            return (None, 48_000);
        };
        let sr = cfg.sample_rate().0;
        let ch = cfg.channels() as usize;
        let err_tx = evt_tx.clone();
        let err_fn = move |e| {
            let _ = err_tx.send(RadioEvent::Log(format!("Audio RX error: {e}")));
        };

        let tx_cb = evt_tx.clone();
        let stream_res = match cfg.sample_format() {
            SampleFormat::F32 => dev.build_input_stream(
                &cfg.into(),
                move |data: &[f32], _| {
                    let mono: Vec<f32> = if ch <= 1 {
                        data.to_vec()
                    } else {
                        data.chunks_exact(ch)
                            .map(|f| f.iter().copied().sum::<f32>() / ch as f32)
                            .collect()
                    };
                    let _ = tx_cb.try_send(RadioEvent::RxAudio {
                        samples: mono,
                        sample_rate: sr,
                    });
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_input_stream(
                &cfg.into(),
                move |data: &[i16], _| {
                    let mono: Vec<f32> = if ch <= 1 {
                        data.iter().map(|&s| s as f32 / 32768.0).collect()
                    } else {
                        data.chunks_exact(ch)
                            .map(|f| {
                                f.iter().map(|&s| s as f32 / 32768.0).sum::<f32>() / ch as f32
                            })
                            .collect()
                    };
                    let _ = tx_cb.try_send(RadioEvent::RxAudio {
                        samples: mono,
                        sample_rate: sr,
                    });
                },
                err_fn,
                None,
            ),
            SampleFormat::U16 => dev.build_input_stream(
                &cfg.into(),
                move |data: &[u16], _| {
                    let mono: Vec<f32> = if ch <= 1 {
                        data.iter()
                            .map(|&s| (s as f32 / 32768.0) - 1.0)
                            .collect()
                    } else {
                        data.chunks_exact(ch)
                            .map(|f| {
                                f.iter()
                                    .map(|&s| (s as f32 / 32768.0) - 1.0)
                                    .sum::<f32>()
                                    / ch as f32
                            })
                            .collect()
                    };
                    let _ = tx_cb.try_send(RadioEvent::RxAudio {
                        samples: mono,
                        sample_rate: sr,
                    });
                },
                err_fn,
                None,
            ),
            _ => {
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio: unsupported input sample format on {dev_name}"
                )));
                return (None, sr);
            }
        };

        match stream_res {
            Ok(stream) => {
                if let Err(e) = stream.play() {
                    let _ = evt_tx.send(RadioEvent::Log(format!(
                        "Audio: failed to start input stream: {e}"
                    )));
                    return (None, sr);
                }
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio RX: opened '{dev_name}' @ {sr} Hz ({ch} ch)"
                )));
                (Some(stream), sr)
            }
            Err(e) => {
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio: failed to open input '{dev_name}': {e}"
                )));
                (None, sr)
            }
        }
    }

    fn open_output(
        filter: Option<&str>,
        tx_buf: Arc<Mutex<VecDeque<f32>>>,
        tx_active: Arc<AtomicBool>,
        evt_tx: Sender<RadioEvent>,
    ) -> (Option<Stream>, u32) {
        let Some(dev) = find_output_device(filter) else {
            let _ = evt_tx.send(RadioEvent::Log(missing_device_message("output", filter)));
            return (None, 48_000);
        };
        let dev_name = dev.name().unwrap_or_else(|_| "default".into());
        let Ok(cfg) = dev.default_output_config() else {
            let _ = evt_tx.send(RadioEvent::Log(format!(
                "Audio: failed to query output config for {dev_name}"
            )));
            return (None, 48_000);
        };
        let sr = cfg.sample_rate().0;
        let ch = cfg.channels() as usize;
        let err_tx = evt_tx.clone();
        let err_fn = move |e| {
            let _ = err_tx.send(RadioEvent::Log(format!("Audio TX error: {e}")));
        };

        let stream_res = match cfg.sample_format() {
            SampleFormat::F32 => dev.build_output_stream(
                &cfg.into(),
                move |data: &mut [f32], _| {
                    if !tx_active.load(Ordering::Relaxed) {
                        data.fill(0.0);
                        return;
                    }
                    let mut guard = tx_buf.lock().unwrap();
                    for frame in data.chunks_exact_mut(ch) {
                        let s = guard.pop_front().unwrap_or(0.0);
                        for out in frame.iter_mut() {
                            *out = s;
                        }
                    }
                    if guard.is_empty() {
                        tx_active.store(false, Ordering::Relaxed);
                    }
                },
                err_fn,
                None,
            ),
            SampleFormat::I16 => dev.build_output_stream(
                &cfg.into(),
                move |data: &mut [i16], _| {
                    if !tx_active.load(Ordering::Relaxed) {
                        data.fill(0);
                        return;
                    }
                    let mut guard = tx_buf.lock().unwrap();
                    for frame in data.chunks_exact_mut(ch) {
                        let s = (guard.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0) * 32767.0)
                            .round() as i16;
                        for out in frame.iter_mut() {
                            *out = s;
                        }
                    }
                    if guard.is_empty() {
                        tx_active.store(false, Ordering::Relaxed);
                    }
                },
                err_fn,
                None,
            ),
            _ => {
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio: unsupported output sample format on {dev_name}"
                )));
                return (None, sr);
            }
        };

        match stream_res {
            Ok(stream) => {
                if let Err(e) = stream.play() {
                    let _ = evt_tx.send(RadioEvent::Log(format!(
                        "Audio: failed to start output stream: {e}"
                    )));
                    return (None, sr);
                }
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio TX: opened '{dev_name}' @ {sr} Hz ({ch} ch)"
                )));
                (Some(stream), sr)
            }
            Err(e) => {
                let _ = evt_tx.send(RadioEvent::Log(format!(
                    "Audio: failed to open output '{dev_name}': {e}"
                )));
                (None, sr)
            }
        }
    }

    /// Queue mono `f32` samples for immediate TX playback.
    pub fn queue_tx(&self, samples: &[f32], sample_rate: u32) {
        let resampled = resample_linear(samples, sample_rate, self.tx_sample_rate);
        let mut guard = self.tx_buf.lock().unwrap();
        guard.clear();
        guard.extend(resampled);
        self.tx_active.store(true, Ordering::Relaxed);
    }

    /// Queue TX audio with an optional VOX lead-in and gain.
    ///
    /// See [`prep_vox_lead`] for the lead-in shape. `lead_ms == 0` adds no lead.
    pub fn queue_tx_with_lead(&self, samples: &[f32], sample_rate: u32, lead_ms: u16, gain: f32) {
        let prepared = prep_vox_lead(samples, sample_rate, lead_ms, gain);
        self.queue_tx(&prepared, sample_rate);
    }

    pub fn is_tx_playing(&self) -> bool {
        self.tx_active.load(Ordering::Relaxed)
    }

    pub fn abort_tx(&self) {
        self.tx_active.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.tx_buf.lock() {
            guard.clear();
        }
    }

    pub fn has_output(&self) -> bool {
        self._out_stream.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(filter: Option<&str>, devices: &[&'static str]) -> Option<&'static str> {
        select_device(
            filter,
            devices.iter().copied(),
            |d| Some(d.to_string()),
            || Some("default"),
        )
    }

    #[test]
    fn named_device_never_falls_back_to_default() {
        let devs = ["HDA Intel", "USB Audio CODEC"];
        assert_eq!(pick(Some("codec"), &devs), Some("USB Audio CODEC"));
        assert_eq!(pick(Some("SignaLink"), &devs), None);
        assert_eq!(pick(Some("codec"), &[]), None);
        assert_eq!(pick(None, &devs), Some("default"));
    }

    #[test]
    fn missing_named_devices_disable_both_directions_and_are_logged() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let audio = SoundcardAudio::open(
            Some("f8nt-no-such-input"),
            Some("f8nt-no-such-output"),
            tx,
        );
        assert!(!audio.has_output());
        assert!(audio._in_stream.is_none());
        let logs: Vec<String> = rx
            .try_iter()
            .filter_map(|e| match e {
                RadioEvent::Log(m) => Some(m),
                _ => None,
            })
            .collect();
        for want in ["'f8nt-no-such-input' not found", "'f8nt-no-such-output' not found"] {
            assert!(logs.iter().any(|m| m.contains(want)), "{want}: {logs:?}");
        }
    }

    #[test]
    fn zero_lead_is_unchanged_at_unity_gain() {
        let src = vec![0.1, -0.2, 0.3];
        assert_eq!(prep_vox_lead(&src, 12_000, 0, 1.0), src);
    }

    #[test]
    fn lead_prepends_expected_length_and_stays_in_range() {
        let src = vec![0.9f32; 1200];
        let out = prep_vox_lead(&src, 12_000, 100, 1.0);
        assert_eq!(out.len(), 1200 + 1200);
        assert!(out.iter().all(|s| (-1.0..=1.0).contains(s)));
        assert!(out[..1200].iter().any(|s| s.abs() > 0.1));
        assert_eq!(&out[1200..], &src[..]);
    }

    #[test]
    fn gain_scales_and_clamps() {
        let out = prep_vox_lead(&[0.5, -0.5], 12_000, 0, 0.5);
        assert_eq!(out, vec![0.25, -0.25]);
        let loud = prep_vox_lead(&[0.9, -0.9], 12_000, 20, 4.0);
        assert!(loud.iter().all(|s| (-1.0..=1.0).contains(s)));
        assert!(prep_vox_lead(&[0.5], 12_000, 10, 0.0).iter().all(|&s| s == 0.0));
    }
}
