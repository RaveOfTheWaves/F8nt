//! Shared UI view-model types decoupling `app.rs` (state/controller) from `ui.rs` (ratatui renderer).

use ft8_queue_engine::Mode;

use crate::dsp::SlotClock;
use crate::qso::{QsoStage, TxSlot};
use crate::queue::{QueueEntry, QueueKey, QueueSort, RecentCq};
use crate::radio::RadioState;

/// QRZ Logbook upload state for the "QSO logged" banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrzStatus {
    /// No QRZ key configured.
    Off,
    Pending,
    Ok,
    Failed,
}

/// How long the "QSO logged" banner stays up.
pub const LOGGED_BANNER_MS: u64 = 10_000;
/// How long the whole-screen flash lasts after a QSO is logged.
pub const LOGGED_FLASH_MS: u64 = 1_200;

/// Most recent logged QSO, shown as a banner (and a brief screen flash).
#[derive(Debug, Clone)]
pub struct LoggedBanner {
    pub call: String,
    pub grid: String,
    pub band: String,
    pub mode: String,
    pub rst_sent: String,
    pub rst_rcvd: String,
    pub age_ms: u64,
    pub qrz: QrzStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    BandActivity,
    Queue,
    /// Answering machine: stations that called us while we were busy.
    Answering,
    RecentCqs,
    TxMessages,
}

/// Names of everything that can be collapsed to a one-line bar. The first five
/// are the focusable panes, in [`Pane`] order.
pub const SECTIONS: [&str; 7] = ["activity", "queue", "answering", "cqs", "tx", "waterfall", "log"];

/// Which sections are collapsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Collapsed(u8);

impl Collapsed {
    fn bit(name: &str) -> Option<u8> {
        SECTIONS.iter().position(|s| name.eq_ignore_ascii_case(s)).map(|i| 1 << i)
    }

    /// Names separated by commas or spaces; unknown ones are ignored.
    pub fn parse(list: &str) -> Self {
        Self(list.split([',', ' ']).filter_map(Self::bit).fold(0, |a, b| a | b))
    }

    pub fn has(self, name: &str) -> bool {
        Self::bit(name).is_some_and(|b| self.0 & b != 0)
    }

    /// Collapse or open `name`. Returns false for an unknown name.
    pub fn toggle(&mut self, name: &str) -> bool {
        Self::bit(name).map(|b| self.0 ^= b).is_some()
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn list(self) -> String {
        SECTIONS.iter().filter(|s| self.has(s)).copied().collect::<Vec<_>>().join(",")
    }
}

impl Pane {
    pub fn section(self) -> &'static str {
        SECTIONS[match self {
            Pane::BandActivity => 0,
            Pane::Queue => 1,
            Pane::Answering => 2,
            Pane::RecentCqs => 3,
            Pane::TxMessages => 4,
        }]
    }

    pub fn next(self) -> Self {
        match self {
            Pane::BandActivity => Pane::Queue,
            Pane::Queue => Pane::Answering,
            Pane::Answering => Pane::RecentCqs,
            Pane::RecentCqs => Pane::TxMessages,
            Pane::TxMessages => Pane::BandActivity,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Pane::BandActivity => Pane::TxMessages,
            Pane::Queue => Pane::BandActivity,
            Pane::Answering => Pane::Queue,
            Pane::RecentCqs => Pane::Answering,
            Pane::TxMessages => Pane::RecentCqs,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeKind {
    Normal,
    Cq,
    QueuedMatch,
    DirectedToMe,
    MyTx,
    WorkedBefore,
}

#[derive(Debug, Clone)]
pub struct DecodeRow {
    pub utc_hhmmss: String,
    pub snr_db: i32,
    pub dt_s: f32,
    pub freq_hz: f32,
    pub message: String,
    pub kind: DecodeKind,
    pub is_even: bool,
    pub call: Option<String>,
    pub grid: Option<String>,
}

/// One caller waiting on the answering machine.
#[derive(Debug, Clone)]
pub struct AmRow {
    pub call: String,
    pub grid: String,
    pub snr: i32,
    pub count: u32,
    pub age_s: u64,
    /// Already answered without success; waiting for another call.
    pub tried: bool,
    /// Already worked today (UTC) on this band.
    pub worked: bool,
    pub kind: &'static str,
}

/// Layout choice: automatic by terminal width, or forced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewMode {
    #[default]
    Auto,
    Slim,
    Full,
}

impl ViewMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "slim" | "phone" | "mobile" => Some(Self::Slim),
            "full" | "wide" => Some(Self::Full),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Slim => "slim",
            Self::Full => "full",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Slim,
            Self::Slim => Self::Full,
            Self::Full => Self::Auto,
        }
    }
}

/// Details for the safety-trip pop-up.
#[derive(Debug, Clone)]
pub struct SafetyAlert {
    pub reason: String,
    pub age_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    None,
    /// `:` command bar at bottom.
    Command { input: String },
    /// Quick modal to add a callsign + optional note to the FT8 queue.
    AddCall {
        call: String,
        note: String,
        band: String,
        mode: String,
        field_idx: usize, // 0=call, 1=note, 2=band, 3=mode
    },
    /// The `:act` form for starting or updating an activation.
    Activate(ActivateForm),
    /// Full keybinding & command help overlay.
    Help,
    /// Full-screen "who is hearing me" list + world map (selected row index).
    HeardMe { sel: usize },
    /// Queue sort picker pop-up (selected row index into `QueueSort::ALL`).
    Sort { sel: usize, then_col: bool },
    /// Answering machine order pop-up (selected row index into `AmOrder::ALL`).
    AmOrder { sel: usize },
    /// The full-screen manual.
    Manual(crate::manual::ManualView),
    /// Full-screen logbook: log files on top, the selected log's QSOs below.
    Logbook { log_sel: usize, qso_sel: usize, on_logs: bool, prompt: Option<LogPrompt> },
}

/// An earlier activation, with the details its last contact recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PastActivation {
    pub path: std::path::PathBuf,
    pub label: String,
    pub event: bool,
    pub name: String,
    pub call: String,
    pub grid: String,
    pub state: String,
    pub county: String,
    pub rig: String,
    pub antenna: String,
}

/// What the `:act` form collects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivateForm {
    /// A special event rather than a POTA park.
    pub event: bool,
    /// Park reference, or the event's name.
    pub name: String,
    pub call: String,
    pub grid: String,
    pub state: String,
    pub county: String,
    pub rig: String,
    pub antenna: String,
    /// Selected row, an index into [`ActivateForm::rows`].
    pub field: usize,
    /// An activation is running: only the details can change.
    pub running: bool,
    /// Earlier activations that can be continued.
    pub past: Vec<PastActivation>,
    /// Choosing between a new activation and an earlier one.
    pub picking: bool,
    /// Highlighted row of that list: 0 is a new activation.
    pub pick: usize,
    /// The earlier log being continued.
    pub resume: Option<std::path::PathBuf>,
    pub error: String,
}

impl ActivateForm {
    /// Labels and values of the rows shown, `Type` first.
    pub fn rows(&self) -> Vec<(&'static str, &str)> {
        let kind = if self.event { "Special event" } else { "POTA park" };
        let mut rows = vec![("Type", kind), (if self.event { "Event name" } else { "Park" }, self.name.as_str())];
        if self.event {
            rows.push(("Event call", self.call.as_str()));
        }
        rows.extend([
            ("Grid", self.grid.as_str()),
            ("State", self.state.as_str()),
            ("County", self.county.as_str()),
            ("Rig", self.rig.as_str()),
            ("Antenna", self.antenna.as_str()),
        ]);
        rows
    }

    /// The text behind the selected row; `None` for `Type`.
    pub fn selected_mut(&mut self) -> Option<&mut String> {
        let label = self.rows().get(self.field)?.0;
        Some(match label {
            "Park" | "Event name" => &mut self.name,
            "Event call" => &mut self.call,
            "Grid" => &mut self.grid,
            "State" => &mut self.state,
            "County" => &mut self.county,
            "Rig" => &mut self.rig,
            "Antenna" => &mut self.antenna,
            _ => return None,
        })
    }

    /// Rows that cannot be edited while an activation runs.
    pub fn locked(&self, row: usize) -> bool {
        (self.running || self.resume.is_some()) && self.rows().get(row).is_some_and(|r| matches!(r.0, "Type" | "Park" | "Event name" | "Event call"))
    }
}

/// Name being typed on the logbook screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPrompt {
    /// Starting a new log, rather than renaming the selected one.
    pub new_log: bool,
    pub input: String,
}

/// Data for the logbook screen (read when opened or the selection changes).
#[derive(Debug, Clone, Default)]
pub struct LogbookView {
    pub logs: Vec<crate::logbook::LogInfo>,
    pub qsos: Vec<crate::logbook::QsoRow>,
    /// A log or the catalog could not be read.
    pub error: Option<String>,
    /// Result of the last rename or rotation.
    pub message: Option<String>,
}

/// Data for the Heard Me screen (only built while it is open).
#[derive(Debug, Clone)]
pub struct HeardView {
    pub enabled: bool,
    pub live: bool,
    pub status: String,
    pub spots: Vec<crate::heardme::HeardSpot>,
    pub summary: Vec<crate::heardme::BandSummary>,
    pub total: u64,
    /// My position (lat, lon) from the configured grid.
    pub me: Option<(f64, f64)>,
    pub now_unix: i64,
}

/// Complete immutable snapshot passed to `ui::render(frame, &UiSnapshot)`.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub my_call: String,
    pub my_grid: String,
    pub digital_mode: Mode,
    pub radio: RadioState,
    pub clock: SlotClock,
    pub rx_rms_db: f32,
    pub waterfall: Vec<Vec<u8>>,
    pub spectrum: Vec<u8>,

    // QSO / TX state
    pub dx_call: String,
    pub dx_grid: String,
    pub rst_sent: i32,
    pub rst_rcvd: Option<i32>,
    pub stage: QsoStage,
    pub active_tx: TxSlot,
    pub tx_messages: [String; 6],
    pub tx_enabled: bool,
    pub tx_even: bool,
    pub tx_freq_hz: f32,
    pub rx_freq_hz: f32,
    pub recommended_tx_freq_hz: Option<f32>,
    pub hold_tx_freq: bool,
    /// Run (activator) mode is on.
    pub run: bool,
    pub run_status: String,
    pub am_order: &'static str,
    pub collapsed: Collapsed,
    pub auto_seq: bool,
    pub tx_gain: f32,
    pub qso_step_attempts: u32,

    // Queue state
    pub armed: bool,
    pub hunt: bool,
    pub active_queue_call: Option<String>,
    pub active_tx_turns: u32,
    pub tx_turn_limit: u32,
    pub silence_timeout_s: u64,
    pub queue_entries: Vec<(QueueKey, QueueEntry)>,
    /// Single-band queue view, and how many entries it is hiding.
    pub single_band: bool,
    pub queue_hidden: usize,
    /// Seconds since program launch.
    pub max_tx_watts: f32,
    pub max_swr: f32,
    /// PA temperature limit in °C (0 = off).
    pub max_pa_temp: f32,
    pub tx_lockout: Option<String>,
    /// Pop-up shown after a power/SWR safety trip until dismissed (or lockout cleared).
    pub safety_alert: Option<SafetyAlert>,
    /// Seconds without a key press, while the Run inactivity pop-up is up.
    pub idle_alert_s: Option<u64>,
    pub session_secs: u64,
    pub logged_banner: Option<LoggedBanner>,
    pub session_qsos: u32,
    /// Of those, the ones on the current band.
    pub session_band_qsos: u32,
    pub log_total: u32,
    pub queue_sort: QueueSort,
    /// Orders what the first sort ties on.
    pub queue_sort_then: Option<QueueSort>,
    pub queue_max_calls: u32,
    pub queue_expire_s: u64,
    pub hide_logged: bool,
    /// Show the per-pane helper footers (toggle with `F`).
    pub show_helpers: bool,
    pub answering: Vec<AmRow>,
    pub am_sel: usize,
    pub am_enabled: bool,
    pub view_mode: ViewMode,
    pub cq_ttl_s: u64,
    /// Distance in km per queue entry (same order as `queue_entries`).
    /// Wanted marks beside `queue_entries`; empty unless the Wanted sort is in use.
    pub queue_wanted: Vec<Option<&'static str>>,
    pub queue_dist_km: Vec<Option<f64>>,
    pub units: crate::config::Units,
    pub levers: Vec<(String, i32)>,
    pub recent_cqs: Vec<RecentCq>,

    // Lists & logs
    pub decodes: Vec<DecodeRow>,
    pub event_log: Vec<String>,

    // UI navigation state
    pub focused: Pane,
    pub decode_sel: usize,
    pub queue_sel: usize,
    pub cq_sel: usize,
    pub tx_sel: usize,
    pub modal: ModalState,
    pub heard: Option<HeardView>,
    pub logbook: Option<std::sync::Arc<LogbookView>>,
    pub status_msg: Option<String>,
}
