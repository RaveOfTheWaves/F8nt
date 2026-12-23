//! Radio facade: re-exports the protocol-independent contract from
//! [`f8nt_radio`] and maps the CLI/persisted [`Config`] onto concrete
//! protocol drivers (TCI, Hamlib, direct soundcard/VOX, simulator).
//!
//! Adding a protocol means adding a crate that implements
//! [`RadioDriver`], a [`RadioKind`] variant, and one arm in [`driver_for`].

pub use f8nt_radio::*;

pub use f8nt_audio::list_audio_devices;

/// Protocol driver crates, re-exported for callers that want them directly.
pub use f8nt_radio_audio as audio;
pub use f8nt_radio_flex as flex;
pub use f8nt_radio_hamlib as hamlib;
pub use f8nt_radio_sim as sim;
pub use f8nt_radio_tci as tci;

use crate::config::{Config, RadioKind};

/// Build the [`RadioDriver`] for the backend selected in `cfg`.
pub fn driver_for(cfg: &Config) -> Box<dyn RadioDriver> {
    let initial_freq_hz = cfg.initial_freq_hz();
    match cfg.radio {
        RadioKind::Tci => Box::new(tci::TciDriver::new(tci::TciConfig {
            url: cfg.tci_url.clone(),
            trx: cfg.tci_trx,
            sample_rate: cfg.tci_sample_rate,
            initial_freq_hz,
        })),
        RadioKind::Flex => Box::new(flex::FlexDriver::new(flex::FlexConfig {
            host: cfg.flex_host.clone(),
            port: cfg.flex_port,
            udp_tx_port: flex::DEFAULT_FLEX_UDP_TX_PORT,
            slice: cfg.flex_slice,
            dax_channel: cfg.flex_dax_ch.clamp(1, 8),
            client_id: cfg.flex_client_id.clone(),
            headless_gui: cfg.flex_gui,
            initial_freq_hz,
        })),
        RadioKind::Hamlib => Box::new(hamlib::HamlibDriver::new(hamlib::HamlibConfig {
            rigctld_addr: cfg.rigctld.clone(),
            audio_in: cfg.audio_in.clone(),
            audio_out: cfg.audio_out.clone(),
            initial_freq_hz,
            vox_ptt: cfg.vox,
            vox_lead_ms: cfg.vox_lead_ms,
        })),
        RadioKind::Audio => Box::new(audio::AudioDriver::new(audio::AudioConfig {
            audio_in: cfg.audio_in.clone(),
            audio_out: cfg.audio_out.clone(),
            vox_lead_ms: cfg.vox_lead_ms,
            initial_freq_hz,
        })),
        RadioKind::Sim => Box::new(sim::SimDriver::new(sim::SimConfig {
            my_call: cfg.normalized_call(),
            mode: cfg.mode.into(),
            initial_freq_hz,
        })),
    }
}

/// Registry of every built-in driver, configured from `cfg`, keyed by protocol id.
pub fn registry(cfg: &Config) -> RadioRegistry {
    let mut reg = RadioRegistry::new();
    for kind in [RadioKind::Tci, RadioKind::Flex, RadioKind::Hamlib, RadioKind::Audio, RadioKind::Sim] {
        let mut c = cfg.clone();
        c.radio = kind;
        reg.register(driver_for(&c));
    }
    reg
}

/// Spawn the configured radio backend.
pub fn spawn_radio(cfg: &Config) -> RadioHandle {
    driver_for(cfg).spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn driver_ids_match_radio_kind() {
        for (kind, id) in [
            (RadioKind::Tci, "tci"),
            (RadioKind::Flex, "flex"),
            (RadioKind::Hamlib, "hamlib"),
            (RadioKind::Audio, "audio"),
            (RadioKind::Sim, "sim"),
        ] {
            let mut cfg = Config::parse_from(["f8nt"]);
            cfg.radio = kind;
            assert_eq!(driver_for(&cfg).id(), id);
        }
        let reg = registry(&Config::parse_from(["f8nt"]));
        assert_eq!(reg.ids(), vec!["tci", "flex", "hamlib", "audio", "sim"]);
    }
}
