//! CLI configuration for F8nt.

use std::collections::HashSet;
use std::path::PathBuf;

use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser, ValueEnum};
use ft8_queue_engine::Mode;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RadioKind {
    /// Expert Electronics TCI (WebSocket CAT + RX/TX audio stream) — default / primary
    Tci,
    /// FlexRadio SmartSDR (TCP/IP control + VITA-49 DAX RX/TX audio & meters)
    Flex,
    /// Hamlib rigctld (TCP CAT/PTT) + local soundcard (cpal)
    Hamlib,
    /// Direct soundcard in/out with radio-side VOX keying (no CAT)
    #[value(alias = "vox")]
    Audio,
    /// Built-in FT8/FT4 RF simulator (synthesizes live CQs & answers your calls)
    Sim,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DigitalModeArg {
    Ft8,
    Ft4,
}

impl From<DigitalModeArg> for Mode {
    fn from(m: DigitalModeArg) -> Self {
        match m {
            DigitalModeArg::Ft8 => Mode::Ft8,
            DigitalModeArg::Ft4 => Mode::Ft4,
        }
    }
}

pub const DEFAULT_POWER_STEP: u8 = 5;

pub const DEFAULT_SWR_STEP: f32 = 0.1;

/// An SWR increment, which is always a fraction: bare digits are the decimals
/// (`2` = 0.2, `02` = 0.02); `.2`, `0.2` and `.02` mean what they say.
pub fn parse_swr_step(text: &str) -> Result<f32, String> {
    let t = text.trim();
    let decimals = t.strip_prefix("0.").or_else(|| t.strip_prefix('.')).unwrap_or(t);
    let digits = (1..=2).contains(&decimals.len()) && decimals.bytes().all(|b| b.is_ascii_digit());
    match digits.then(|| format!("0.{decimals}").parse::<f32>().ok()).flatten() {
        Some(v) if v > 0.0 => Ok(v),
        _ => Err(format!("'{t}' is not an SWR step: use 2 or .2 for 0.2, 02 or .02 for 0.02")),
    }
}

/// Units for distances on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Units {
    /// Kilometres
    #[default]
    Metric,
    /// Miles
    Imperial,
}

impl Units {
    /// A distance held in km, as text in these units (`1234km`, `767mi`).
    pub fn distance(self, km: f64) -> String {
        match self {
            Units::Metric => format!("{km:.0}km"),
            Units::Imperial => format!("{:.0}mi", km / 1.609_344),
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Units::Metric => "km",
            Units::Imperial => "mi",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Units::Metric => "metric",
            Units::Imperial => "imperial",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Units::Metric => Units::Imperial,
            Units::Imperial => Units::Metric,
        }
    }
}

#[derive(Debug, Clone, Parser)]
#[command(
    name = "f8nt",
    version,
    about = "F8nt — Standalone TUI FT8/FT4 transceiver for faint signals, with call queue, TCI-first radio control, and Hamlib support"
)]
pub struct Config {
    /// Your station callsign (e.g. W1AW)
    #[arg(long, default_value = "N0CALL")]
    pub call: String,

    /// Your 4-character Maidenhead grid square (e.g. FN31)
    #[arg(long, default_value = "EM00")]
    pub grid: String,

    /// Radio connection backend (tci first, hamlib rigctld, audio/vox direct soundcard, or sim)
    #[arg(long, value_enum, default_value_t = RadioKind::Tci)]
    pub radio: RadioKind,

    /// TCI WebSocket URL (used when --radio tci)
    #[arg(long, default_value = "ws://127.0.0.1:50001")]
    pub tci_url: String,

    /// TCI transceiver index (0 = RX1/TX1, 1 = RX2)
    #[arg(long, default_value_t = 0)]
    pub tci_trx: u32,

    /// TCI audio sample rate to negotiate (12000, 24000, or 48000)
    #[arg(long, default_value_t = 48_000)]
    pub tci_sample_rate: u32,

    /// FlexRadio IP/hostname, or "auto" for UDP 4992 discovery (used when --radio flex)
    #[arg(long, default_value = "auto")]
    pub flex_host: String,

    /// FlexRadio SmartSDR TCP port (used when --radio flex)
    #[arg(long, default_value_t = 4992)]
    pub flex_port: u16,

    /// FlexRadio target slice index (0 = Slice A; used when --radio flex)
    #[arg(long, default_value_t = 0)]
    pub flex_slice: u32,

    /// FlexRadio DAX audio channel (1..=8; used when --radio flex)
    #[arg(long, default_value_t = 1)]
    pub flex_dax_ch: u8,

    /// Optional FlexRadio MultiFLEX GUI client UUID for `client bind`
    #[arg(long)]
    pub flex_client_id: Option<String>,

    /// Always register as a headless FlexRadio GUI client (`client gui`; auto-enabled when no slices exist)
    #[arg(long)]
    pub flex_gui: bool,

    /// Hamlib rigctld host:port (used when --radio hamlib)
    #[arg(long, default_value = "127.0.0.1:4532")]
    pub rigctld: String,

    /// Audio input device name substring (used with --radio hamlib/audio; empty = system default)
    #[arg(long)]
    pub audio_in: Option<String>,

    /// Audio output device name substring (used with --radio hamlib/audio; empty = system default)
    #[arg(long)]
    pub audio_out: Option<String>,

    /// Key TX via radio VOX (soundcard audio) instead of CAT PTT (used with --radio hamlib)
    #[arg(long)]
    pub vox: bool,

    /// VOX trigger lead-in before each transmission in ms (0 = none; hamlib --vox / audio)
    #[arg(long, default_value_t = 100)]
    pub vox_lead_ms: u16,

    /// List available local soundcard input/output devices and exit
    #[arg(long)]
    pub list_audio: bool,

    /// Initial digital mode (ft8 or ft4)
    #[arg(long, value_enum, default_value_t = DigitalModeArg::Ft8)]
    pub mode: DigitalModeArg,

    /// Initial dial frequency in Hz (optional; e.g. 14074000)
    #[arg(long)]
    pub freq: Option<u64>,

    /// Initial band preset (e.g. 20m, 40m; overridden by --freq)
    #[arg(long)]
    pub band: Option<String>,

    /// Initial TX audio offset in Hz (200..2800)
    #[arg(long, default_value_t = 1500.0)]
    pub tx_freq: f32,

    /// Initial RX audio offset in Hz (200..2800)
    #[arg(long, default_value_t = 1500.0)]
    pub rx_freq: f32,

    /// TX audio output gain (0.05..1.0)
    #[arg(long, default_value_t = 0.5)]
    pub tx_gain: f32,

    /// Initial radio RF power / drive level in percent (0..=100; optional)
    #[arg(long, alias = "drive")]
    pub power: Option<u8>,

    /// Decoder depth (1 = fast, 2 = normal, 3 = deep)
    #[arg(long, default_value_t = 2)]
    pub depth: u8,

    /// Queue state JSON persistence path
    #[arg(long, default_value = "f8nt-queue-state.json")]
    pub state_file: PathBuf,

    /// ADIF log file path (loaded for worked-before + appended on logged QSO)
    #[arg(long, default_value = "f8nt.adi")]
    pub adif: PathBuf,

    /// Do not write the persistent event log (`f8nt-events.log`, next to the ADIF file)
    #[arg(long)]
    pub no_event_log: bool,

    /// QRZ.com Logbook API key for automatic QSO upload on completion
    #[arg(long, alias = "qrz-key")]
    pub qrz_api_key: Option<String>,

    /// Report heard stations to PSK Reporter (needs your callsign + grid)
    #[arg(long)]
    pub psk_reporter: bool,

    /// Remove a queued call after this many calls without a QSO (0 = never)
    #[arg(long, default_value_t = 0)]
    pub queue_max_calls: u32,

    /// Remove a queued call not heard for this many seconds (0 = never)
    #[arg(long, default_value_t = 0)]
    pub queue_expire: u64,

    /// Safety: stop transmitting if measured output exceeds this many watts (0 = off)
    #[arg(long, default_value_t = 35.0)]
    pub max_tx_watts: f32,

    /// Safety: stop transmitting if SWR exceeds this value (0 = off)
    #[arg(long, default_value_t = 2.0)]
    pub max_swr: f32,

    /// Safety: stop transmitting if the PA is hotter than this many °C (0 = off)
    #[arg(long, default_value_t = 0.0)]
    pub max_pa_temp: f32,

    /// Hide stations already logged today (UTC) from the Recent CQs pane
    #[arg(long)]
    pub hide_logged: bool,

    /// With the Lever sort, also call CQs that match a lever even when they are not queued
    #[arg(long)]
    pub lever_unqueued: bool,

    /// CQ directive sent in Run mode (`none` for a plain CQ)
    #[arg(long, default_value = "POTA")]
    pub run_directive: String,

    /// TX audio offset held in Run mode, in Hz (default: the current offset)
    #[arg(long)]
    pub run_freq: Option<f32>,

    /// Commands kept for recall with Up in the command bar (0 = off)
    #[arg(long, default_value_t = 10)]
    pub cmd_history: usize,

    /// Run mode calls CQ again after this many QSOs without one (0 = off)
    #[arg(long, default_value_t = 5)]
    pub cq_every_qsos: u32,

    /// Run mode calls CQ again after this many minutes without one (0 = off)
    #[arg(long, default_value_t = 10)]
    pub cq_every_min: u64,

    /// Run mode stops transmitting after this many minutes without a key press (0 = never)
    #[arg(long, default_value_t = 10)]
    pub run_timeout: u64,

    /// Most callers the answering machine keeps (0 = unlimited)
    #[arg(long, default_value_t = 12)]
    pub am_max: usize,

    /// Who the answering machine answers first: recent, first, loud, weak or far
    #[arg(long, default_value = "recent")]
    pub am_order: String,

    /// The log to return to when an activation ends (set by `:activate`).
    #[arg(skip)]
    pub home_log: Option<PathBuf>,

    /// Where that log is while the activation runs.
    #[arg(skip)]
    pub home_archive: Option<PathBuf>,

    /// Panes collapsed to one line: activity, queue, answering, cqs, tx, waterfall, log
    #[arg(long, default_value = "")]
    pub collapsed: String,

    /// State, county (`ST,Name`), rig and antenna written to activation logs.
    #[arg(long, default_value = "")]
    pub my_state: String,
    #[arg(long, default_value = "")]
    pub my_cnty: String,
    #[arg(long, default_value = "")]
    pub my_rig: String,
    #[arg(long, default_value = "")]
    pub my_antenna: String,

    /// The grid to go back to when an activation ends.
    #[arg(skip)]
    pub home_grid: Option<String>,

    /// Upload special event contacts to QRZ as they are logged (off by default)
    #[arg(long)]
    pub event_upload: bool,

    /// Start a CQ or a Run on the odd slot (even by default)
    #[arg(long)]
    pub cq_odd: bool,

    /// Awards the Wanted sort chases, highest priority first: a250, was, dxcc, grid, wpx
    #[arg(long, default_value = crate::awards::DEFAULT_AWARDS)]
    pub awards: String,

    /// Start with the per-pane helper footers hidden (toggle in the TUI with `F`)
    #[arg(long)]
    pub hide_helpers: bool,

    /// Queue calling mode: pounce (reply when a queued station's CQ is heard) or hunt
    /// (keep calling queued stations heard recently, without waiting for a new CQ)
    #[arg(long, default_value = "pounce")]
    pub queue_mode: String,

    /// Start with the answering machine switched off (toggle in the TUI with `W`)
    #[arg(long)]
    pub no_answering_machine: bool,

    /// Queue sort, which is also the calling order: manual, called-low, called-high, loud, soft,
    /// near, far, lever, recent, oldest, final or random (key `s` in the TUI)
    #[arg(long, default_value = "manual")]
    pub queue_sort: String,

    /// Distance units: metric (km) or imperial (miles); toggle with `U` in the TUI
    #[arg(long, value_enum, default_value_t = Units::Metric)]
    pub units: Units,

    /// Percent of RF power added or removed by `-`/`+` and `:power +`/`-` (1..=50)
    #[arg(long, default_value_t = DEFAULT_POWER_STEP, value_parser = clap::value_parser!(u8).range(1..=50))]
    pub power_step: u8,

    /// SWR limit change for `:swr +`/`-`, as decimals: `2` or `.2` is 0.2, `02` or `.02` is 0.02
    #[arg(long, default_value = "0.1", value_parser = parse_swr_step)]
    pub swr_step: f32,

    /// Show only the current band/mode in the queue pane, without the [band/mode] tags (toggle with `b`)
    #[arg(long)]
    pub single_band: bool,

    /// Show who is hearing me from the PSK Reporter MQTT feed (sends your callsign to
    /// mqtt.pskreporter.info; off by default)
    #[arg(long)]
    pub heard_me: bool,


    /// Layout: auto (slim below 80 columns), slim (force phone layout) or full
    #[arg(long, default_value = "auto")]
    pub view: String,

    /// Optional comma-separated bands to watch for auto-reply (e.g. 20m,40m)
    #[arg(long)]
    pub bands: Option<String>,

    /// Optional comma-separated modes to watch for auto-reply (e.g. FT8,FT4)
    #[arg(long)]
    pub modes: Option<String>,

    /// Allow calling stations already worked today on the same band
    #[arg(long)]
    pub call_b4: bool,

    /// Max TX attempts per QSO step before halting and moving on (0 = unlimited)
    #[arg(long, alias = "max-attempts", default_value_t = 3)]
    pub tx_turns: u32,

    /// Silence watchdog seconds before rotating active queued station (0 = off)
    #[arg(long, default_value_t = 90)]
    pub silence_timeout: u64,

    /// Recent CQ TTL in seconds (0 = never expire)
    #[arg(long, default_value_t = 600)]
    pub cq_ttl: u64,

    /// Start with the FT8 call queue armed
    #[arg(long)]
    pub arm: bool,

    /// Invert Band Activity order (oldest decodes on top, newest at bottom; default is newest on top)
    #[arg(long)]
    pub invert_band_activity: bool,

    /// Path to persistent JSON config file (default: ~/.config/f8nt/config.json)
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Run the interactive Quick Start setup wizard and save preferences
    #[arg(long)]
    pub setup: bool,

    /// Skip the automatic first-run Quick Start wizard even if no config file exists
    #[arg(long)]
    pub no_setup: bool,
}

/// Tracks which CLI arguments were explicitly supplied on the command line so
/// explicit CLI flags always override saved config-file preferences.
#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub explicit: HashSet<String>,
}

impl CliOverrides {
    pub fn has(&self, id: &str) -> bool {
        self.explicit.contains(id)
    }
}

impl Config {
    /// Parse CLI arguments from `std::env::args_os()` while recording which flags
    /// were explicitly passed by the user.
    pub fn parse_with_overrides() -> (Self, CliOverrides) {
        let matches = Self::command().get_matches();
        Self::from_matches_with_overrides(matches)
    }

    /// Parse CLI arguments from an iterator (used in tests) while recording overrides.
    pub fn parse_from_with_overrides<I, T>(itr: I) -> (Self, CliOverrides)
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let matches = Self::command().get_matches_from(itr);
        Self::from_matches_with_overrides(matches)
    }

    fn from_matches_with_overrides(matches: clap::ArgMatches) -> (Self, CliOverrides) {
        let mut explicit = HashSet::new();
        for id in matches.ids() {
            let name = id.as_str();
            if matches.value_source(name) == Some(ValueSource::CommandLine) {
                explicit.insert(name.to_string());
            }
        }
        let cfg = Self::from_arg_matches(&matches).expect("clap arg matches valid");
        (cfg, CliOverrides { explicit })
    }
    /// The callsign on the air: the event's, while logging to an event that has one.
    pub fn normalized_call(&self) -> String {
        crate::logbook::activation_event(&self.adif)
            .and_then(|e| e.call)
            .unwrap_or_else(|| self.home_call())
    }

    /// The operator's own callsign.
    pub fn home_call(&self) -> String {
        self.call.trim().to_ascii_uppercase()
    }

    pub fn normalized_grid(&self) -> String {
        let g = self.grid.trim().to_ascii_uppercase();
        g.chars().take(4).collect()
    }

    pub fn initial_freq_hz(&self) -> u64 {
        if let Some(f) = self.freq {
            return f;
        }
        let mode: Mode = self.mode.into();
        if let Some(ref b) = self.band {
            if let Some(f) = crate::band::band_dial_freq(b, mode) {
                return f;
            }
        }
        match mode {
            Mode::Ft8 => 14_074_000,
            Mode::Ft4 => 14_080_000,
        }
    }
}
