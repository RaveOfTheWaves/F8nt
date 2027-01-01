//! Persistent user configuration (`~/.config/f8nt/config.json`) with CLI override merging.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{CliOverrides, Config, DigitalModeArg, RadioKind, Units};

pub const CONFIG_VERSION: u32 = 1;

fn default_vox_lead_ms() -> u16 {
    100
}

/// Saved user preferences written to `~/.config/f8nt/config.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UserSettings {
    pub version: u32,
    pub call: String,
    pub grid: String,
    pub radio: RadioKind,
    pub tci_url: String,
    pub tci_trx: u32,
    pub tci_sample_rate: u32,
    pub flex_host: String,
    pub flex_port: u16,
    pub flex_slice: u32,
    pub flex_dax_ch: u8,
    pub flex_client_id: Option<String>,
    #[serde(default)]
    pub flex_gui: bool,
    pub rigctld: String,
    pub audio_in: Option<String>,
    pub audio_out: Option<String>,
    #[serde(default)]
    pub vox: bool,
    #[serde(default = "default_vox_lead_ms")]
    pub vox_lead_ms: u16,
    pub mode: DigitalModeArg,
    pub band: Option<String>,
    pub tx_freq: f32,
    pub rx_freq: f32,
    pub tx_gain: f32,
    pub power: Option<u8>,
    pub depth: u8,
    pub state_file: PathBuf,
    pub adif: PathBuf,
    #[serde(default)]
    pub qrz_api_key: Option<String>,
    #[serde(default)]
    pub psk_reporter: bool,
    #[serde(default)]
    pub hide_logged: bool,
    #[serde(default)]
    pub lever_unqueued: bool,
    #[serde(default = "default_awards")]
    pub awards: String,
    #[serde(default)]
    pub event_upload: bool,
    #[serde(default)]
    pub cq_odd: bool,
    #[serde(default)]
    pub my_state: String,
    #[serde(default)]
    pub my_cnty: String,
    #[serde(default)]
    pub my_rig: String,
    #[serde(default)]
    pub my_antenna: String,
    #[serde(default)]
    pub home_grid: Option<String>,
    #[serde(default)]
    pub collapsed: String,
    #[serde(default = "default_run_timeout")]
    pub run_timeout: u64,
    #[serde(default = "default_cmd_history")]
    pub cmd_history: usize,
    #[serde(default = "default_cq_every_qsos")]
    pub cq_every_qsos: u32,
    #[serde(default = "default_cq_every_min")]
    pub cq_every_min: u64,
    #[serde(default = "default_am_max")]
    pub am_max: usize,
    #[serde(default = "default_am_order")]
    pub am_order: String,
    #[serde(default)]
    pub home_log: Option<PathBuf>,
    #[serde(default)]
    pub home_archive: Option<PathBuf>,
    #[serde(default = "default_run_directive")]
    pub run_directive: String,
    #[serde(default)]
    pub run_freq: Option<f32>,
    #[serde(default)]
    pub hide_helpers: bool,
    #[serde(default)]
    pub no_answering_machine: bool,
    #[serde(default)]
    pub single_band: bool,
    #[serde(default = "default_queue_sort")]
    pub queue_sort: String,
    #[serde(default)]
    pub units: Units,
    #[serde(default = "default_power_step")]
    pub power_step: u8,
    #[serde(default = "default_swr_step")]
    pub swr_step: f32,
    #[serde(default)]
    pub heard_me: bool,
    #[serde(default = "default_view")]
    pub view: String,
    #[serde(default = "default_queue_mode")]
    pub queue_mode: String,
    pub max_tx_watts: f32,
    pub max_swr: f32,
    #[serde(default)]
    pub max_pa_temp: f32,
    #[serde(default)]
    pub queue_max_calls: u32,
    #[serde(default)]
    pub queue_expire: u64,
    pub bands: Option<String>,
    pub modes: Option<String>,
    pub call_b4: bool,
    pub tx_turns: u32,
    pub silence_timeout: u64,
    pub cq_ttl: u64,
    pub arm: bool,
    #[serde(default)]
    pub invert_band_activity: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        let base_dir = default_config_dir();
        Self {
            version: CONFIG_VERSION,
            call: "N0CALL".to_string(),
            grid: "EM00".to_string(),
            radio: RadioKind::Tci,
            tci_url: "ws://127.0.0.1:50001".to_string(),
            tci_trx: 0,
            tci_sample_rate: 48_000,
            flex_host: "auto".to_string(),
            flex_port: 4992,
            flex_slice: 0,
            flex_dax_ch: 1,
            flex_client_id: None,
            flex_gui: false,
            rigctld: "127.0.0.1:4532".to_string(),
            audio_in: None,
            audio_out: None,
            vox: false,
            vox_lead_ms: 100,
            mode: DigitalModeArg::Ft8,
            band: Some("20M".to_string()),
            tx_freq: 1500.0,
            rx_freq: 1500.0,
            tx_gain: 0.5,
            power: Some(25),
            depth: 2,
            state_file: base_dir.join("f8nt-queue-state.json"),
            adif: base_dir.join("f8nt.adi"),
            qrz_api_key: None,
            psk_reporter: false,
            hide_logged: false,
            lever_unqueued: false,
            awards: default_awards(),
            event_upload: false,
            cq_odd: false,
            my_state: String::new(),
            my_cnty: String::new(),
            my_rig: String::new(),
            my_antenna: String::new(),
            home_grid: None,
            collapsed: String::new(),
            run_timeout: default_run_timeout(),
            cmd_history: default_cmd_history(),
            cq_every_qsos: default_cq_every_qsos(),
            cq_every_min: default_cq_every_min(),
            am_max: default_am_max(),
            am_order: default_am_order(),
            home_log: None,
            home_archive: None,
            run_directive: default_run_directive(),
            run_freq: None,
            hide_helpers: false,
            no_answering_machine: false,
            single_band: false,
            queue_sort: default_queue_sort(),
            units: Units::Metric,
            power_step: default_power_step(),
            swr_step: default_swr_step(),
            heard_me: false,
            view: default_view(),
            queue_mode: default_queue_mode(),
            max_tx_watts: 35.0,
            max_swr: 2.0,
            max_pa_temp: 0.0,
            queue_max_calls: 0,
            queue_expire: 0,
            bands: None,
            modes: None,
            call_b4: false,
            tx_turns: 3,
            silence_timeout: 90,
            cq_ttl: 600,
            arm: false,
            invert_band_activity: false,
        }
    }
}

/// Default config directory (`$XDG_CONFIG_HOME/f8nt` or `$HOME/.config/f8nt`).
pub fn default_config_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("f8nt");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join(".config").join("f8nt");
        }
    }
    PathBuf::from(".")
}

/// Resolve the active config file path (explicit `--config` or default XDG path).
pub fn resolve_config_path(override_path: Option<&Path>) -> PathBuf {
    match override_path {
        Some(p) => p.to_path_buf(),
        None => default_config_dir().join("config.json"),
    }
}

impl UserSettings {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        // The file can hold a QRZ API key: keep it private to the user.
        crate::fsutil::write_atomic(path, format!("{json}\n").as_bytes(), true)?;
        Ok(())
    }

    /// Snapshot current runtime `Config` into a persistable `UserSettings`.
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            version: CONFIG_VERSION,
            call: cfg.home_call(),
            grid: cfg.normalized_grid(),
            radio: cfg.radio,
            tci_url: cfg.tci_url.clone(),
            tci_trx: cfg.tci_trx,
            tci_sample_rate: cfg.tci_sample_rate,
            flex_host: cfg.flex_host.clone(),
            flex_port: cfg.flex_port,
            flex_slice: cfg.flex_slice,
            flex_dax_ch: cfg.flex_dax_ch,
            flex_client_id: cfg.flex_client_id.clone(),
            flex_gui: cfg.flex_gui,
            rigctld: cfg.rigctld.clone(),
            audio_in: cfg.audio_in.clone(),
            audio_out: cfg.audio_out.clone(),
            vox: cfg.vox,
            vox_lead_ms: cfg.vox_lead_ms,
            mode: cfg.mode,
            band: cfg.band.clone(),
            tx_freq: cfg.tx_freq,
            rx_freq: cfg.rx_freq,
            tx_gain: cfg.tx_gain,
            power: cfg.power,
            depth: cfg.depth,
            state_file: cfg.state_file.clone(),
            adif: cfg.adif.clone(),
            qrz_api_key: cfg.qrz_api_key.clone(),
            psk_reporter: cfg.psk_reporter,
            hide_logged: cfg.hide_logged,
            lever_unqueued: cfg.lever_unqueued,
            awards: cfg.awards.clone(),
            event_upload: cfg.event_upload,
            cq_odd: cfg.cq_odd,
            my_state: cfg.my_state.clone(),
            my_cnty: cfg.my_cnty.clone(),
            my_rig: cfg.my_rig.clone(),
            my_antenna: cfg.my_antenna.clone(),
            home_grid: cfg.home_grid.clone(),
            collapsed: cfg.collapsed.clone(),
            run_timeout: cfg.run_timeout,
            cmd_history: cfg.cmd_history,
            cq_every_qsos: cfg.cq_every_qsos,
            cq_every_min: cfg.cq_every_min,
            am_max: cfg.am_max,
            am_order: cfg.am_order.clone(),
            home_log: cfg.home_log.clone(),
            home_archive: cfg.home_archive.clone(),
            run_directive: cfg.run_directive.clone(),
            run_freq: cfg.run_freq,
            hide_helpers: cfg.hide_helpers,
            no_answering_machine: cfg.no_answering_machine,
            single_band: cfg.single_band,
            queue_sort: cfg.queue_sort.clone(),
            units: cfg.units,
            power_step: cfg.power_step,
            swr_step: cfg.swr_step,
            heard_me: cfg.heard_me,
            view: cfg.view.clone(),
            queue_mode: cfg.queue_mode.clone(),
            max_tx_watts: cfg.max_tx_watts,
            max_swr: cfg.max_swr,
            max_pa_temp: cfg.max_pa_temp,
            queue_max_calls: cfg.queue_max_calls,
            queue_expire: cfg.queue_expire,
            bands: cfg.bands.clone(),
            modes: cfg.modes.clone(),
            call_b4: cfg.call_b4,
            tx_turns: cfg.tx_turns,
            silence_timeout: cfg.silence_timeout,
            cq_ttl: cfg.cq_ttl,
            arm: cfg.arm,
            invert_band_activity: cfg.invert_band_activity,
        }
    }

    /// Merge saved settings into `cfg` for any field NOT explicitly overridden on the CLI.
    pub fn apply_to_config(&self, cfg: &mut Config, cli: &CliOverrides) {
        if !cli.has("call") {
            cfg.call = self.call.clone();
        }
        if !cli.has("grid") {
            cfg.grid = self.grid.clone();
        }
        if !cli.has("radio") {
            cfg.radio = self.radio;
        }
        if !cli.has("tci_url") {
            cfg.tci_url = self.tci_url.clone();
        }
        if !cli.has("tci_trx") {
            cfg.tci_trx = self.tci_trx;
        }
        if !cli.has("tci_sample_rate") {
            cfg.tci_sample_rate = self.tci_sample_rate;
        }
        if !cli.has("flex_host") {
            cfg.flex_host = self.flex_host.clone();
        }
        if !cli.has("flex_port") {
            cfg.flex_port = self.flex_port;
        }
        if !cli.has("flex_slice") {
            cfg.flex_slice = self.flex_slice;
        }
        if !cli.has("flex_dax_ch") {
            cfg.flex_dax_ch = self.flex_dax_ch;
        }
        if !cli.has("flex_client_id") {
            cfg.flex_client_id = self.flex_client_id.clone();
        }
        if !cli.has("flex_gui") {
            cfg.flex_gui = self.flex_gui;
        }
        if !cli.has("rigctld") {
            cfg.rigctld = self.rigctld.clone();
        }
        if !cli.has("audio_in") {
            cfg.audio_in = self.audio_in.clone();
        }
        if !cli.has("audio_out") {
            cfg.audio_out = self.audio_out.clone();
        }
        if !cli.has("vox") {
            cfg.vox = self.vox;
        }
        if !cli.has("vox_lead_ms") {
            cfg.vox_lead_ms = self.vox_lead_ms;
        }
        if !cli.has("mode") {
            cfg.mode = self.mode;
        }
        if !cli.has("band") && !cli.has("freq") {
            cfg.band = self.band.clone();
        }
        if !cli.has("tx_freq") {
            cfg.tx_freq = self.tx_freq;
        }
        if !cli.has("rx_freq") {
            cfg.rx_freq = self.rx_freq;
        }
        if !cli.has("tx_gain") {
            cfg.tx_gain = self.tx_gain;
        }
        if !cli.has("power") {
            cfg.power = self.power;
        }
        if !cli.has("depth") {
            cfg.depth = self.depth;
        }
        if !cli.has("state_file") {
            cfg.state_file = self.state_file.clone();
        }
        if !cli.has("adif") {
            cfg.adif = self.adif.clone();
        }
        if !cli.has("qrz_api_key") {
            cfg.qrz_api_key = self.qrz_api_key.clone();
        }
        if !cli.has("queue_max_calls") {
            cfg.queue_max_calls = self.queue_max_calls;
        }
        if !cli.has("queue_expire") {
            cfg.queue_expire = self.queue_expire;
        }
        if !cli.has("max_tx_watts") {
            cfg.max_tx_watts = self.max_tx_watts;
        }
        if !cli.has("max_swr") {
            cfg.max_swr = self.max_swr;
        }
        if !cli.has("max_pa_temp") {
            cfg.max_pa_temp = self.max_pa_temp;
        }
        if !cli.has("queue_mode") {
            cfg.queue_mode = self.queue_mode.clone();
        }
        if !cli.has("view") {
            cfg.view = self.view.clone();
        }
        if !cli.has("heard_me") {
            cfg.heard_me = self.heard_me;
        }
        if !cli.has("queue_sort") {
            cfg.queue_sort = self.queue_sort.clone();
        }
        if !cli.has("swr_step") {
            cfg.swr_step = if (0.01..1.0).contains(&self.swr_step) {
                self.swr_step
            } else {
                default_swr_step()
            };
        }
        if !cli.has("power_step") {
            // A hand-edited file can hold anything.
            cfg.power_step = self.power_step.clamp(1, 50);
        }
        if !cli.has("units") {
            cfg.units = self.units;
        }
        if !cli.has("single_band") {
            cfg.single_band = self.single_band;
        }
        if !cli.has("no_answering_machine") {
            cfg.no_answering_machine = self.no_answering_machine;
        }
        if !cli.has("hide_helpers") {
            cfg.hide_helpers = self.hide_helpers;
        }
        if !cli.has("run_directive") {
            cfg.run_directive = self.run_directive.clone();
        }
        if !cli.has("run_freq") {
            cfg.run_freq = self.run_freq;
        }
        if !cli.has("run_timeout") {
            cfg.run_timeout = self.run_timeout;
        }
        if !cli.has("cmd_history") {
            cfg.cmd_history = self.cmd_history;
        }
        if !cli.has("cq_every_qsos") {
            cfg.cq_every_qsos = self.cq_every_qsos;
        }
        if !cli.has("cq_every_min") {
            cfg.cq_every_min = self.cq_every_min;
        }
        if !cli.has("am_max") {
            cfg.am_max = self.am_max;
        }
        if !cli.has("am_order") {
            cfg.am_order = self.am_order.clone();
        }
        cfg.home_log = self.home_log.clone();
        cfg.home_archive = self.home_archive.clone();
        if !cli.has("collapsed") {
            cfg.collapsed = self.collapsed.clone();
        }
        if !cli.has("my_state") {
            cfg.my_state = self.my_state.clone();
        }
        if !cli.has("my_cnty") {
            cfg.my_cnty = self.my_cnty.clone();
        }
        if !cli.has("my_rig") {
            cfg.my_rig = self.my_rig.clone();
        }
        if !cli.has("my_antenna") {
            cfg.my_antenna = self.my_antenna.clone();
        }
        cfg.home_grid = self.home_grid.clone();
        if !cli.has("cq_odd") {
            cfg.cq_odd = self.cq_odd;
        }
        if !cli.has("event_upload") {
            cfg.event_upload = self.event_upload;
        }
        if !cli.has("awards") {
            cfg.awards = self.awards.clone();
        }
        if !cli.has("lever_unqueued") {
            cfg.lever_unqueued = self.lever_unqueued;
        }
        if !cli.has("hide_logged") {
            cfg.hide_logged = self.hide_logged;
        }
        if !cli.has("psk_reporter") {
            cfg.psk_reporter = self.psk_reporter;
        }
        if !cli.has("bands") {
            cfg.bands = self.bands.clone();
        }
        if !cli.has("modes") {
            cfg.modes = self.modes.clone();
        }
        if !cli.has("call_b4") {
            cfg.call_b4 = self.call_b4;
        }
        if !cli.has("tx_turns") {
            cfg.tx_turns = self.tx_turns;
        }
        if !cli.has("silence_timeout") {
            cfg.silence_timeout = self.silence_timeout;
        }
        if !cli.has("cq_ttl") {
            cfg.cq_ttl = self.cq_ttl;
        }
        if !cli.has("arm") {
            cfg.arm = self.arm;
        }
        if !cli.has("invert_band_activity") {
            cfg.invert_band_activity = self.invert_band_activity;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn save_load_and_cli_override_precedence() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("config.json");

        let mut saved = UserSettings::default();
        saved.call = "K1ABC".into();
        saved.grid = "FN42".into();
        saved.radio = RadioKind::Tci;
        saved.tci_url = "ws://192.168.1.50:50001".into();
        saved.power = Some(35);
        saved.band = Some("40M".into());
        saved.arm = true;
        saved.no_answering_machine = true;
        saved.lever_unqueued = true;
        saved.save(&path).unwrap();

        let loaded = UserSettings::load(&path).unwrap();
        assert_eq!(loaded.call, "K1ABC");
        assert_eq!(loaded.power, Some(35));
        assert_eq!(loaded.tci_url, "ws://192.168.1.50:50001");

        // No CLI flags -> config file wins completely
        let (mut cfg1, ov1) = Config::parse_from_with_overrides(["f8nt"]);
        loaded.apply_to_config(&mut cfg1, &ov1);
        assert_eq!(cfg1.call, "K1ABC");
        assert_eq!(cfg1.grid, "FN42");
        assert_eq!(cfg1.power, Some(35));
        assert_eq!(cfg1.band.as_deref(), Some("40M"));
        assert!(cfg1.arm);
        assert!(cfg1.no_answering_machine);
        assert!(cfg1.lever_unqueued);

        // Explicit CLI --power 60 and --call W1AW override saved values, others preserved
        let (mut cfg2, ov2) =
            Config::parse_from_with_overrides(["f8nt", "--call", "W1AW", "--power", "60"]);
        loaded.apply_to_config(&mut cfg2, &ov2);
        assert_eq!(cfg2.call, "W1AW");
        assert_eq!(cfg2.power, Some(60));
        assert_eq!(cfg2.grid, "FN42");
        assert_eq!(cfg2.tci_url, "ws://192.168.1.50:50001");
    }
}

fn default_power_step() -> u8 {
    crate::config::DEFAULT_POWER_STEP
}

fn default_swr_step() -> f32 {
    crate::config::DEFAULT_SWR_STEP
}

fn default_cmd_history() -> usize {
    10
}

fn default_cq_every_qsos() -> u32 {
    5
}

fn default_cq_every_min() -> u64 {
    10
}

fn default_run_directive() -> String {
    "POTA".into()
}

fn default_run_timeout() -> u64 {
    10
}

fn default_am_max() -> usize {
    12
}

fn default_am_order() -> String {
    "recent".into()
}

fn default_awards() -> String {
    crate::awards::DEFAULT_AWARDS.into()
}

fn default_queue_sort() -> String {
    "manual".into()
}

fn default_queue_mode() -> String {
    "pounce".into()
}

fn default_view() -> String {
    "auto".into()
}
